//! Consumer Contract Tests（ART-01 §10.1/§10.3）：AI-PM 通过 `idevance-artifact-client`
//! SDK 消费本服务；SDK 的调用方式与错误语义必须与 OpenAPI 规范一致。
//!
//! 本文件覆盖**显式凭证面**（调用方自带 token）与结构对齐：
//! ① 全部 19 个 OpenAPI 操作，且每个操作的服务端动作映射正确（Q4：每个 Handler
//!    的 Action 映射必须有测试）；只读重试策略；X-Request-Id 与结构化 details；
//! ② 结构对齐：SDK 指纹与服务端权威实现同值、SDK 发送的字节与 token 绑定同源、
//!    错误码枚举与操作清单和 OpenAPI 一致。
//!
//! 委托签发面对生产验证器的端到端互通见 `sdk_delegation.rs`。

mod common;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use artifact_application::canonical_request_fingerprint;
use artifact_domain::ActorType;
use artifact_infrastructure::test_support::{TestDelegationVerifier, TestTokenBinding};
use idevance_artifact_client::{
    Action, ArtifactClient, ArtifactClientConfig, CallContext, ErrorCode, GenerationJobResolution,
    Request, RetryPolicy, SdkError, canonical::request_hash_v1,
};
use idevance_artifact_contract::{
    CreateArtifactRequest, CreateGenerationJobRequest, CreateReferenceRequest,
    CreateVersionSessionRequest, ListArtifactsQuery, SetCurrentVersionRequest,
    UpdateArtifactRequest,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use serde_yaml::Value as Yaml;
use uuid::Uuid;

// ── 公共助手 ─────────────────────────────────────────────────────────────

/// 为一次 SDK 写调用铸造 V10 绑定 token（WP-04）：method/path/body 指纹绑定。
fn write_ctx(
    verifier: &Arc<TestDelegationVerifier>,
    project: Uuid,
    method: &str,
    path: String,
    body: &Value,
    caller: Option<Uuid>,
) -> CallContext {
    let token = format!("sdk-wt-{}", Uuid::new_v4());
    let caller = caller.unwrap_or_else(Uuid::new_v4);
    // 服务端权威实现计算指纹：显式凭证面不依赖 SDK 自己的指纹实现。
    let hash = common::v1_fingerprint(method, &path, caller, body);
    common::mint_bound_token(
        verifier,
        &token,
        common::TENANT,
        project,
        &common::all_actions(),
        TestTokenBinding {
            artifact_id: None,
            operation_id: None,
            caller_request_id: Some(caller),
            request_hash: Some(hash),
        },
    );
    CallContext::new().token(token).project(project)
}

/// SDK 的动作字符串必须落在服务端 `Action` 枚举上（同一组 15 个精确动作）。
fn domain_action(action: Action) -> artifact_domain::Action {
    artifact_domain::Action::parse(action.as_str())
        .unwrap_or_else(|| panic!("SDK action {action} is not a server action"))
}

fn create_request(name: &str) -> CreateArtifactRequest {
    CreateArtifactRequest {
        project_id: common::PROJECT_1,
        name: name.into(),
        artifact_type: "visualization".into(),
        artifact_key: None,
        description: None,
        category: None,
    }
}

/// 断言错误是 `status + code` 的服务端信封，并原样返回以便继续检查。
fn expect_api(err: SdkError, status: u16, code: ErrorCode) -> SdkError {
    match &err {
        SdkError::Api {
            status: got_status,
            code: got_code,
            ..
        } => {
            assert_eq!(*got_status, status, "unexpected status: {err}");
            assert_eq!(*got_code, code, "unexpected code: {err}");
        }
        other => panic!("expected Api {status} {code}, got {other:?}"),
    }
    err
}

fn load_spec() -> Yaml {
    serde_yaml::from_str(include_str!("../../openapi/openapi.yaml")).expect("openapi.yaml is valid")
}

// ══ ① 显式凭证面 ══════════════════════════════════════════════════════════

#[sqlx::test(migrations = "../migrations")]
async fn sdk_full_flow_matches_contract(pool: sqlx::PgPool) {
    let verifier = common::verifier_with(&[(
        "sdk-tok",
        common::TENANT,
        common::PROJECT_1,
        &common::all_actions(),
    )]);
    let base = common::spawn_app(pool, verifier.clone()).await;
    let client = common::sdk_client(&base);
    let ctx = CallContext::new()
        .token("sdk-tok")
        .project(common::PROJECT_1);

    // 创建 → 读取 → 更新 → 列表。（WP-04：每次写调用一枚绑定 token。）
    let create_req = create_request("SDK flow");
    let created = client
        .create_artifact(
            create_req.clone(),
            &write_ctx(
                &verifier,
                common::PROJECT_1,
                "POST",
                "/v1/artifacts".into(),
                &serde_json::to_value(&create_req).unwrap(),
                None,
            ),
        )
        .await
        .unwrap();
    let got = client.get_artifact(created.id, &ctx).await.unwrap();
    assert_eq!(got.id, created.id);
    let patch_req = UpdateArtifactRequest {
        name: Some("SDK renamed".into()),
        description: None,
        category: None,
    };
    let patched = client
        .patch_artifact(
            created.id,
            patch_req.clone(),
            &write_ctx(
                &verifier,
                common::PROJECT_1,
                "PATCH",
                format!("/v1/artifacts/{created_id}", created_id = created.id),
                &serde_json::to_value(&patch_req).unwrap(),
                None,
            )
            .if_match(&created.etag),
        )
        .await
        .unwrap();
    assert_eq!(patched.name, "SDK renamed");
    let page = client
        .list_artifacts(
            ListArtifactsQuery {
                limit: Some(10),
                cursor: None,
                artifact_type: None,
                lifecycle_state: None,
            },
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);

    // 引用。
    let reference_req = CreateReferenceRequest {
        owner_type: "requirement".into(),
        owner_id: "req-1".into(),
        relation_type: "supports".into(),
    };
    let reference = client
        .create_reference(
            created.id,
            reference_req.clone(),
            &write_ctx(
                &verifier,
                common::PROJECT_1,
                "POST",
                format!("/v1/artifacts/{}/references", created.id),
                &serde_json::to_value(&reference_req).unwrap(),
                None,
            ),
        )
        .await
        .unwrap();
    client
        .remove_reference(
            created.id,
            reference.id,
            &write_ctx(
                &verifier,
                common::PROJECT_1,
                "DELETE",
                format!("/v1/artifacts/{}/references/{}", created.id, reference.id),
                &Value::Null,
                None,
            ),
        )
        .await
        .unwrap();

    // current-version：SDK 侧同样只允许 READY（无版本 → 404）。
    let set_current_req = SetCurrentVersionRequest {
        version_id: Uuid::new_v4(),
        expected_current_version_id: None,
    };
    let err = client
        .set_current_version(
            created.id,
            set_current_req.clone(),
            &write_ctx(
                &verifier,
                common::PROJECT_1,
                "POST",
                format!("/v1/artifacts/{}/current-version", created.id),
                &serde_json::to_value(&set_current_req).unwrap(),
                None,
            ),
        )
        .await
        .unwrap_err();
    expect_api(err, 404, ErrorCode::ResourceNotFound);

    // 生成请求。（WP-04：请求侧 caller = body.caller_request_id，与 claim 交叉比对。）
    let job_caller = Uuid::new_v4();
    let job_req = CreateGenerationJobRequest {
        generator_id: "seecode".into(),
        input: common::minimal_input(),
        options: None,
        expected_current_version_id: None,
        caller_request_id: job_caller,
    };
    // WP-AS-06：合法信封 + available 生成器 → 202 新建（keyed create 接线），
    // 响应带 target_version_id=null（提交时物化）与 poll_url。
    let generation = client
        .request_generation(
            created.id,
            job_req.clone(),
            &write_ctx(
                &verifier,
                common::PROJECT_1,
                "POST",
                format!("/v1/artifacts/{}/generation-jobs", created.id),
                &serde_json::to_value(&job_req).unwrap(),
                Some(job_caller),
            ),
        )
        .await
        .unwrap();
    assert_eq!(generation.status, "queued");
    assert_eq!(generation.caller_request_id, Some(job_caller));
    assert_eq!(generation.target_version_id, None);

    // 不符合输入信封的请求在校验阶段被拒绝：稳定错误码 + 结构化 details。
    let err = client
        .request_generation(
            created.id,
            CreateGenerationJobRequest {
                generator_id: "seecode".into(),
                input: json!({"schema": "aipm.vizspec"}),
                options: None,
                expected_current_version_id: None,
                caller_request_id: Uuid::new_v4(),
            },
            &ctx,
        )
        .await
        .unwrap_err();
    let err = expect_api(err, 400, ErrorCode::InvalidRequest);
    assert!(!err.retryable());
    assert_eq!(err.code(), "INVALID_REQUEST");
}

#[sqlx::test(migrations = "../migrations")]
async fn sdk_surfaces_error_envelope_fields(pool: sqlx::PgPool) {
    // 无凭证：401 + request_id 透出。
    let base = common::spawn_app_closed(pool).await;
    let client = common::sdk_client(&base);
    let ctx = CallContext::new().project(common::PROJECT_1);
    let err = client
        .list_artifacts(ListArtifactsQuery::default(), &ctx)
        .await
        .unwrap_err();
    let err = expect_api(err, 401, ErrorCode::Unauthenticated);
    assert!(err.request_id().is_some());
    assert!(!err.retryable());
    assert_eq!(err.status(), Some(401));

    // 文档化的元端点：健康/就绪探针无凭证可用（WP-03 起 generators 需要
    // 委托凭证 + generation:read，不再属于无凭证面）。
    client.health().await.unwrap();
    client.ready().await.unwrap();
    // generators 无凭证同样得到 401 信封（Q3 全量 delegation）。
    let err = client.generators(&CallContext::new()).await.unwrap_err();
    expect_api(err, 401, ErrorCode::Unauthenticated);

    // 服务端信封之外的分类码保持稳定。
    let dead = common::sdk_client("http://127.0.0.1:1");
    let err = dead.health().await.unwrap_err();
    assert_eq!(err.code(), "TRANSPORT_ERROR");
    assert!(err.retryable());
    assert_eq!(
        dead.get_artifact(Uuid::new_v4(), &ctx)
            .await
            .unwrap_err()
            .code(),
        "TRANSPORT_ERROR"
    );

    // 非法输入不会变成静默的 header 丢弃。
    let err = client
        .get_artifact(
            Uuid::new_v4(),
            &CallContext::new()
                .token("bad\ntoken")
                .project(common::PROJECT_1),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "INVALID_INPUT");
    let err = client
        .create_artifact(
            create_request("x"),
            &CallContext::new()
                .token("sdk-tok")
                .project(common::PROJECT_1)
                .idempotency_key("bad\r\nkey"),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "INVALID_INPUT");
    assert!(ArtifactClient::new(ArtifactClientConfig::new("artifact-api:8110")).is_err());
    assert!(ArtifactClient::new(ArtifactClientConfig::new("ftp://x")).is_err());
}

/// 每个操作（探针除外）的服务端动作映射：缺该动作 → 403；恰有该动作 → 既定结果。
/// 同时是 SDK 操作清单与 OpenAPI 路径集合的一致性证据。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Expected {
    Ok(u16),
    Err(u16, ErrorCode),
}

