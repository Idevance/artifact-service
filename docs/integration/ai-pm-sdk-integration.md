# AI-PM 接入 Artifact Service（Rust SDK 集成指南）

| | |
|---|---|
| 适用版本 | `cognivance-artifact-client` 0.1.0 / `artifact-contract` 0.1.0 |
| 对应服务 | Artifact Service API `1.0.0-art03b`（`openapi/openapi.yaml`），main ≥ `ede3c45` |
| 读者 | 在 AI-PM（`pm-api` / `pm-infrastructure`）里接入产物服务的工程师 |
| 状态 | **DEV / 受控联调**。本文描述的链路已在测试中端到端验证，未获生产批准 |

权威契约（本文只讲“怎么接”，规则本身以契约为准）：

- 委托 token 的 claims、操作绑定、密钥与 JWKS、撤销：[WP-LMMS-DELEGATION-01 授权委托契约](../architecture/WP-LMMS-DELEGATION-01-AUTHORIZATION-CONTRACT.md)
- API 形状与错误码：[`openapi/openapi.yaml`](../../openapi/openapi.yaml)
- SDK 源码与文档注释：[`crates/cognivance-artifact-client`](../../crates/cognivance-artifact-client/src/lib.rs)

---

## 1. 这条链路是怎么工作的

AI-PM 不把用户的 LMMS JWT 交给 Artifact Service（下称 AS），也不让 AS 查 AI-PM 的数据库。
AI-PM 完成业务授权判断后，**用自己专用的 RS256 私钥签发一枚短时、单动作、绑定到具体请求的委托 token**，
随请求交给 AS；AS 用 AI-PM 公布的 JWKS 验签并执行。

```mermaid
sequenceDiagram
    autonumber
    participant U as 用户
    participant PM as AI-PM (pm-api)
    participant SDK as cognivance-artifact-client
    participant AS as Artifact Service

    U->>PM: 业务请求（Bearer 用户 JWT）
    PM->>PM: 验证用户；校验项目成员关系与业务状态
    PM->>PM: 写业务意图 + 签发记录（delegation_id）
    PM->>SDK: DelegatingClient 调用（Grant + 请求体）
    SDK->>SDK: 定稿请求字节，计算 v1 指纹，组装 claims
    SDK->>PM: DelegationSigner::sign(claims)（钩子）
    PM->>PM: 签发记录补上 jti / exp，置为 active
    PM-->>SDK: RS256 token
    SDK->>AS: HTTP + Bearer token
    AS->>AS: JWKS 验签 → 动作与作用域 → 请求绑定（V10）
    AS-->>SDK: 结果
    SDK-->>PM: 结果 + 实际签发的 claims（jti 等）
```

三方各管一段，边界不要混：

| 谁 | 负责 | 不负责 |
|---|---|---|
| **AI-PM 业务代码** | 判断“能不能做”（§3.0 用户验证链、项目成员关系、业务状态）；持久化业务意图与签发记录；轮询与对账 | 指纹、claims 的组装 |
| **SDK** | 把请求字节定稿并计算指纹；按操作选定唯一动作；组装 claims；签名；发送与错误分类 | 任何授权判断 |
| **AS** | 验签；动作 / 作用域 / 请求绑定判定；执行并落审计 | 解释 AI-PM 的项目角色 |

SDK 里两个入口，按需要选：

