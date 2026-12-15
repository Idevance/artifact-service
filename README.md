# idevance-artifact-service

> **Idevance Artifact Service** —— 工程制品、可视化及 Artifact 服务。
> *Intelligence that moves ideas forward. —— 让智能推动构想走向实现。*
>
> Idevance 生态：主平台 **Idevance AI-PM**（`Idevance/ai-pm`）· 执行管理 **idevance-sem**（`Idevance/sem`）·
> 制品服务 **idevance-artifact-service**（本仓库 `Idevance/artifact-service`）。

Idevance **Artifact Service** —— Idevance 生态的独立制品基础设施：Artifact / 不可变 Version /
外部引用 / Generation Job 的元数据管理与版本化 API。
文件正文由平台 file-service / RustFS 管理，本服务不持有长期对象存储凭据。

架构基线（主平台仓库 `Idevance/ai-pm` 的 `docs/architecture/smark-pm-architecture-decisions/`）：

- `ADR-ART-001`：独立服务、PostgreSQL 元数据 + 对象存储正文、不可变版本
- `ART-01`：V1 API / 数据模型 / 授权委托 / 错误码契约
- `ART-02`：实施前置核验（两个 P0：授权委托、file-service 上传协议）
- 本仓库实施报告：`docs/implementation/artifact-service/`

## Central Idevance Protocol Registry