/// OpenAPI 的全部操作（method、路径模板、所需动作）。探针两行不需要委托。
const OPERATIONS: &[(&str, &str, Option<Action>)] = &[
    ("get", "/v1/health", None),
    ("get", "/v1/ready", None),
    ("get", "/v1/generators", Some(Action::GenerationRead)),
    ("post", "/v1/artifacts", Some(Action::ArtifactCreate)),
    ("get", "/v1/artifacts", Some(Action::ArtifactRead)),
    (
        "get",
        "/v1/artifacts/{artifact_id}",
        Some(Action::ArtifactRead),
    ),
    (
        "patch",
        "/v1/artifacts/{artifact_id}",
        Some(Action::ArtifactUpdateMetadata),
    ),
    (
        "post",
        "/v1/artifacts/{artifact_id}/versions",
        Some(Action::VersionCreate),
    ),
    (
        "get",
        "/v1/artifacts/{artifact_id}/versions",
        Some(Action::VersionRead),
    ),
    (
        "get",
        "/v1/artifacts/{artifact_id}/versions/{version_id}",
        Some(Action::VersionRead),
    ),
    (
        "post",
        "/v1/artifacts/{artifact_id}/versions/{version_id}/commit",
        Some(Action::VersionCommit),
    ),
    (
        "post",
        "/v1/artifacts/{artifact_id}/current-version",
        Some(Action::VersionSetCurrent),
    ),
    (
        "post",
        "/v1/artifacts/{artifact_id}/references",
        Some(Action::ReferenceWrite),
    ),
    (
        "get",
        "/v1/artifacts/{artifact_id}/references",
        Some(Action::ArtifactRead),
    ),
    (
        "delete",
        "/v1/artifacts/{artifact_id}/references/{reference_id}",
        Some(Action::ReferenceRemove),
    ),
    (
        "post",
        "/v1/artifacts/{artifact_id}/generation-jobs",
        Some(Action::GenerationRequest),
    ),
    (
        "get",
        "/v1/generation-jobs/by-caller-request/{caller_request_id}",
        Some(Action::GenerationRead),
    ),
    (
        "get",
        "/v1/generation-jobs/{job_id}",
        Some(Action::GenerationRead),
    ),
    (
        "post",
        "/v1/generation-jobs/{job_id}/cancel",
        Some(Action::GenerationCancel),
    ),
];