| 入口 | 用在哪 |
|---|---|
| [`DelegatingClient`](#5-调用模式) | **默认选它。** 每次写调用自动“定稿 → 指纹 → 经钩子签发 → 发送”，签发的与发送的不可能不一致 |
| `ArtifactClient` + `prepare_*` / `execute` | 需要完全掌控签发时机时（两段式）：先拿到带指纹的请求，自己持久化、签名，再发送 |

---

## 2. 接入清单

- [ ] 依赖 SDK（§3）
- [ ] 生成签名密钥并安全注入（§4.1）
- [ ] 暴露 `GET /.well-known/jwks.json`（§4.2）
- [ ] AS 配置受信签发方，并确认 JWKS 地址满足 https 约束（§4.3）
- [ ] 签发记录表 + `DelegationSigner` 钩子（§4.4）
- [ ] 业务意图接入调用模式（§5）
- [ ] 错误处理与重试策略（§6）
- [ ] 升级流程（§8）

---

## 3. 依赖

AI-PM 的 `.cargo/config.toml` 已配置内部 registry `kellnr`。

```toml
[dependencies]
cognivance-artifact-client = { version = "0.1.0", registry = "kellnr", default-features = false, features = ["tls-native"] }
```

- **`default-features = false` + `tls-native`**：SDK 的 TLS 后端由调用方选择。AI-PM 的依赖图里是
  native-tls，不要选默认的 `tls-rustls`，否则会带进 rustls / aws-lc 构建链。
- **DTO 一律经 `cognivance_artifact_client::contract` 使用**，不要另外依赖 `artifact-contract`
  （它是 SDK 的传递依赖，单独依赖会带来版本错位的可能）：

  ```rust
  use cognivance_artifact_client::contract::{CreateArtifactRequest, CreateGenerationJobRequest};
  ```

- 版本锁定：AI-PM 锁定一个 SDK 版本；升级前重跑消费者契约测试（§7.1）。

---

## 4. 签发侧要做的事

### 4.1 签名密钥

专用 RS256 密钥对，**独立于 `AI_PM_SECRET_KEY`**（那是数据加密密钥）。私钥只进 `pm-api` 进程，
不入库、不入 git、不入文档、不入测试。

```bash
# PKCS#8 PEM；SDK 也接受 PKCS#1（BEGIN RSA PRIVATE KEY）。2048 位是下限，低于会被 SDK 拒绝。
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out delegation-2026-11.pem
```

注入方式建议：环境变量 `AI_PM_DELEGATION_SIGNING_KEY_FILE` 指向以 secret 挂载的文件；
本机开发可改用环境变量直接放 PEM 内容。变量名由 AI-PM 自己定。

```rust
use cognivance_artifact_client::Rs256Signer;

let pem = std::fs::read_to_string(&key_path)?;
let signer = Rs256Signer::new("ai-pm", "2026-11", &pem)?;   // issuer 必须是 AS 受信清单里的那一个
```

TTL 缺省 120 秒（契约建议值），上限 300 秒；需要时 `signer.with_ttl(std::time::Duration::from_secs(n))?`。

### 4.2 JWKS 端点

AS 通过固定 URL 拉取 AI-PM 的公钥。`Rs256Signer::jwks` 生成响应体，**只含公钥**，可以直接挂在网关的公开路径上。

```rust
use std::sync::Arc;
use cognivance_artifact_client::Rs256Signer;
use axum::{routing::get, Json, Router};

async fn jwks(signers: axum::extract::State<Arc<Vec<Rs256Signer>>>) -> impl axum::response::IntoResponse {
    (
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(Rs256Signer::jwks(signers.iter())),
    )
}

// 路由：GET /.well-known/jwks.json。实际接入时把这条路由加在 pm-api 的主 Router 上，
// handler 改取 State<AppState>，由 AppState 提供签发器列表。
let router: Router = Router::new()
    .route("/.well-known/jwks.json", get(jwks))
    .with_state(signers);
```

约束（来自 AS 的验证器）：

| 约束 | 含义 |
|---|---|
| `kid` 必填且严格匹配 | 每枚 token 的 header 带 `kid`；不在 JWKS 里的 `kid` 直接 401 |
| 只收 RSA 公钥 | JWK 的 `kty` 必须是 `RSA` |
| 禁重定向、5 秒超时 | 端点必须直接返回 200 JSON，不要 3xx |
| 缓存 | AS 每 5 分钟刷新，最长使用 15 分钟前的缓存；遇到未知 `kid` 会立即刷新一次（限频 60 秒） |

**密钥轮换**：新旧两把私钥同时加载，JWKS 同时发布两个 `kid`，并存窗口 ≥ 10 分钟（2 × 最大 TTL）。
期间用新 `kid` 签发；窗口结束后把旧私钥下线并从 JWKS 移除。泄露处置见契约 §4.1 / §5.3。

### 4.3 Artifact Service 侧

AS 用环境变量配置受信签发方；**未配置时一切业务请求 401**（没有运行时绕过开关）。

```bash
# 恰好一项 issuer；audience 可省略（缺省即 artifact-service，且只接受这个值）
ARTIFACT_API_DELEGATION_ISSUERS='[{"issuer":"ai-pm","jwks_url":"https://<ai-pm-host>/.well-known/jwks.json"}]'
```

```bash
curl -s http://127.0.0.1:8110/v1/health      # 进程存活
curl -s http://127.0.0.1:8110/v1/ready       # 依赖就绪（数据库、对象面）
```

> **部署时最容易踩的约束**：`jwks_url` 强制 **https**，只有回环地址（`127.0.0.1` / `localhost` / `[::1]`）
> 允许 http，供本机联调。`http://pm-api:8080/...` 这类容器网络地址会被 AS 在**启动时**拒绝。
> 跨机部署的三种做法：
>
> | 做法 | 适用 | 代价 |
> |---|---|---|
> | 经内网网关 / 反向代理以 https 暴露 JWKS（**推荐**） | 跨机、跨容器 | 需要证书。AS 镜像只带公共根证书，内网 CA 签发的证书要把 CA 证书挂进 AS 容器 |
> | AS 与 `pm-api` 同机，JWKS 走宿主机回环 | 单机部署 | 容器需共享宿主机网络（`network_mode: host`） |
> | 放宽 AS 的校验，允许显式配置的内网 http 地址 | — | 要改 AS 配置并过安全评审，不建议作为默认 |
>
> JWKS 只有公钥，放在网关的公开路径上没有保密问题。

### 4.4 签发记录与签发钩子

契约 §5.1：签发必须留记录，**记录写不进去就不签发**。SDK 把这一步交给你：实现 `DelegationSigner::sign`，
在里面先落记录再调用内层签名。SDK 只能由它自己构造 claims，这里拿不到“任意 claims”的签发入口。

推荐的时序（`jti` 由 SDK 在调用时生成，业务代码事先不知道，所以记录分两步写）：

```text
业务代码   INSERT pm_delegation (delegation_id, principal_id, tenant_id, project_id, status = 'pending')
SDK        构造 claims（含 delegation_id 与新生成的 jti）
钩子       UPDATE pm_delegation SET jti, actions, 绑定字段, issued_at, expires_at, status = 'active'
           WHERE delegation_id = $1 AND status = 'pending'   → 影响 0 行即失败，不签名
钩子       Rs256Signer::sign_claims(claims)
```

表结构建议（字段来自契约 §5.1；schema 与命名按 AI-PM 的迁移规范落）：

```sql
-- 签发记录：只存元数据，永不存 token 本体。
CREATE TABLE pm_delegation (
    jti                uuid PRIMARY KEY,
    delegation_id      uuid NOT NULL UNIQUE,
    tenant_id          uuid NOT NULL,
    principal_id       uuid NOT NULL,
    project_id         uuid NOT NULL,
    subject            text NOT NULL,          -- token 的 sub（LMMS 用户标识）
    actions            text[] NOT NULL,
    artifact_id        uuid,
    operation_id       text,
    caller_request_id  uuid,
    request_hash       text,
    task_run_id        text,
    issued_at          timestamptz NOT NULL,
    expires_at         timestamptz NOT NULL,
    status             text NOT NULL CHECK (status IN ('pending', 'active', 'revoked', 'expired'))
);

-- 撤销记录：保留 ≥ 7 天。
CREATE TABLE pm_delegation_revocation (
    jti          uuid PRIMARY KEY REFERENCES pm_delegation (jti),
    revoked_at   timestamptz NOT NULL,
    revoked_by   uuid NOT NULL,
    reason       text NOT NULL CHECK (reason IN
                   ('user_removed', 'user_disabled', 'admin_emergency', 'job_cancelled', 'key_incident')),
    retain_until timestamptz NOT NULL
);
```

钩子实现：

```rust
use cognivance_artifact_client::{DelegationClaims, DelegationSigner, Rs256Signer, SdkError};
use async_trait::async_trait;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;

pub struct IssuingSigner {
    keys: Arc<Rs256Signer>,
    pool: PgPool,
}

#[async_trait]
impl DelegationSigner for IssuingSigner {
    fn issuer(&self) -> &str {
        self.keys.issuer()
    }

    fn token_ttl(&self) -> Duration {
        self.keys.ttl()
    }

    async fn sign(&self, claims: &DelegationClaims) -> Result<String, SdkError> {
        let failure = |e: sqlx::Error| {
            SdkError::Delegation(format!("pm_delegation could not be recorded: {e}"))
        };
        let recorded = sqlx::query(
            "UPDATE pm_delegation                 SET jti = $1, subject = $2, actions = $3, artifact_id = $4, operation_id = $5,                     caller_request_id = $6, request_hash = $7, task_run_id = $8,                     issued_at = $9, expires_at = $10, status = 'active'               WHERE delegation_id = $11 AND status = 'pending'",
        )
        .bind(claims.jti())
        .bind(claims.subject())
        .bind(vec![claims.action().as_str()])
        .bind(claims.artifact_id())
        .bind(claims.operation_id())
        .bind(claims.caller_request_id())
        .bind(claims.request_hash())
        .bind(claims.task_run_id())
        .bind(claims.issued_at())
        .bind(claims.expires_at())
        .bind(claims.delegation_id())
        .execute(&self.pool)
        .await
        .map_err(failure)?;

        // 业务代码没有先建 pending 记录，或记录已被另一次调用用掉：不签名。
        if recorded.rows_affected() != 1 {
            return Err(SdkError::Delegation(
                "pm_delegation has no pending record for this delegation_id".into(),
            ));
        }
        self.keys.sign_claims(claims)
    }
}
```

错误映射的要点：**任何持久化失败都返回 `SdkError::Delegation`**。`DelegatingClient` 收到错误后不会发出请求。

撤销：业务事件（用户被移出项目、被禁用、Job 取消、密钥泄露）发生时，向 `pm_delegation_revocation`
写一行并把 `pm_delegation.status` 置为 `revoked`。需要撤销的 `jti` 取自写调用的返回值
（`Delegated::delegation`）。AS 侧对写路径的在线撤销查询（V11）尚未接线，见 §9。

---

## 5. 调用模式

### 5.1 红线

- **没有公共签发接口。** 不得提供任何让调用方提交 claims（尤其 `actions`）的 HTTP 端点。签发只发生在
  AI-PM 内部受控的业务意图之后：每个业务意图在代码里映射到一个 SDK 调用，SDK 据此选定唯一动作。
- **tenant / project / subject 来自 AI-PM 已验证的会话与成员关系**，不是客户端裸传的值。
- 不得为“长任务”延长 TTL；执行不依赖委托 token（Job 创建即固化输入）。

### 5.2 意图与动作

| 业务意图 | SDK 调用 | AS 要求的动作 | 调用方要提供的幂等 / 并发键 |
|---|---|---|---|
| 读取产物 / 引用列表 | `get_artifact`、`list_artifacts`、`list_references` | `artifact:read` | — |
| 读取版本 | `list_versions`、`get_version` | `version:read` | — |
| 查询生成器 / Job | `generators`、`get_generation_job`、`get_generation_job_by_caller_request` | `generation:read` | — |
| 创建产物 | `create_artifact` | `artifact:create` | `artifact_key`（稳定创建键）或 `Idempotency-Key` |
| 修改元数据 | `patch_artifact` | `artifact:update_metadata` | `If-Match`（ETag） |
| 创建版本会话 / 提交 / 切换当前版本 | `create_version_session`、`commit_version`、`set_current_version` | `version:create` / `version:commit` / `version:set_current` | `source_sha256`；`expected_current_version_id` |
| 建立 / 解除引用 | `create_reference`、`remove_reference` | `reference:write` / `reference:remove` | 同引用重复创建返回既有记录 |
| 请求生成 | `request_generation` | `generation:request` | `caller_request_id`（请求体字段） |
| 取消生成 | `cancel_generation_job` | `generation:cancel` | `operation_id` 由 SDK 自动绑定 |

动作由 SDK 选定，调用方没有入口指定通配或多余动作。

### 5.3 装配

```rust
use std::sync::Arc;
use cognivance_artifact_client::{ArtifactClientConfig, DelegatingClient, Grant};

let sdk = DelegatingClient::with_signer(
    ArtifactClientConfig::new("http://artifact-api:8110")
        // 读请求才自动重试；写请求永不自动重试。
        .with_read_retry(cognivance_artifact_client::RetryPolicy::reads(2)),
    Arc::new(issuing_signer),   // §4.4；类型是 Arc<dyn DelegationSigner + Send + Sync>
)?;

// 一次业务委托的授权事实。tenant / project / subject 来自已验证的会话与成员关系。
let grant = Grant::new(tenant_id, project_id, subject, delegation_id)
    .lmms_tid(lmms_tid.to_string());   // 版本链路需要：AS 用它路由对象面租户
```

`DelegatingClient` 是 `Send + Sync`，可以放进服务状态跨 `.await` 持有。

### 5.4 创建或解析产物

```rust
use cognivance_artifact_client::contract::CreateArtifactRequest;

let created = sdk
    .create_artifact(
        &grant,
        CreateArtifactRequest {
            project_id,
            name: "系统架构图".into(),
            artifact_type: "diagram".into(),     // document|report|image|diagram|visualization|presentation|dataset|media|file
            // 稳定创建键：同键同载荷返回既有产物（existing_key），同键不同载荷 409。
            artifact_key: Some(format!("viz/{viz_artifact_id}")),
            description: None,
            category: None,
        },
        cognivance_artifact_client::WriteOptions::new(),
    )
    .await?;

let artifact_id = created.value.artifact.id;
let jti = created.delegation.jti();               // 撤销与对账用的主键
use cognivance_artifact_client::ArtifactResolution;
match created.value.resolution {
    Some(ArtifactResolution::Created) => { /* 首次创建 */ }
    Some(ArtifactResolution::ExistingKey) => { /* 之前创建过：拿回同一个 id，零新建 */ }
    other => { /* IdempotencyReplay，或旧服务未返回该头（None） */ let _ = other; }
}
```

`project_id` 必须等于委托的项目；不一致时 SDK 在签名前就拒绝。

### 5.5 请求生成、轮询与恢复

`caller_request_id` 是这次生成在 AS 侧的持久身份：**先在 AI-PM 的业务意图里生成并落库，再调用**。
响应丢失、进程重启后都能凭它找回同一个 Job。

```rust
use cognivance_artifact_client::contract::CreateGenerationJobRequest;

let request = CreateGenerationJobRequest {
    generator_id: "seecode".into(),
    input: serde_json::json!({
        "schema": "smark.seecode.input",
        "schema_version": "1",
        "diagram": { "type": "architecture", "title": "系统架构", "nodes": [], "edges": [] }
    }),
    options: None,
    expected_current_version_id: None,
    caller_request_id,
};

let outcome = sdk
    .request_generation(&grant, artifact_id, request, cognivance_artifact_client::WriteOptions::new())
    .await?;

use cognivance_artifact_client::GenerationJobResolution;
match outcome.value.resolution {
    Some(GenerationJobResolution::Created) => { /* 新建 */ }
    // 同 caller 同指纹命中已有 Job：不会创建第二个 Job，直接拿回原 Job。
    Some(GenerationJobResolution::CallerRequestReplay) | Some(GenerationJobResolution::IdempotencyReplay) => {}
    None => {}
}
let job_id = outcome.value.job.id;
```

输入信封的硬限制（超出即 400，原因在 `details.reason` / `details.field`）：请求体 ≤ 256 KiB、嵌套 ≤ 16 层、
`diagram.nodes` ≤ 500、`diagram.edges` ≤ 2000、单段文本 ≤ 4 KiB；不接受 URL 形态的值与脚本 / 命令 / 凭据类字段名。
**含浮点数的输入 SDK 会拒绝签名**（v1 指纹对浮点无定义），请先把数值规整为整数或字符串。

轮询复用一枚只读委托，不要逐次签发：

```rust
use cognivance_artifact_client::ReadAction;

let reads = sdk.authorize(&grant, ReadAction::GenerationRead).await?;
loop {
    let job = sdk.get_generation_job(&reads, job_id).await?;
    match job.status.as_str() {
        "succeeded" => {
            let target_version_id = job.target_version_id;    // 精确的结果版本；绑定它，不要取“当前版本”
            break;
        }
        "failed" | "cancelled" | "timed_out" => {
            let reason = job.error_code;                      // 稳定原因码；成功时为空
            break;
        }
        // queued / running / retry_wait，以及未来新增的状态：继续等。
        _ => tokio::time::sleep(poll_interval).await,
    }
}
```

退避与对账放在 AI-PM 的编排层，SDK 不做轮询。

恢复：响应丢失或重启后，先按 `caller_request_id` 查，再决定是否重发，**不要盲目重发**：

```rust
match sdk.get_generation_job_by_caller_request(&reads, caller_request_id).await {
    Ok(job) => { /* 已存在：拿回 job.id 与 target_version_id */ }
    Err(err) if err.code() == "RESOURCE_NOT_FOUND" => { /* 确实没建过：可以重发 */ }
    Err(err) => { /* 传输错误或 5xx：结果不确定，稍后再查，不要重发 */ }
}
```

### 5.6 取消

```rust
let cancelled = sdk.cancel_generation_job(&grant, job_id, cognivance_artifact_client::WriteOptions::new()).await?;
```

- SDK 自动把委托的 `operation_id` 绑定为 `generation_job:{job_id}`（契约冻结语法）。
- `queued` / `retry_wait` 的 Job 直接变成 `cancelled`；`running` 的 Job 只登记取消请求
  （`cancel_requested = true`），终态由 Worker 确认。**HTTP 200 不代表已停止**，继续轮询到终态。
- 终态 Job 原样返回（重复取消幂等）。
- 取消成功后把本次操作的 `jti` 写入撤销记录（原因 `job_cancelled`）。

### 5.7 版本链路（提交外部产物）

调用方**先把对象上传到 file-service**，再创建版本会话；AS 在提交时下载对象重算 SHA-256 并比对。

```rust
use cognivance_artifact_client::contract::{CreateVersionSessionRequest, SetCurrentVersionRequest};

let session = sdk
    .create_version_session(
        &grant,
        artifact_id,
        CreateVersionSessionRequest {
            source_format: Some("svg".into()),
            source_object_id: Some(object_id),
            source_sha256: Some(sha256_hex),
        },
        cognivance_artifact_client::WriteOptions::new(),
    )
    .await?;
let committed = sdk
    .commit_version(&grant, artifact_id, session.value.id, cognivance_artifact_client::WriteOptions::new())
    .await?;
// 提交后 Version 为 ready，state 不可再变。
// 切换“当前版本”指针是另一次调用；expected_current_version_id 是乐观并发键（None = 不做比较）。
let current = sdk
    .set_current_version(
        &grant,
        artifact_id,
        SetCurrentVersionRequest {
            version_id: committed.value.id,
            expected_current_version_id: Some(previous_current_version_id),
        },
        cognivance_artifact_client::WriteOptions::new(),
    )
    .await?;
```

这条链路要求 `Grant` 带 `lmms_tid`，并且 AS 已配置 file-service 凭证；否则返回 503 `STORAGE_UNAVAILABLE`，
阻断原因在 `details.reason`。

### 5.8 引用

```rust
use cognivance_artifact_client::contract::CreateReferenceRequest;

let reference = sdk
    .create_reference(
        &grant,
        artifact_id,
        CreateReferenceRequest {
            owner_type: "requirement".into(),     // requirement|design|adr|task|knowledge|project
            owner_id: requirement_id.to_string(),
            relation_type: "illustrates".into(),  // generated_from|illustrates|supports|references|evidence_for|delivered_by
        },
        cognivance_artifact_client::WriteOptions::new(),
    )
    .await?;
```

---

## 6. 错误处理

### 6.1 错误分类

| `SdkError` | 含义 | `retryable()` | 怎么处理 |
|---|---|---|---|
| `Api` | AS 返回的错误信封：`status`、`ErrorCode`、`message`、`request_id`、`details` | 以信封为准 | 按错误码分支（§6.2） |
| `Transport` | 连接失败、超时 | `true` | 结果**不确定**：读请求可重试；写请求先按幂等键对账 |
| `Unexpected` | 非 2xx 且不是错误信封，或响应无法解析 | `false` | 多为网关错误页或版本不匹配；排障 |
| `Delegation` | 没签成：授权事实与请求不符、输入含浮点、密钥不可用、钩子拒绝 | `false` | 调用方 bug 或持久化故障；**请求没有发出** |
| `InvalidInput` | 参数无法构成合法请求（非法 header 值等） | `false` | 调用方 bug |

```rust
use cognivance_artifact_client::ErrorCode;

match sdk.get_artifact(&reads, artifact_id).await {
    Ok(artifact) => { /* ... */ }
    Err(err) => match err.error_code() {
        Some(ErrorCode::ResourceNotFound) => { /* 不存在或不在本租户 / 项目内：同形 404 */ }
        Some(ErrorCode::ScopeDenied) => { /* 令牌动作或项目范围不够 */ }
        _ => return Err(err.into()),
    },
}
```

服务端新增错误码时 SDK 归入 `ErrorCode::Unknown(String)`（`code()` 仍返回原文），调用方必须容忍未知值。

### 6.2 错误码速查

| 错误码 | HTTP | 典型原因 | 处理 |
|---|---|---|---|
| `UNAUTHENTICATED` | 401 | JWKS 不可达 / `kid` 未发布 / 签名密钥不对 / TTL 超限 / issuer 不在受信清单 | 检查 §4.2、§4.3；排障凭 `request_id` 查 AS 日志 |
| `SCOPE_DENIED` | 403 | 缺动作；`X-Project-Id` 与委托项目不一致；**token 与请求字节不一致**；收窄目标不符 | SDK 路径下出现 403 基本都是 Grant 填错，或走了两段式却改了请求 |
| `RESOURCE_NOT_FOUND` | 404 | 不存在，或不在本租户 / 项目内（不泄露存在性） | 按业务语义处理 |
| `VERSION_CONFLICT` | 409 | `If-Match` 过期、`expected_current_version_id` 不匹配、版本状态不允许 | 重新读取后重试 |
| `IDEMPOTENCY_KEY_REUSED` | 409 | 同 `Idempotency-Key` 不同请求体 | 调用方 bug |
| `CALLER_REQUEST_ID_REUSED` | 409 | 同 `caller_request_id` 不同输入 | 新的业务尝试必须换新的 `caller_request_id` |
| `ARTIFACT_KEY_CONFLICT` | 409 | 同 `artifact_key` 不同创建载荷 | 换键或核对载荷 |
| `INVALID_REQUEST` | 400 | 输入不合法；原因见 `details.reason` / `details.field` | 修正输入 |
| `PAYLOAD_TOO_LARGE` | 413 | 请求体超过 256 KiB | 缩小输入 |
| `STORAGE_UNAVAILABLE` | 503 | 对象面不可达或委托缺 `lmms_tid`；原因见 `details.reason` | 可重试；检查 file-service 配置 |
| `GENERATOR_UNAVAILABLE` | 503 | 生成器当前不可用 | 可重试 |
| `DELEGATION_VERIFIER_UNAVAILABLE` | 503 | AS 拉不到 JWKS 且无可用缓存 | 可重试；检查 JWKS 端点 |
| `RATE_LIMITED` | 429 | 限流 | 退避后重试 |
| `PERSISTENCE_UNAVAILABLE` / `INTERNAL_ERROR` | 503 / 500 | AS 内部故障 | 可重试；凭 `request_id` 排障 |

### 6.3 重试规则

- **只有 GET 会被 SDK 自动重试**（`RetryPolicy`，缺省关闭）：对连接失败、超时和 5xx 做有界指数退避。读请求幂等，安全。
- **写请求永不自动重试。** 重发同一个写请求时，token 仍然有效（指纹不变），但**是否产生重复副作用取决于幂等键**：
  - `artifact_key`：同键同载荷 → `existing_key`，零新建。不带键的创建每发一次就多一个产物。
  - `Idempotency-Key`（`WriteOptions::idempotency_key`）：同键同请求体 → 幂等重放。
  - `caller_request_id`：只对**生成请求**做幂等（它同时写在请求体里）；其余写路由上它只存在于 token 中，AS 不落库。
- 传输错误后的写请求：先按幂等键对账（例如按 `caller_request_id` 查 Job），再决定是否重发。

### 6.4 排障凭据

每个 `Api` 错误都带 `request_id`（AS 的审计与日志检索键）。传入 `WriteOptions::request_id` 或
`CallContext::request_id` 可以用自己的关联 ID；成功响应也回显 `x-request-id`。

---

## 7. 验证

### 7.1 消费者契约测试（AS 仓库）

SDK 的兼容性由 AS 仓库的测试保证。**AI-PM 升级 SDK 版本时必须重跑**（需要可建库的 PostgreSQL）：

```bash
cd smark-artifact-service
export DATABASE_URL='postgres://postgres:artifact_dev@127.0.0.1:16500/artifact_service'
cargo test -p artifact-integration-tests --test sdk_contract --test sdk_delegation -- --test-threads=8
```

| 套件 | 覆盖 |
|---|---|
| `sdk_contract` | 17 个受保护操作逐一验证服务端动作映射；SDK 与 OpenAPI 的操作集合、错误码枚举一致；SDK 指纹与服务端权威实现同值；只读重试策略 |
| `sdk_delegation` | `DelegatingClient` 对**生产验证器**的端到端互通（运行期生成的 RS256 密钥 + JWKS 回环）；token 与请求不一致时 403、未发布的 `kid` 401；授权事实不匹配时在签名前拒绝；密钥轮换 |

`tests/tests/sdk_delegation.rs` 里的 `RecordingSigner` 就是 §4.4 钩子的最小参考实现。

### 7.2 AI-PM 侧

- 用 fake Artifact Service 做确定性故障注入（响应丢失、重启、取消与完成竞态），见
  [ART-04D §5–§6](../architecture/ART-04D-cross-service-implementation-breakdown-and-acceptance-plan.md)。
- 跨租户、跨项目、动作越权的负例必须全过（ART-08）。

### 7.3 本机联调

AS 的 `jwks_url` 允许回环 http，所以 AS 与 `pm-api` 跑在同一台机器上时可以直接用
`http://127.0.0.1:<port>/.well-known/jwks.json` 联调整条链路：

1. 启动 AS（`cargo run -p artifact-api -- migrate && cargo run -p artifact-api`），设置
   `ARTIFACT_API_DELEGATION_ISSUERS` 指向本机 JWKS。
2. `pm-api` 加载测试密钥并发布 JWKS。
3. 走一遍 §5.4 → §5.5 → §5.6。
4. 在 AS 侧 `audit_event` 里核对 `jti` 与 `delegation_id`，与 `pm_delegation` 对账。

---

## 8. 版本与升级

| SDK | 契约 crate | API | 说明 |
|---|---|---|---|
| 0.1.0 | `artifact-contract` 0.1.0 | `1.0.0-art03b` | 首个版本：19 个操作、委托签发面、只读重试 |

升级流程：

1. 改 `Cargo.toml` 里的版本并更新锁文件（只从 `kellnr` 解析）。
2. 跑 §7.1 的契约测试。
3. 跑 AI-PM 自己的跨项目隔离、动作越权负例与 fake-AS 故障注入。
4. 对照 SDK 的变更记录检查破坏性项（DTO 必填字段、错误码、claims）。契约 crate 的必填字段变化会在
   编译期暴露；新增的可选字段与错误码不会。

发布与分发见根目录 `scripts/release.sh` 与 README「Rust SDK（AI-PM 接入）」。

---

## 9. 已知限制与未完成项

如实列出，接入时不要当作已经具备：

| 项 | 现状 | 影响 |
|---|---|---|
| 写路径在线撤销（V11） | AS 侧端口与 503 `REVOCATION_UNAVAILABLE` 映射存在，但**没有接入任何请求路径**；AI-PM 侧撤销查询端点未实现 | 撤销目前靠短 TTL 收敛：写委托最长 300 秒 + 60 秒偏差容忍 |
| 上游用户 JWT 验证链（§3.0） | AI-PM 现行 `require_bearer` 不校验 audience | 委托签发启用前必须先落地验证链，否则不得签发 |
| 签发侧 | AI-PM 目前没有任何委托签发、JWKS 端点、签发记录 | 本文 §4 全部是待实现项 |
| file-service 对象协议 | LMMS 没有 upload-intent / finalize / checksum attestation；当前是“上传 + 校验 + 补偿”的近似 | 版本链路不能视为生产级闭环 |
| JWKS 传输 | AS 强制 https（回环除外） | 跨机部署需要先解决证书（§4.3） |
| 生产状态 | AS 为 DEV / 受控联调；Worker 执行面未获生产批准 | 不得承接真实生产流量 |