Cross-repository communication contracts are indexed in the [Idevance Protocol Registry](https://github.com/Idevance/dev-ai-om/tree/main/protocol). Before implementing or changing an integration, consult the [Protocol Catalog](https://github.com/Idevance/dev-ai-om/blob/main/protocol/catalog/README.md), use its Protocol ID, and follow this repository's AGENTS.md protocol-first rule. Local machine-readable schemas remain owned here and must stay aligned with the central behavioral record.

## 工程结构

```text
apps/artifact-api            HTTP Server（axum；serve / migrate 子命令）
apps/artifact-worker         独立 Worker（Job 协调维护 + 可选 SeeCode 执行面；执行配置全缺时不领取 Job）
crates/artifact-domain       领域模型与不变量（纯规则，无 IO）
crates/artifact-application  端口（ports）与应用服务
crates/artifact-infrastructure  PostgreSQL 仓储、fail-closed 验证器、LMMS File Service 适配器
crates/artifact-contract     API DTO 与统一错误信封（crate 名 idevance-artifact-contract；与 openapi/openapi.yaml 契约测试对齐；不依赖服务内部 crate）
crates/idevance-artifact-client  独立 Rust SDK（Idevance 平台调用；类型化客户端 + 委托签发，零平台 / 服务内部依赖）
openapi/openapi.yaml         OpenAPI 3.1 —— 唯一 API 描述来源
migrations/                  服务自有迁移（独立于 Idevance 主平台）
migrations.sha256            已发布迁移的内容哈希；CI 与测试据此拒绝修改历史迁移
tests/                       集成 / 契约 / 边界 / 不变量 / 角色分离测试
deploy/                      Compose 样例 + 数据库角色分离脚本
scripts/release.sh            本地发布预检；实际发布由 GitHub Actions 手动工作流执行
.github/workflows/           独立 CI（fmt / clippy / build / test / docker）
```

## 本地开发

```bash
cp .env.example .env
# 本地专用 dev 库（或用 deploy/docker-compose.yml 起整套）：
docker run -d --name artifact-dev-pg -e POSTGRES_PASSWORD=artifact_dev \
  -e POSTGRES_DB=artifact_service -p 127.0.0.1:16500:5432 postgres:16

cargo build --workspace
cargo test --workspace          # 需要 DATABASE_URL 指向可建库的 postgres
cargo run -p artifact-api -- migrate
cargo run -p artifact-api       # serve，默认 127.0.0.1:8110
curl -s 127.0.0.1:8110/v1/health
```

### 数据库角色与授权

部署顺序固定为：**迁移，然后执行 `deploy/db-roles.sql`，再启动服务**。
迁移如果重建函数，函数上的 EXECUTE 授权会随旧函数丢失，所以每次迁移之后都必须重新执行一次授权脚本。

用 compose 起整套时，这一步由 `db-grants` 服务自动完成：

```bash
export ARTIFACT_APP_DB_PASSWORD=dev-only
export ARTIFACT_WORKER_DB_PASSWORD=dev-worker      # 两个 dev 口令都必须显式提供
docker compose -f deploy/docker-compose.yml up -d --build
# 需要 Worker 时叠加 override：
docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.worker.yml up -d --build
# 每次迁移之后重新应用授权：
docker compose -f deploy/docker-compose.yml run --rm db-grants
```

用独立 dev 容器时，迁移之后手动应用（把占位符替换成实际角色名）：

```bash
sed -e 's/__MIGRATOR_ROLE__/postgres/' -e 's/__APP_ROLE__/artifact_app/' \
    -e 's/__WORKER_ROLE__/artifact_worker/' \
    -e 's/__MAINTENANCE_ROLE__/artifact_maintenance/' deploy/db-roles.sql \
  | docker exec -i -e PGPASSWORD=artifact_dev artifact-dev-pg \
      psql -U postgres -d artifact_service -v ON_ERROR_STOP=1
```

### Worker

```bash
cargo run -p artifact-worker -- ping           # 验证独立 DB 角色可用
cargo run -p artifact-worker -- recover-once   # 执行一次租约恢复与输入清理
cargo run -p artifact-worker -- run            # 协调维护循环；SIGTERM / Ctrl-C 退出
```

Worker 只读取 `ARTIFACT_WORKER_*` 配置，不读取 API 的 DSN，也不读取用户委托。
配置取值不合法时直接启动失败，不会静默回落默认值。

## Rust SDK（主平台接入）

`crates/idevance-artifact-client` 是主平台调用本服务的 SDK，与 `crates/artifact-contract`（稳定 DTO 与错误信封）成对发布。两者都不依赖任何服务内部 crate；DTO 经 `idevance_artifact_client::contract` 使用，调用方不必另外依赖 `idevance-artifact-contract`。

- **`DelegatingClient`（推荐入口）**：类型化客户端，覆盖 OpenAPI 全部 19 个操作。写调用逐请求签发操作绑定委托 token——`biz.request_hash` 对实际发送的字节按 v1 规范计算，签发的与发送的不可能不一致；读调用用 `authorize` 签发一枚只读委托后在 TTL 内复用。调用方实现 `DelegationSigner::sign`，在签名前写入签发记录（契约 §5.1：签发即写，写入失败即不签发）。
- **`ArtifactClient` + `prepare_*` / `execute`**：显式凭证面，调用方自带 token，或用两段式自行掌控签发时机。
- **`Rs256Signer` / `JwkSet`**：RS256 签发与 `GET /.well-known/jwks.json` 公钥导出（密钥轮换时新旧 kid 并存）。

TLS 后端由调用方选择，避免把调用方没有的 TLS 构建链带进依赖图。主平台用 native-tls：

```toml
idevance-artifact-client = { version = "0.1", default-features = false, features = ["tls-native"] }
```

消费者契约测试（主平台升级 SDK 版本时必须重跑）：

| 套件 | 证据 |
|---|---|
| `sdk_contract` | 17 个受保护操作逐一验证服务端动作映射（缺动作 → 403，恰有动作 → 既定结果）；SDK 操作清单与 OpenAPI 路径集合、错误码枚举一致；SDK 指纹与服务端权威实现同值，发送的字节与 token 绑定同源；只读重试策略 |
| `sdk_delegation` | `DelegatingClient` 对生产验证器 `AiPmDelegationVerifier` 端到端互通（运行期生成的 RS256 密钥 + JWKS 回环服务）；token 与请求字节不一致时 403、未发布的 kid 401；授权事实不匹配时在签名前拒绝；密钥轮换 |

发布与分发统一使用 GitHub 原生能力：

- Rust SDK：`idevance-artifact-contract` 与 `idevance-artifact-client` 发布到 crates.io，顺序固定为 Contract → Client。
- Docker 镜像：发布到 GHCR，使用固定命名的版本标签与 `sha-<12位>` 标签，不推送可变 `latest`。两个 Package（`ghcr.io/idevance/artifact-service`、`ghcr.io/idevance/artifact-worker`）目标可见性均为 Public。首次发布必须分两阶段：先以 `mode=bootstrap-ghcr` 仅创建 GHCR Package（不发布 crates、不创建 GitHub Release）；由于个人账号 Package 首次发布默认为 Private，随后必须在 GitHub UI 将两个 Package 改为 Public，并核验仓库关联与最小写入/管理权限；最后以 `mode=publish` 正式发布。 **注意：GitHub 将 Package 改为 Public 后不能再改回 Private。**`publish` 模式会先匿名拉取两个 bootstrap 标签，验证 Public 可读后才开始 crates.io 发布。GHCR 当前未证明具备 Registry 强制的 per-tag immutability；工作流 digest guard 不能防止外部写入者竞态或覆盖，消费者应优先按 digest 拉取。
- GitHub Release：由同一手动发布工作流创建。
- 凭证：crates.io 使用 GitHub Environment `release-public` 下的 Environment Secret `CRATES_RELEASE_PUBLIC`（映射为 `CARGO_REGISTRY_TOKEN`）；不得改用 Repository Secret。GHCR 使用发布 job 的内置 `GITHUB_TOKEN`，不需要 Docker Hub 用户名或密钥。
- 发布入口：`.github/workflows/release.yml` 的 `workflow_dispatch`，必须明确指定已审查的 `vMAJOR.MINOR.PATCH` tag。工作流校验 tag 对应提交属于 `main` 历史。
- 发布闸门：发布 job 绑定 GitHub Environment `release-public`；该 Environment 的 Required reviewers 必须启用，Deployment branches 必须限制为 `main`。`CRATES_RELEASE_PUBLIC` 仅存放在该 Environment 中。GitHub Environment 的外部保护规则是 main-only 发布边界；工作流自身的分支检查仅作纵深防御。
- 本地只允许执行预检：`bash scripts/release.sh`。脚本不会发布 crate、镜像、tag 或 GitHub Release。

**重要：** 不要通过 push tag 触发发布；当前发布工作流只有手动触发。正式发布仍需单独授权。本次改造只准备发布通道，不会触发实际发布。

主平台侧的接入步骤见 [集成文档](docs/integration/ai-pm-sdk-integration.md)。
公网发布（GitHub Actions）暂不实施，方案与前置裁决见 [plan.md](plan.md)。

## 当前状态（WP-AS-05 / WP-AS-06 / WP-AS-07 / WP-AS-11 / WP-AS-11.1 / WP-AS-13 SVG 静态检查切片已合并）

当前主干已实现 Artifact / Version / Reference 元数据管理、AS-1 durable creation identity、AS-2 caller identity、Version file-service 适配器，以及 GenerationJob 创建与 SeeCode Worker 执行链路。

- **Version 生命周期（近似协议已实现）**：调用方先上传对象，再创建 pending Version；提交时 AS 下载对象并重算 SHA-256，再写入 Output 并将 Version 转为 READY。LMMS 目前没有 upload-intent / finalize / checksum attestation 的完整两阶段对象协议；当前上传使用 `is_temporary=false`，finalize 是 no-op，不能视为生产级对象生命周期闭环。
- **GenerationJob（真实 CLI 链路已验证）**：AS-2 keyed create 接入请求；WP-AS-11 将 `smark.seecode.input` envelope 编译为 CLI 根级 spec，并映射 `theme → skin` / `font_mode → fonts`；60 个 `TYPES + ALIASES` 与 vendored CLI 注册表对齐。CI e7 实际执行 SeeCode `render → export SVG` 并通过 SVG safety gate；WP-AS-13 / PR #24 又加入 namespace-aware XML/CSS 静态检查与 `svg-allowlist-2`；Worker 随后完成上传、SHA-256 重算与 Migration 0006 单事务提交 Output / READY Version / Job / Attempt / audit。
- **输入契约**：API 已 allowlist envelope/options/provenance；SeeCode CLI 在 Worker 执行阶段执行 diagram 逐字段 schema 校验。API 入队前完整 JSON Schema 验证仍未完成。
- **Worker 默认姿态**：执行面五项配置全缺时为 coordination-only，不申报生成器能力、不领取 Job；配置部分缺失会启动失败。执行面启用不代表已获生产批准。
- **授权**：委托验证器使用 RS256/JWKS，固定 audience=`artifact-service`；issuer 清单为空时业务 API 全拒（default-deny）。主平台真实签发（委托 issuer 标识暂仍为 `ai-pm`）、V11 撤销闭环及 G7 三服务联调尚未完成。
- **Worker 安全边界**：当前有渲染子进程超时强杀、环境变量白名单和 parser-aware SVG XML/CSS 静态检查（policy v2）；Chromium/Firefox/WebKit 浏览器差分验证仍未完成；ART-03B-03 容器/OS 硬隔离与可证明死亡确认仍未验收。WP-AS-07 已将 heartbeat 延长至 render、upload、inspect、finalize 与 commit 全阶段；对象存储 I/O 期间取消仍需等待当前请求返回，完整可中断取消依赖 LMMS 幂等临时对象协议。
- **Worker 字体外网请求（已关闭 WP-AS-11.1 / PR #23）**：Worker 编译结果强制 `fonts=system`，API admission 与 Adapter 均拒绝 `font_mode=google`；e7 省略 `font_mode` 验证真实 CLI 默认路径不再触发 Google Fonts。ART-03B-03 的通用 OS/容器网络隔离仍未验收。
- **生产状态**：DEV / CONTROLLED INTEGRATION ONLY；不批准真实生产流量，不批准在未满足 R2 门禁前打开 Worker 执行面。

当前独立审计报告：[WP-AS-FOUNDATION-01-R2 当前主干审计](docs/architecture/WP-AS-FOUNDATION-01-R2-CURRENT-MAIN-AUDIT.md)。完整实施细节见 `docs/implementation/artifact-service/WP-AS-05-IMPLEMENTATION-REPORT.md`、`WP-AS-06-IMPLEMENTATION-REPORT.md` 与 `WP-AS-07-IMPLEMENTATION-REPORT.md`、`WP-AS-11-IMPLEMENTATION-REPORT.md`、`WP-AS-11.1-IMPLEMENTATION-REPORT.md` 与 `WP-AS-13-IMPLEMENTATION-REPORT.md`。

Mermaid 不属于本服务职责，由前端 Markdown 编辑器解析与预览。