type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
/// 可重复执行的探针：同一操作先以“缺动作”凭证、再以“恰有动作”凭证各跑一次。
type Probe<'a> =
    Box<dyn Fn(&'a ArtifactClient, CallContext) -> BoxFut<'a, Result<u16, SdkError>> + Send + 'a>;

struct Op<'a> {
    name: &'static str,
    action: Action,
    /// 写请求的 (caller, v1 指纹)：由 SDK 预备的 [`Request`] 给出。
    binding: Option<(Uuid, String)>,
    expected: Expected,
    run: Probe<'a>,
}

fn read_op<'a, F>(name: &'static str, action: Action, expected: Expected, run: F) -> Op<'a>
where
    F: Fn(&'a ArtifactClient, CallContext) -> BoxFut<'a, Result<u16, SdkError>> + Send + 'a,
{
    Op {
        name,
        action,
        binding: None,
        expected,
        run: Box::new(run),
    }
}

fn write_op<'a, T>(name: &'static str, request: &Request<T>, expected: Expected) -> Op<'a>
where
    T: DeserializeOwned + Send + 'a,
{
    let binding = request.binding().expect("write request");
    let action = binding.action();
    let caller = binding.caller_request_id().expect("write caller");
    let hash = binding.request_hash().to_string();
    let request = request.clone();
    Op {
        name,
        action,
        binding: Some((caller, hash)),
        expected,
        run: Box::new(move |client, ctx| {
            // Fn：每次调用克隆一份预备请求（字节与指纹不变）。
            let request = request.clone();
            Box::pin(async move {
                client
                    .execute_raw(&request, &ctx)
                    .await
                    .map(|response| response.status.as_u16())
            })
        }),
    }
}

#[sqlx::test(migrations = "../migrations")]
async fn sdk_every_operation_requires_exactly_its_documented_action(pool: sqlx::PgPool) {
    let verifier = Arc::new(TestDelegationVerifier::new());
    let base = common::spawn_app(pool.clone(), verifier.clone()).await;
    let client = common::sdk_client(&base);

    // 布景：artifact、pending 版本、带 caller 身份的 queued Job、一条引用。
    verifier.allow(
        "sdk-matrix-setup",
        common::TENANT,
        common::PROJECT_1,
        "test-user",
        ActorType::User,
        &common::all_actions(),
    );
    let setup = CallContext::new()
        .token("sdk-matrix-setup")
        .project(common::PROJECT_1);
    let artifact =
        common::sql_insert_artifact(&pool, common::TENANT, common::PROJECT_1, "sdk-matrix").await;
    let version = common::sql_insert_version(
        &pool,
        common::TENANT,
        common::PROJECT_1,
        artifact,
        "pending",
    )
    .await;
    common::sql_enable_seecode(&pool, "sdk-matrix").await;
    let lookup_caller = Uuid::from_u128(0xC47A_1001);
    let lookup_fingerprint = "f".repeat(64);
    let (job, _) = common::try_sql_create_job_with_identity(
        &pool,
        Uuid::new_v4(),
        common::TENANT,
        common::PROJECT_1,
        artifact,
        &common::JobOptions::default(),
        None,
        &common::sha256_hex("sdk-matrix"),
        Some((lookup_caller, lookup_fingerprint.as_str(), 1)),
    )
    .await
    .unwrap();
    let etag = client.get_artifact(artifact, &setup).await.unwrap().etag;
    let reference_request = CreateReferenceRequest {
        owner_type: "design".into(),
        owner_id: "adr-1".into(),
        relation_type: "references".into(),
    };
    let reference = client
        .create_reference(
            artifact,
            reference_request.clone(),
            &write_ctx(
                &verifier,
                common::PROJECT_1,
                "POST",
                format!("/v1/artifacts/{artifact}/references"),
                &serde_json::to_value(&reference_request).unwrap(),
                None,
            ),
        )
        .await
        .unwrap();

    let ops: Vec<Op<'_>> = vec![
        read_op(
            "GET /v1/generators",
            Action::GenerationRead,
            Expected::Ok(200),
            |c, ctx| Box::pin(async move { c.generators(&ctx).await.map(|_| 200) }),
        ),
        write_op(
            "POST /v1/artifacts",
            &client
                .prepare_create_artifact(&create_request("sdk-matrix-created"), None)
                .unwrap(),
            Expected::Ok(201),
        ),
        read_op(
            "GET /v1/artifacts",
            Action::ArtifactRead,
            Expected::Ok(200),
            |c, ctx| {
                Box::pin(async move {
                    c.list_artifacts(ListArtifactsQuery::default(), &ctx)
                        .await
                        .map(|_| 200)
                })
            },
        ),
        read_op(
            "GET /v1/artifacts/{artifact_id}",
            Action::ArtifactRead,
            Expected::Ok(200),
            |c, ctx| Box::pin(async move { c.get_artifact(artifact, &ctx).await.map(|_| 200) }),
        ),
        write_op(
            "PATCH /v1/artifacts/{artifact_id}",
            &client
                .prepare_patch_artifact(
                    artifact,
                    &UpdateArtifactRequest {
                        name: Some("matrix".into()),
                        description: None,
                        category: None,
                    },
                    None,
                )
                .unwrap(),
            Expected::Ok(200),
        ),
        write_op(
            "POST /v1/artifacts/{artifact_id}/versions",
            &client
                .prepare_create_version_session(
                    artifact,
                    &CreateVersionSessionRequest {
                        source_format: None,
                        source_object_id: Some("obj-1".into()),
                        source_sha256: Some("a".repeat(64)),
                    },
                    None,
                )
                .unwrap(),
            Expected::Err(503, ErrorCode::StorageUnavailable),
        ),
        read_op(
            "GET /v1/artifacts/{artifact_id}/versions",
            Action::VersionRead,
            Expected::Ok(200),
            |c, ctx| {
                Box::pin(async move { c.list_versions(artifact, Some(5), &ctx).await.map(|_| 200) })
            },
        ),
        read_op(
            "GET /v1/artifacts/{artifact_id}/versions/{version_id}",
            Action::VersionRead,
            Expected::Ok(200),
            |c, ctx| {
                Box::pin(async move { c.get_version(artifact, version, &ctx).await.map(|_| 200) })
            },
        ),
        write_op(
            "POST /v1/artifacts/{artifact_id}/versions/{version_id}/commit",
            &client
                .prepare_commit_version(artifact, version, None)
                .unwrap(),
            // 布景版本没有声明 source_sha256：通过授权与绑定后在输入校验处 400。
            Expected::Err(400, ErrorCode::InvalidRequest),
        ),
        write_op(
            "POST /v1/artifacts/{artifact_id}/current-version",
            &client
                .prepare_set_current_version(
                    artifact,
                    &SetCurrentVersionRequest {
                        version_id: Uuid::new_v4(),
                        expected_current_version_id: None,
                    },
                    None,
                )
                .unwrap(),
            Expected::Err(404, ErrorCode::ResourceNotFound),
        ),
        write_op(
            "POST /v1/artifacts/{artifact_id}/references",
            &client
                .prepare_create_reference(
                    artifact,
                    // 与布景引用不同（同引用重复创建会撞唯一约束）。
                    &CreateReferenceRequest {
                        owner_type: "design".into(),
                        owner_id: "adr-2".into(),
                        relation_type: "references".into(),
                    },
                    None,
                )
                .unwrap(),
            Expected::Ok(201),
        ),
        read_op(
            "GET /v1/artifacts/{artifact_id}/references",
            Action::ArtifactRead,
            Expected::Ok(200),
            |c, ctx| Box::pin(async move { c.list_references(artifact, &ctx).await.map(|_| 200) }),
        ),
        write_op(
            "DELETE /v1/artifacts/{artifact_id}/references/{reference_id}",
            &client
                .prepare_remove_reference(artifact, reference.id, None)
                .unwrap(),
            Expected::Ok(204),
        ),
        write_op(
            "POST /v1/artifacts/{artifact_id}/generation-jobs",
            &client
                .prepare_request_generation(
                    artifact,
                    &CreateGenerationJobRequest {
                        generator_id: "seecode".into(),
                        input: common::minimal_input(),
                        options: None,
                        expected_current_version_id: None,
                        caller_request_id: Uuid::new_v4(),
                    },
                )
                .unwrap(),
            Expected::Ok(202),
        ),
        read_op(
            "GET /v1/generation-jobs/by-caller-request/{caller_request_id}",
            Action::GenerationRead,
            Expected::Ok(200),
            |c, ctx| {
                Box::pin(async move {
                    c.get_generation_job_by_caller_request(lookup_caller, &ctx)
                        .await
                        .map(|_| 200)
                })
            },
        ),
        read_op(
            "GET /v1/generation-jobs/{job_id}",
            Action::GenerationRead,
            Expected::Ok(200),
            |c, ctx| Box::pin(async move { c.get_generation_job(job, &ctx).await.map(|_| 200) }),
        ),
        write_op(
            "POST /v1/generation-jobs/{job_id}/cancel",
            &client.prepare_cancel_generation_job(job, None).unwrap(),
            Expected::Ok(200),
        ),
    ];

    // 矩阵的行集合 == OpenAPI 里需要委托的操作（方法 + 路径模板），逐一对应。
    let names: Vec<String> = ops.iter().map(|op| op.name.to_string()).collect();
    let documented: Vec<String> = OPERATIONS
        .iter()
        .filter_map(|(method, path, action)| {
            action.map(|_| format!("{} {path}", method.to_uppercase()))
        })
        .collect();
    assert_eq!(
        names, documented,
        "matrix rows are exactly the OpenAPI operations"
    );
    for (op, (_, _, documented_action)) in ops
        .iter()
        .zip(OPERATIONS.iter().filter(|(_, _, action)| action.is_some()))
    {
        assert_eq!(Some(op.action), *documented_action, "{}", op.name);
    }

    for (index, op) in ops.into_iter().enumerate() {
        // 服务端枚举里的“除本操作所需动作之外的全部动作” vs 恰好这一个动作。
        let required = op.action.as_str();
        let wrong_actions: Vec<artifact_domain::Action> = common::all_actions()
            .into_iter()
            .filter(|action| action.as_str() != required)
            .collect();
        let right_actions = [domain_action(op.action)];
        let (wrong_token, right_token) = (
            format!("sdk-matrix-wrong-{index}"),
            format!("sdk-matrix-right-{index}"),
        );
        let credentials = [
            (wrong_token.as_str(), wrong_actions.as_slice()),
            (right_token.as_str(), right_actions.as_slice()),
        ];
        for (token, actions) in credentials {
            match &op.binding {
                Some((caller, hash)) => {
                    verifier.allow_with_binding(
                        token,
                        common::TENANT,
                        common::PROJECT_1,
                        "test-user",
                        ActorType::User,
                        actions,
                        TestTokenBinding {
                            artifact_id: None,
                            operation_id: None,
                            caller_request_id: Some(*caller),
                            request_hash: Some(hash.clone()),
                        },
                    );
                }
                None => {
                    verifier.allow(
                        token,
                        common::TENANT,
                        common::PROJECT_1,
                        "test-user",
                        ActorType::User,
                        actions,
                    );
                }
            }
        }
        let context = |token: &str| {
            CallContext::new()
                .token(token)
                .project(common::PROJECT_1)
                // If-Match 只有 PATCH 消费；其余端点忽略。
                .if_match(&etag)
        };
        // 缺该动作 → 403（授权判定先于绑定判定与任何副作用）。
        let err = (op.run)(&client, context(&wrong_token)).await.unwrap_err();
        expect_api(err, 403, ErrorCode::ScopeDenied);
        // 恰有该动作 → 既定结果。
        let outcome = (op.run)(&client, context(&right_token)).await;
        match (outcome, op.expected) {
            (Ok(status), Expected::Ok(expected)) => assert_eq!(status, expected, "{}", op.name),
            (Err(err), Expected::Err(status, code)) => {
                let err = expect_api(err, status, code.clone());
                assert_eq!(err.error_code(), Some(&code), "{}", op.name);
            }
            (other, expected) => panic!("{}: expected {expected:?}, got {other:?}", op.name),
        }
    }
}

#[sqlx::test(migrations = "../migrations")]
async fn sdk_version_and_job_endpoints_are_typed(pool: sqlx::PgPool) {
    let verifier = common::verifier_with(&[(
        "sdk-tok",
        common::TENANT,
        common::PROJECT_1,
        &common::all_actions(),
    )]);
    let base = common::spawn_app(pool.clone(), verifier.clone()).await;
    let client = common::sdk_client(&base);
    let ctx = CallContext::new()
        .token("sdk-tok")
        .project(common::PROJECT_1);

    let artifact =
        common::sql_insert_artifact(&pool, common::TENANT, common::PROJECT_1, "sdk-vj").await;
    let pending = common::sql_insert_version(
        &pool,
        common::TENANT,
        common::PROJECT_1,
        artifact,
        "pending",
    )
    .await;
    let ready =
        common::sql_insert_version(&pool, common::TENANT, common::PROJECT_1, artifact, "ready")
            .await;
    common::sql_enable_seecode(&pool, "sdk-vj").await;
    let job = common::sql_create_job(
        &pool,
        common::TENANT,
        common::PROJECT_1,
        artifact,
        &common::JobOptions::default(),
    )
    .await;

    // 版本列表（version_number 降序）与单条查询。
    let versions = client.list_versions(artifact, Some(2), &ctx).await.unwrap();
    let ids: Vec<Uuid> = versions.items.iter().map(|v| v.id).collect();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&pending) && ids.contains(&ready));
    assert!(versions.next_cursor.is_none());
    let version = client.get_version(artifact, pending, &ctx).await.unwrap();
    assert_eq!(version.state, "pending");
    assert_eq!(version.artifact_id, artifact);
    expect_api(
        client
            .get_version(artifact, Uuid::new_v4(), &ctx)
            .await
            .unwrap_err(),
        404,
        ErrorCode::ResourceNotFound,
    );

    // 版本会话：对象面在默认装配下 fail-closed（503、可重试、带 details.reason）。
    let session = CreateVersionSessionRequest {
        source_format: Some("svg".into()),
        source_object_id: Some("obj-1".into()),
        source_sha256: Some("a".repeat(64)),
    };
    let err = client
        .create_version_session(
            artifact,
            session.clone(),
            &write_ctx(
                &verifier,
                common::PROJECT_1,
                "POST",
                format!("/v1/artifacts/{artifact}/versions"),
                &serde_json::to_value(&session).unwrap(),
                None,
            ),
        )
        .await
        .unwrap_err();
    let err = expect_api(err, 503, ErrorCode::StorageUnavailable);
    assert!(err.retryable());
    let details = err.details().expect("storage errors carry details");
    assert!(details["reason"].is_string(), "{details}");

    // 布景版本没有声明 source_sha256：通过授权与绑定后在输入校验处 400。
    let err = client
        .commit_version(
            artifact,
            pending,
            &write_ctx(
                &verifier,
                common::PROJECT_1,
                "POST",
                format!("/v1/artifacts/{artifact}/versions/{pending}/commit"),
                &Value::Null,
                None,
            ),
        )
        .await
        .unwrap_err();
    expect_api(err, 400, ErrorCode::InvalidRequest);

    // Job 查询与取消。
    let polled = client.get_generation_job(job, &ctx).await.unwrap();
    assert_eq!(polled.status, "queued");
    assert!(polled.poll_url.ends_with(&job.to_string()));
    expect_api(
        client
            .get_generation_job(Uuid::new_v4(), &ctx)
            .await
            .unwrap_err(),
        404,
        ErrorCode::ResourceNotFound,
    );
    let cancelled = client
        .cancel_generation_job(
            job,
            &write_ctx(
                &verifier,
                common::PROJECT_1,
                "POST",
                format!("/v1/generation-jobs/{job}/cancel"),
                &Value::Null,
                None,
            ),
        )
        .await
        .unwrap();
    assert_eq!(cancelled.status, "cancelled");
    assert_eq!(
        client.get_generation_job(job, &ctx).await.unwrap().status,
        "cancelled"
    );

    // 生成请求暴露解析语义头：新建 = created。
    let request = CreateGenerationJobRequest {
        generator_id: "seecode".into(),
        input: common::minimal_input(),
        options: None,
        expected_current_version_id: None,
        caller_request_id: Uuid::new_v4(),
    };
    let outcome = client
        .request_generation_with_resolution(
            artifact,
            request.clone(),
            &write_ctx(
                &verifier,
                common::PROJECT_1,
                "POST",
                format!("/v1/artifacts/{artifact}/generation-jobs"),
                &serde_json::to_value(&request).unwrap(),
                Some(request.caller_request_id),
            ),
        )
        .await
        .unwrap();
    assert_eq!(outcome.resolution, Some(GenerationJobResolution::Created));
    assert_eq!(outcome.job.status, "queued");
}

#[sqlx::test(migrations = "../migrations")]
async fn sdk_passes_request_id_and_surfaces_structured_details(pool: sqlx::PgPool) {
    let verifier = common::verifier_with(&[(
        "sdk-tok",
        common::TENANT,
        common::PROJECT_1,
        &common::all_actions(),
    )]);
    let base = common::spawn_app(pool, verifier.clone()).await;
    let client = common::sdk_client(&base);
    let request_id = Uuid::new_v4();
    let ctx = CallContext::new()
        .token("sdk-tok")
        .project(common::PROJECT_1)
        .request_id(request_id);

    // 成功响应回显调用方的 X-Request-Id，并带 ETag 与解析语义头。
    let request = create_request("SDK rid");
    let response = client
        .execute_raw(
            &client.prepare_create_artifact(&request, None).unwrap(),
            &write_ctx(
                &verifier,
                common::PROJECT_1,
                "POST",
                "/v1/artifacts".into(),
                &serde_json::to_value(&request).unwrap(),
                None,
            )
            .request_id(request_id),
        )
        .await
        .unwrap();
    assert_eq!(response.status.as_u16(), 201);
    let header = |name: &str| {
        response
            .headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    };
    assert_eq!(
        header("x-request-id").as_deref(),
        Some(request_id.to_string()).as_deref()
    );
    assert_eq!(header("x-artifact-resolution").as_deref(), Some("created"));
    assert!(header("etag").is_some());

    // 错误信封的 request_id 即调用方传入值（排障检索键）。
    let err = client.get_artifact(Uuid::new_v4(), &ctx).await.unwrap_err();
    assert_eq!(err.request_id(), Some(request_id.to_string()).as_deref());

    // 生成输入被拒：稳定码 + details.reason / details.field（不回显输入正文）。
    let artifact = response.value.id;
    let rejected = CreateGenerationJobRequest {
        generator_id: "seecode".into(),
        input: json!({"schema": "aipm.vizspec", "secret_marker": "do-not-echo"}),
        options: None,
        expected_current_version_id: None,
        caller_request_id: Uuid::new_v4(),
    };
    let err = client
        .request_generation(
            artifact,
            rejected.clone(),
            &write_ctx(
                &verifier,
                common::PROJECT_1,
                "POST",
                format!("/v1/artifacts/{artifact}/generation-jobs"),
                &serde_json::to_value(&rejected).unwrap(),
                Some(rejected.caller_request_id),
            ),
        )
        .await
        .unwrap_err();
    let err = expect_api(err, 400, ErrorCode::InvalidRequest);
    let details = err.details().unwrap();
    assert!(details["reason"].is_string(), "{details}");
    assert!(details["field"].is_string(), "{details}");
    assert!(
        !err.to_string().contains("do-not-echo"),
        "input must not be echoed"
    );
}

// ── 只读重试策略 ─────────────────────────────────────────────────────────

fn service_unavailable() -> axum::response::Response {
    use axum::response::IntoResponse;
    (
        reqwest::StatusCode::SERVICE_UNAVAILABLE,
        axum::Json(json!({
            "error": {
                "code": "STORAGE_UNAVAILABLE",
                "message": "flaky fixture",
                "request_id": null,
                "retryable": true,
                "details": {}
            }
        })),
    )
        .into_response()
}

struct Flaky {
    base: String,
    gets: Arc<AtomicUsize>,
    posts: Arc<AtomicUsize>,
    not_founds: Arc<AtomicUsize>,
}

/// 不依赖数据库的回环服务：
/// * `GET /v1/artifacts`：前 `failures` 次返回 503，之后 200；`slow_first` 时第一次
///   GET 改为延迟 `delay` 再回答（模拟响应晚于客户端超时）；
/// * `POST /v1/artifacts`：恒 503；
/// * `GET /v1/artifacts/{id}`：恒 404 信封。
async fn spawn_flaky(failures: usize, slow_first: bool, delay: Duration) -> Flaky {
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    let gets = Arc::new(AtomicUsize::new(0));
    let posts = Arc::new(AtomicUsize::new(0));
    let not_founds = Arc::new(AtomicUsize::new(0));
    let get_counter = Arc::clone(&gets);
    let post_counter = Arc::clone(&posts);
    let not_found_counter = Arc::clone(&not_founds);
    let app = axum::Router::new()
        .route(
            "/v1/artifacts",
            get(move || {
                let hits = Arc::clone(&get_counter);
                async move {
                    let hit = hits.fetch_add(1, Ordering::SeqCst);
                    if slow_first && hit == 0 {
                        tokio::time::sleep(delay).await;
                    } else if hit < failures {
                        return service_unavailable();
                    }
                    axum::Json(json!({"items": [], "next_cursor": null})).into_response()
                }
            }),
        )
        .route(
            "/v1/artifacts",
            post(move || {
                let hits = Arc::clone(&post_counter);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    service_unavailable()
                }
            }),
        )
        .route(
            "/v1/artifacts/{artifact_id}",
            get(move || {
                let hits = Arc::clone(&not_found_counter);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    (
                        reqwest::StatusCode::NOT_FOUND,
                        axum::Json(json!({
                            "error": {
                                "code": "RESOURCE_NOT_FOUND",
                                "message": "missing fixture",
                                "request_id": null,
                                "retryable": false,
                                "details": {}
                            }
                        })),
                    )
                        .into_response()
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("flaky server");
    });
    Flaky {
        base: format!("http://{addr}"),
        gets,
        posts,
        not_founds,
    }
}

fn retrying_client(base: &str) -> ArtifactClient {
    ArtifactClient::new(
        ArtifactClientConfig::new(base)
            .with_timeout(Duration::from_millis(300))
            .with_read_retry(RetryPolicy {
                max_retries: 2,
                base_delay: Duration::from_millis(5),
                max_delay: Duration::from_millis(20),
            }),
    )
    .unwrap()
}

#[tokio::test]
async fn sdk_retries_only_reads_on_transient_failures() {
    let ctx = CallContext::new().project(common::PROJECT_1);
    let query = ListArtifactsQuery::default();

    // 5xx：GET 重试到成功；POST 恒不重试。
    let flaky = spawn_flaky(2, false, Duration::ZERO).await;
    let client = retrying_client(&flaky.base);
    assert!(
        client
            .list_artifacts(query.clone(), &ctx)
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(
        flaky.gets.load(Ordering::SeqCst),
        3,
        "two failures + one success"
    );
    expect_api(
        client
            .create_artifact(create_request("x"), &ctx)
            .await
            .unwrap_err(),
        503,
        ErrorCode::StorageUnavailable,
    );
    assert_eq!(
        flaky.posts.load(Ordering::SeqCst),
        1,
        "writes are never retried"
    );

    // 缺省不重试：行为可预测。
    let flaky = spawn_flaky(1, false, Duration::ZERO).await;
    let client = common::sdk_client(&flaky.base);
    expect_api(
        client
            .list_artifacts(query.clone(), &ctx)
            .await
            .unwrap_err(),
        503,
        ErrorCode::StorageUnavailable,
    );
    assert_eq!(flaky.gets.load(Ordering::SeqCst), 1);

    // 重试耗尽：最后一次的服务端信封原样返回。
    let flaky = spawn_flaky(usize::MAX, false, Duration::ZERO).await;
    let client = retrying_client(&flaky.base);
    let err = client
        .list_artifacts(query.clone(), &ctx)
        .await
        .unwrap_err();
    let err = expect_api(err, 503, ErrorCode::StorageUnavailable);
    assert!(err.retryable());
    assert_eq!(
        flaky.gets.load(Ordering::SeqCst),
        3,
        "1 attempt + 2 retries"
    );

    // 传输层瞬时故障：第一次响应晚于客户端超时 → 重试 → 第二次成功。
    let flaky = spawn_flaky(0, true, Duration::from_millis(700)).await;
    let client = retrying_client(&flaky.base);
    assert!(
        client
            .list_artifacts(query, &ctx)
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(flaky.gets.load(Ordering::SeqCst), 2);

    // 4xx 不重试。
    let flaky = spawn_flaky(0, false, Duration::ZERO).await;
    let client = retrying_client(&flaky.base);
    expect_api(
        client.get_artifact(Uuid::new_v4(), &ctx).await.unwrap_err(),
        404,
        ErrorCode::ResourceNotFound,
    );
    assert_eq!(flaky.not_founds.load(Ordering::SeqCst), 1);
}

// ══ ② 结构对齐 ════════════════════════════════════════════════════════════

#[test]
fn sdk_operations_are_exactly_the_openapi_paths() {
    let spec = load_spec();
    let mut documented: Vec<(String, String)> = Vec::new();
    for (path, item) in spec["paths"].as_mapping().unwrap() {
        for (method, _) in item.as_mapping().unwrap() {
            let method = method.as_str().unwrap();
            if matches!(method, "get" | "post" | "patch" | "put" | "delete") {
                documented.push((method.to_string(), path.as_str().unwrap().to_string()));
            }
        }
    }
    documented.sort();
    let mut sdk: Vec<(String, String)> = OPERATIONS
        .iter()
        .map(|(method, path, _)| (method.to_string(), path.to_string()))
        .collect();
    sdk.sort();
    assert_eq!(
        sdk, documented,
        "SDK surface must be exactly the OpenAPI surface"
    );
    assert_eq!(OPERATIONS.len(), 19);
    assert_eq!(
        OPERATIONS
            .iter()
            .filter(|(_, _, action)| action.is_some())
            .count(),
        17,
        "every protected operation is a matrix row"
    );

    // 读端点动作映射与契约 §3.2“读端点动作映射表”一致（写端点由矩阵逐行验证）。
    for (method, path, action) in OPERATIONS {
        if *method == "get" && action.is_some() {
            let expected = if path.contains("/versions") {
                Action::VersionRead
            } else if path.starts_with("/v1/generation-jobs") || *path == "/v1/generators" {
                Action::GenerationRead
            } else {
                // 引用属 Artifact 内容元数据：`/v1/artifacts…/references` 也是 artifact:read。
                Action::ArtifactRead
            };
            assert_eq!(*action, Some(expected), "GET {path}");
        }
    }
}

#[test]
fn sdk_actions_are_the_server_actions() {
    assert_eq!(Action::ALL.len(), 15, "Q4: exactly 15 precise actions");
    for action in Action::ALL {
        let server = domain_action(*action);
        assert_eq!(server.as_str(), action.as_str());
        assert_eq!(server.is_write(), action.is_write(), "{action}");
        assert_eq!(Action::parse(server.as_str()), Some(*action));
    }
    // SDK 不接受任何通配或未知动作。
    for bogus in ["*", "artifact:*", "reference:read", "", "ARTIFACT:READ"] {
        assert_eq!(Action::parse(bogus), None);
    }
}

#[test]
fn sdk_error_codes_match_openapi_enum() {
    let spec = load_spec();
    let documented: Vec<String> =
        spec["components"]["schemas"]["Error"]["properties"]["error"]["properties"]["code"]["enum"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
    let sdk: Vec<String> = ErrorCode::DOCUMENTED
        .iter()
        .map(|code| code.as_str().to_string())
        .collect();
    assert_eq!(
        sdk, documented,
        "SDK ErrorCode must be exactly the OpenAPI enum"
    );
    assert_eq!(sdk.len(), 23);
}

#[test]
fn sdk_fingerprint_equals_server_authoritative_implementation() {
    let caller = Some(Uuid::new_v4());
    let bodies = [
        Value::Null,
        json!({}),
        json!({"a": 1, "b": [true, null, "x"], "c": {"d": -5}}),
        json!([[], [{}], "s"]),
        json!({"标题": "中文✓", "esc": "quote\"back\\slash\n\t\u{1}", "big": 18446744073709551615u64}),
        common::minimal_input(),
    ];
    let paths = [
        "/v1/artifacts",
        "/v1/artifacts/5c1e0000-0000-4000-8000-000000000001/versions/5c1e0000-0000-4000-8000-000000000002/commit",
    ];
    for method in ["post", "PATCH", "DELETE"] {
        for path in paths {
            for body in &bodies {
                assert_eq!(
                    request_hash_v1(method, path, caller, Some(body)).unwrap(),
                    canonical_request_fingerprint(method, path, caller, body),
                    "{method} {path}"
                );
            }
            assert_eq!(
                request_hash_v1(method, path, None, None).unwrap(),
                canonical_request_fingerprint(method, path, None, &Value::Null)
            );
        }
    }
}

/// SDK 发送的字节解析后按服务端权威实现重算，必须等于 SDK 写进 token 的指纹。
#[test]
fn sdk_request_bytes_hash_to_their_binding() {
    let client = common::sdk_client("http://127.0.0.1:8110");
    let (artifact, version, reference, job) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );

    fn assert_binding<T>(request: &Request<T>) {
        let binding = request.binding().expect("write request");
        // v1 写端点不得携带 query（指纹不含 query，契约红线）。
        assert!(!request.url().contains('?'), "{}", request.url());
        let value: Value = match request.body() {
            Some(bytes) => serde_json::from_slice(bytes).unwrap(),
            None => Value::Null,
        };
        assert_eq!(
            binding.request_hash(),
            canonical_request_fingerprint(
                request.method().as_str(),
                request.url(),
                binding.caller_request_id(),
                &value
            ),
            "{} {}",
            request.method(),
            request.url()
        );
        // 发送的就是参与指纹的值的紧凑序列化。
        if let Some(bytes) = request.body() {
            assert_eq!(bytes, serde_json::to_vec(&value).unwrap());
        }
    }

    let generation = CreateGenerationJobRequest {
        generator_id: "seecode".into(),
        input: common::minimal_input(),
        options: None,
        expected_current_version_id: None,
        caller_request_id: Uuid::new_v4(),
    };
    assert_binding(
        &client
            .prepare_create_artifact(&create_request("bytes"), None)
            .unwrap(),
    );
    assert_binding(
        &client
            .prepare_patch_artifact(artifact, &UpdateArtifactRequest::default(), None)
            .unwrap(),
    );
    assert_binding(
        &client
            .prepare_create_version_session(artifact, &CreateVersionSessionRequest::default(), None)
            .unwrap(),
    );
    assert_binding(
        &client
            .prepare_commit_version(artifact, version, None)
            .unwrap(),
    );
    assert_binding(
        &client
            .prepare_set_current_version(
                artifact,
                &SetCurrentVersionRequest {
                    version_id: version,
                    expected_current_version_id: None,
                },
                None,
            )
            .unwrap(),
    );
    assert_binding(
        &client
            .prepare_create_reference(
                artifact,
                &CreateReferenceRequest {
                    owner_type: "task".into(),
                    owner_id: "t".into(),
                    relation_type: "delivered_by".into(),
                },
                None,
            )
            .unwrap(),
    );
    assert_binding(
        &client
            .prepare_remove_reference(artifact, reference, None)
            .unwrap(),
    );
    assert_binding(
        &client
            .prepare_request_generation(artifact, &generation)
            .unwrap(),
    );
    assert_binding(&client.prepare_cancel_generation_job(job, None).unwrap());

    // 无 body 端点不发送 body，指纹 body 段为字面量 null。
    let pinned_job = Uuid::from_u128(0xB0B);
    let cancel = client
        .prepare_cancel_generation_job(pinned_job, None)
        .unwrap();
    let binding = cancel.binding().unwrap();
    assert!(cancel.body().is_none());
    assert_eq!(binding.method(), "POST");
    assert_eq!(
        binding.path(),
        format!("/v1/generation-jobs/{pinned_job}/cancel")
    );
    assert_eq!(binding.job_id(), Some(pinned_job));
    assert_eq!(binding.target_artifact_id(), None);
    assert_eq!(cancel.method().as_str(), "POST");
    assert!(cancel.is_write());
    // Debug 输出不包含 body（生成输入正文不得进入日志）。
    let float_free = client
        .prepare_request_generation(artifact, &generation)
        .unwrap();
    assert!(!format!("{float_free:?}").contains("fixture"));

    // 显式 caller 被原样使用：同一业务操作重试时指纹不变；缺省则每次生成新 caller。
    let pinned = Uuid::from_u128(0xCA11);
    let first = client
        .prepare_create_artifact(&create_request("pinned"), Some(pinned))
        .unwrap();
    let again = client
        .prepare_create_artifact(&create_request("pinned"), Some(pinned))
        .unwrap();
    assert_eq!(first.binding().unwrap().caller_request_id(), Some(pinned));
    assert_eq!(
        first.binding().unwrap().request_hash(),
        again.binding().unwrap().request_hash()
    );
    let fresh = client
        .prepare_create_artifact(&create_request("pinned"), None)
        .unwrap();
    assert_ne!(
        fresh.binding().unwrap().request_hash(),
        first.binding().unwrap().request_hash()
    );
    // 生成请求的 caller 取自请求体。
    assert_eq!(
        float_free.binding().unwrap().caller_request_id(),
        Some(generation.caller_request_id)
    );
}

#[test]
fn sdk_has_no_internal_aipm_dependencies() {
    // 静态守卫：SDK 依赖面只允许本仓库 contract 与公共栈。
    // （真实保证由 Cargo 依赖图给出：idevance-artifact-client 的 Cargo.toml 仅依赖
    //   idevance-artifact-contract / reqwest / serde / jsonwebtoken / rsa 等。）
    let manifest = include_str!("../../crates/idevance-artifact-client/Cargo.toml");
    for internal in [
        "pm-domain",
        "pm-application",
        "pm-infrastructure",
        "artifact-domain",
        "artifact-application",
        "artifact-infrastructure",
        "artifact-api",
        "artifact-worker",
    ] {
        assert!(
            !manifest.contains(internal),
            "SDK must not depend on {internal}"
        );
    }
    assert!(manifest.contains("idevance-artifact-contract = { workspace = true }"));
    // 契约 crate 本身也不依赖服务内部类型：两者才能按版本发布给 AI-PM。
    let contract = include_str!("../../crates/artifact-contract/Cargo.toml");
    assert!(
        !contract.contains("artifact-domain"),
        "idevance-artifact-contract must stay free of artifact-domain"
    );
}

// ── AS-2 SDK：AS2-39（lookup 方法）与 AS2-40（请求/响应类型） ─────────────

const SDK_CALLER: Uuid = Uuid::from_u128(0x0e01);
const SDK_FP: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

fn sdk_ctx() -> CallContext {
    CallContext::new()
        .token("sdk-tok")
        .project(common::PROJECT_1)
}

/// AS2-39：`get_generation_job_by_caller_request` 的命中 / 404 / 403 / 传输错误分类。
#[sqlx::test(migrations = "../migrations")]
async fn as2_39_sdk_caller_request_lookup(pool: sqlx::PgPool) {
    // 布景：一个带 caller identity 的 Job。
    let artifact =
        common::sql_insert_artifact(&pool, common::TENANT, common::PROJECT_1, "sdk").await;
    common::sql_enable_seecode(&pool, "sdk-adapter").await;
    let (job, _) = common::try_sql_create_job_with_identity(
        &pool,
        Uuid::new_v4(),
        common::TENANT,
        common::PROJECT_1,
        artifact,
        &common::JobOptions::default(),
        None,
        &common::sha256_hex("sdk-lookup"),
        Some((SDK_CALLER, SDK_FP, 1)),
    )
    .await
    .unwrap();

    let verifier = common::verifier_with(&[(
        "sdk-tok",
        common::TENANT,
        common::PROJECT_1,
        &common::all_actions(),
    )]);
    let base = common::spawn_app(pool, verifier).await;
    let sdk = common::sdk_client(&base);
    let ctx = sdk_ctx();

    // 命中：200 + caller_request_id。
    let found = sdk
        .get_generation_job_by_caller_request(SDK_CALLER, &ctx)
        .await
        .unwrap();
    assert_eq!(found.id, job);
    assert_eq!(found.caller_request_id, Some(SDK_CALLER));

    // 不存在：404 RESOURCE_NOT_FOUND。
    expect_api(
        sdk.get_generation_job_by_caller_request(Uuid::new_v4(), &ctx)
            .await
            .unwrap_err(),
        404,
        ErrorCode::ResourceNotFound,
    );

    // 项目不匹配：403 SCOPE_DENIED。
    expect_api(
        sdk.get_generation_job_by_caller_request(
            SDK_CALLER,
            &ctx.clone().project(common::PROJECT_2),
        )
        .await
        .unwrap_err(),
        403,
        ErrorCode::ScopeDenied,
    );

    // 无凭证：401。
    expect_api(
        sdk.get_generation_job_by_caller_request(
            SDK_CALLER,
            &CallContext::new().project(common::PROJECT_1),
        )
        .await
        .unwrap_err(),
        401,
        ErrorCode::Unauthenticated,
    );

    // 传输错误（不可达地址）必须与 HTTP 错误区分。
    let dead = common::sdk_client("http://127.0.0.1:1");
    let err = dead
        .get_generation_job_by_caller_request(SDK_CALLER, &ctx)
        .await
        .unwrap_err();
    assert!(matches!(err, SdkError::Transport(_)));
    assert_eq!(err.code(), "TRANSPORT_ERROR");
    assert_eq!(err.status(), None);
    assert!(err.retryable());
}

/// AS2-40：SDK 发送的请求体必含 caller_request_id；响应可反序列化可空 caller_request_id。
#[sqlx::test(migrations = "../migrations")]
async fn as2_40_sdk_types_require_caller_identity(pool: sqlx::PgPool) {
    // 序列化：caller_request_id 必然出现在 SDK 发送的 JSON 中（类型层必填）。
    let request = CreateGenerationJobRequest {
        generator_id: "seecode".into(),
        input: common::minimal_input(),
        options: None,
        expected_current_version_id: None,
        caller_request_id: SDK_CALLER,
    };
    let prepared = common::sdk_client("http://127.0.0.1:8110")
        .prepare_request_generation(Uuid::new_v4(), &request)
        .unwrap();
    let sent: Value = serde_json::from_slice(prepared.body().unwrap()).unwrap();
    assert_eq!(sent["caller_request_id"], SDK_CALLER.to_string());
    // 绑定的 caller 即 body 字段（与 claim 交叉比对的依据）。
    assert_eq!(
        prepared.binding().unwrap().caller_request_id(),
        Some(SDK_CALLER)
    );

    // 反序列化：legacy Job 的 caller_request_id 为 null 时仍可解析。
    let legacy = json!({
        "id": Uuid::new_v4().to_string(),
        "artifact_id": Uuid::new_v4().to_string(),
        "generator_id": "seecode",
        "status": "queued",
        "error_code": null,
        "attempt_count": 0,
        "max_attempts": 3,
        "caller_request_id": null,
        "cancel_requested": false,
        "created_at": "2026-01-01T00:00:00Z",
        "poll_url": "/v1/generation-jobs/x"
    });
    let parsed: idevance_artifact_contract::GenerationJobResponse =
        serde_json::from_value(legacy).unwrap();
    assert_eq!(parsed.caller_request_id, None);

    // 布景无关：确认服务端拒绝缺少 caller_request_id 的请求（400/422）。
    let verifier = common::verifier_with(&[(
        "sdk-tok",
        common::TENANT,
        common::PROJECT_1,
        &common::all_actions(),
    )]);
    let base = common::spawn_app(pool, verifier).await;
    let res = reqwest::Client::new()
        .post(format!(
            "{base}/v1/artifacts/{}/generation-jobs",
            Uuid::new_v4()
        ))
        .header("x-project-id", common::PROJECT_1.to_string())
        .header("authorization", "Bearer sdk-tok")
        .json(&json!({
            "generator_id": "seecode",
            "input": common::minimal_input()
        }))
        .send()
        .await
        .unwrap();
    assert!(
        res.status() == reqwest::StatusCode::BAD_REQUEST
            || res.status() == reqwest::StatusCode::UNPROCESSABLE_ENTITY,
        "a request without caller_request_id must be rejected, got {}",
        res.status()
    );
}
