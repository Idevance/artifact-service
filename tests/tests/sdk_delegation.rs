//! SDK 委托签发面 × 生产验证器（`AiPmDelegationVerifier`）端到端互通。
//!
//! `sdk_contract.rs` 用调用方自带的 token 验证显式凭证面；这里让 SDK 自己签发：
//! `Rs256Signer` 签出的 RS256 token 经**真实 JWKS 回环服务**被生产验证器验签，
//! v1 指纹被服务层 V10 判定接受，token 与请求不一致时 fail-closed。这条链路就是
//! AI-PM → Artifact Service 的真实调用形态（WP 契约 v0.3，候选 B）。
//!
//! 测试密钥运行期生成（无真实凭据落盘/入 git）。

mod common;

use std::sync::Arc;

use idevance_artifact_client::{
    Action, ArtifactResolution, CallContext, DelegationSigner, ErrorCode, GenerationJobResolution,
    ReadAction, Rs256Signer, SdkError, WriteOptions,
};
use idevance_artifact_contract::{
    CreateArtifactRequest, CreateGenerationJobRequest, CreateReferenceRequest, ListArtifactsQuery,
    SetCurrentVersionRequest, UpdateArtifactRequest,
};
use serde_json::json;
use uuid::Uuid;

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

fn new_signer(kid: &str, key: &str) -> Rs256Signer {
    Rs256Signer::new("ai-pm", kid, key).unwrap()
}

/// SDK 的全部句柄都能放进异步服务状态（AI-PM 的 AppState / 跨 `.await` 持有）。
#[test]
fn sdk_types_are_send_and_sync() {
    fn assert_send_sync<T: Send + Sync + 'static>() {}
    assert_send_sync::<idevance_artifact_client::DelegatingClient>();
    assert_send_sync::<idevance_artifact_client::DelegationToken>();
    assert_send_sync::<idevance_artifact_client::Request<serde_json::Value>>();
    assert_send_sync::<
        idevance_artifact_client::Delegated<idevance_artifact_contract::ArtifactResponse>,
    >();
    assert_send_sync::<Rs256Signer>();
    assert_send_sync::<idevance_artifact_client::ArtifactClient>();
    // `Arc<Rs256Signer>` 直接作为共享签发钩子传入。
    let shared: idevance_artifact_client::SharedDelegationSigner =
        Arc::new(new_signer("k", &common::SDK_KEY_PRIMARY));
    assert_eq!(shared.issuer(), "ai-pm");
    assert_eq!(shared.token_ttl().as_secs(), 120);
    assert_send_sync::<idevance_artifact_client::SharedDelegationSigner>();
}

#[sqlx::test(migrations = "../migrations")]
async fn sdk_delegating_client_round_trips_against_production_verifier(pool: sqlx::PgPool) {
    let signer = new_signer(common::SDK_KID, &common::SDK_KEY_PRIMARY);
    let base = common::spawn_live(pool, &Rs256Signer::jwks([&signer])).await;
    let signer = common::RecordingSigner::new(signer);
    let sdk = common::delegating(&base, signer.clone());
    let grant = common::sdk_grant().task_run_id("run-1");

    // 探针不需要委托。
    sdk.health().await.unwrap();
    assert_eq!(sdk.ready().await.unwrap().status, "ready");

    // 创建：单动作、指纹配对、可选字段缺省。
    let request = create_request("SDK live");
    let created = sdk
        .create_artifact(&grant, request.clone(), WriteOptions::new())
        .await
        .unwrap();
    assert_eq!(created.value.resolution, Some(ArtifactResolution::Created));
    let artifact_id = created.value.artifact.id;
    let delegation = &created.delegation;
    assert_eq!(delegation.action(), Action::ArtifactCreate);
    assert_eq!(delegation.issuer(), "ai-pm");
    assert_eq!(delegation.tenant_id(), common::TENANT);
    assert_eq!(delegation.project_id(), common::PROJECT_1);
    assert_eq!(delegation.subject(), "user-1");
    assert!(delegation.caller_request_id().is_some());
    assert_eq!(delegation.request_hash().map(str::len), Some(64));
    assert_eq!(delegation.task_run_id(), Some("run-1"));
    assert_eq!(delegation.artifact_id(), None, "创建路由没有可比对的目标");
    assert_eq!(
        (delegation.expires_at() - delegation.issued_at()).num_seconds(),
        120
    );

    // 合法网络重试的形态：新 token、同请求体、同 artifact_key → existing_key（零新建）。
    let keyed = CreateArtifactRequest {
        artifact_key: Some("sdk/live".into()),
        ..create_request("SDK live keyed")
    };
    let first = sdk
        .create_artifact(&grant, keyed.clone(), WriteOptions::new())
        .await
        .unwrap();
    let second = sdk
        .create_artifact(&grant, keyed, WriteOptions::new())
        .await
        .unwrap();
    assert_eq!(first.value.resolution, Some(ArtifactResolution::Created));
    assert_eq!(
        second.value.resolution,
        Some(ArtifactResolution::ExistingKey)
    );
    assert_eq!(second.value.artifact.id, first.value.artifact.id);
    assert_ne!(
        second.delegation.jti(),
        first.delegation.jti(),
        "每次写调用一枚新委托"
    );

    // 读：一次签发、TTL 内复用；动作越权被 AS 拒绝。
    let reads = sdk
        .authorize(&grant, ReadAction::ArtifactRead)
        .await
        .unwrap();
    assert_eq!(reads.action(), Action::ArtifactRead);
    assert!(!reads.is_expired());
    assert_eq!(reads.claims().tenant_id(), common::TENANT);
    let got = sdk.get_artifact(&reads, artifact_id).await.unwrap();
    assert_eq!(got.name, "SDK live");
    let page = sdk
        .list_artifacts(
            &reads,
            ListArtifactsQuery {
                limit: Some(10),
                cursor: None,
                artifact_type: None,
                lifecycle_state: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(page.items.len(), 2);
    let version_reads = sdk
        .authorize(&grant, ReadAction::VersionRead)
        .await
        .unwrap();
    assert!(
        sdk.list_versions(&version_reads, artifact_id, None)
            .await
            .unwrap()
            .items
            .is_empty()
    );
    expect_api(
        sdk.list_versions(&reads, artifact_id, None)
            .await
            .unwrap_err(),
        403,
        ErrorCode::ScopeDenied,
    );
    let generation_reads = sdk
        .authorize(&grant, ReadAction::GenerationRead)
        .await
        .unwrap();
    let generators = sdk.generators(&generation_reads).await.unwrap();
    assert!(generators.iter().any(|g| g.generator_id == "seecode"));

    // 更新：If-Match 乐观并发。
    let rename = UpdateArtifactRequest {
        name: Some("SDK renamed".into()),
        description: None,
        category: None,
    };
    let patched = sdk
        .patch_artifact(
            &grant,
            artifact_id,
            rename.clone(),
            WriteOptions::new().if_match(&got.etag),
        )
        .await
        .unwrap();
    assert_eq!(patched.value.name, "SDK renamed");
    expect_api(
        sdk.patch_artifact(
            &grant,
            artifact_id,
            rename,
            WriteOptions::new().if_match(&got.etag),
        )
        .await
        .unwrap_err(),
        409,
        ErrorCode::VersionConflict,
    );

    // 收窄到目标 artifact 的委托被接受：业务结果是 404，而不是 401/403。
    let narrowed = common::sdk_grant().narrowed_to(artifact_id);
    let set_current = SetCurrentVersionRequest {
        version_id: Uuid::new_v4(),
        expected_current_version_id: None,
    };
    let refused = sdk
        .set_current_version(&narrowed, artifact_id, set_current, WriteOptions::new())
        .await
        .unwrap_err();
    expect_api(refused, 404, ErrorCode::ResourceNotFound);

    // 引用。
    let reference = sdk
        .create_reference(
            &grant,
            artifact_id,
            CreateReferenceRequest {
                owner_type: "requirement".into(),
                owner_id: "req-1".into(),
                relation_type: "supports".into(),
            },
            WriteOptions::new(),
        )
        .await
        .unwrap();
    assert_eq!(reference.delegation.action(), Action::ReferenceWrite);
    assert_eq!(reference.value.owner_id, "req-1");
    assert_eq!(
        sdk.list_references(&reads, artifact_id)
            .await
            .unwrap()
            .items
            .len(),
        1
    );
    let removed = sdk
        .remove_reference(&grant, artifact_id, reference.value.id, WriteOptions::new())
        .await
        .unwrap();
    assert_eq!(removed.value, ());
    assert!(
        sdk.list_references(&reads, artifact_id)
            .await
            .unwrap()
            .items
            .is_empty()
    );

    // 生成：caller 取自请求体；重放不创建新 Job。
    let caller = Uuid::new_v4();
    let job_request = CreateGenerationJobRequest {
        generator_id: "seecode".into(),
        input: common::minimal_input(),
        options: None,
        expected_current_version_id: None,
        caller_request_id: caller,
    };
    let job = sdk
        .request_generation(
            &grant,
            artifact_id,
            job_request.clone(),
            WriteOptions::new(),
        )
        .await
        .unwrap();
    assert_eq!(job.value.resolution, Some(GenerationJobResolution::Created));
    assert_eq!(job.value.job.status, "queued");
    assert_eq!(job.delegation.action(), Action::GenerationRequest);
    assert_eq!(job.delegation.caller_request_id(), Some(caller));
    let replayed = sdk
        .request_generation(&grant, artifact_id, job_request, WriteOptions::new())
        .await
        .unwrap();
    assert_eq!(
        replayed.value.resolution,
        Some(GenerationJobResolution::CallerRequestReplay)
    );
    assert_eq!(replayed.value.job.id, job.value.job.id);
    assert_eq!(
        sdk.get_generation_job_by_caller_request(&generation_reads, caller)
            .await
            .unwrap()
            .id,
        job.value.job.id
    );
    assert_eq!(
        sdk.get_generation_job(&generation_reads, job.value.job.id)
            .await
            .unwrap()
            .status,
        "queued"
    );

    // 取消：operation_id 按契约语法绑定该 Job；终态 Job 原样返回。
    let cancelled = sdk
        .cancel_generation_job(&grant, job.value.job.id, WriteOptions::new())
        .await
        .unwrap();
    assert_eq!(cancelled.value.status, "cancelled");
    assert_eq!(cancelled.delegation.action(), Action::GenerationCancel);
    assert_eq!(
        cancelled.delegation.operation_id(),
        Some(format!("generation_job:{}", job.value.job.id).as_str())
    );
    assert_eq!(
        sdk.cancel_generation_job(&grant, job.value.job.id, WriteOptions::new())
            .await
            .unwrap()
            .value
            .status,
        "cancelled"
    );

    // 签发钩子调用次数：每次写调用、每次 authorize 恰好一次。
    let writes = 3 + 2 + 1 + 2 + 2 + 2;
    assert_eq!(
        signer.count(),
        writes + 3,
        "one issuance per write call and per authorize"
    );

    // token 本体不进 Debug 输出。
    for token in signer.tokens() {
        assert!(!format!("{reads:?}").contains(&token));
        assert!(!format!("{created:?}").contains(&token));
    }
}

/// 两段式（预备 → 签发 → 执行）下，一枚绑定 token 只能用于与它字节一致的请求：
/// body、路径或 method 任一不同即 403；重试安全由幂等键而不是 token 提供。
#[sqlx::test(migrations = "../migrations")]
async fn sdk_bound_token_cannot_be_reused_for_another_request(pool: sqlx::PgPool) {
    let signer = new_signer(common::SDK_KID, &common::SDK_KEY_PRIMARY);
    let base = common::spawn_live(pool, &Rs256Signer::jwks([&signer])).await;
    let client = common::sdk_client(&base);
    let grant = common::sdk_grant();
    let caller = Uuid::new_v4();

    let original = client
        .prepare_create_artifact(&create_request("bound"), Some(caller))
        .unwrap();
    let claims = signer
        .write_claims(original.binding().unwrap(), &grant)
        .unwrap();
    let token = signer.sign_claims(&claims).unwrap();
    let context = || {
        CallContext::new()
            .token(token.clone())
            .project(common::PROJECT_1)
    };

    // ① 同一请求 + 同一 token：接受（合法网络重试的形态）。
    let created: idevance_artifact_contract::ArtifactResponse =
        client.execute(&original, &context()).await.unwrap();
    assert_eq!(created.name, "bound");

    // ② 同 caller、不同 body → 403（指纹轴 fail-closed）。
    let other_body = client
        .prepare_create_artifact(&create_request("bound-other"), Some(caller))
        .unwrap();
    let refused: Result<idevance_artifact_contract::ArtifactResponse, _> =
        client.execute(&other_body, &context()).await;
    expect_api(refused.unwrap_err(), 403, ErrorCode::ScopeDenied);

    // ③ 线上字节相同就是同一个请求：非生成路由的 caller 只存在于 token 里，SDK 侧
    //    换一个 caller 标签并不改变请求，token 仍然有效（会再建一个 Artifact——
    //    unkeyed 创建本就是非幂等直通，见 ROUTE-IDEMPOTENCY-MATRIX）。
    let same_bytes = client
        .prepare_create_artifact(&create_request("bound"), Some(Uuid::new_v4()))
        .unwrap();
    let again: idevance_artifact_contract::ArtifactResponse =
        client.execute(&same_bytes, &context()).await.unwrap();
    assert_ne!(again.id, created.id, "unkeyed creates are not deduplicated");

    // ③' 因此重试安全要靠 Idempotency-Key（或 artifact_key）：同 key 同字节 → 幂等重放。
    let idempotent = client
        .prepare_create_artifact(&create_request("bound-idempotent"), Some(caller))
        .unwrap();
    let claims = signer
        .write_claims(idempotent.binding().unwrap(), &grant)
        .unwrap();
    let idempotent_ctx = CallContext::new()
        .token(signer.sign_claims(&claims).unwrap())
        .project(common::PROJECT_1)
        .idempotency_key("sdk-bound-retry");
    let first = client
        .execute_raw(&idempotent, &idempotent_ctx.clone())
        .await
        .unwrap();
    let replay = client
        .execute_raw(&idempotent, &idempotent_ctx)
        .await
        .unwrap();
    assert_eq!(first.status.as_u16(), 201);
    assert_eq!(replay.status.as_u16(), 200, "same key + same bytes replays");
    assert_eq!(first.value.id, replay.value.id, "no second artifact");

    // ④ 换目标与 method（PATCH 路径）→ 403。
    let patch = client
        .prepare_patch_artifact(
            created.id,
            &UpdateArtifactRequest {
                name: Some("x".into()),
                description: None,
                category: None,
            },
            Some(caller),
        )
        .unwrap();
    let refused: Result<idevance_artifact_contract::ArtifactResponse, _> = client
        .execute(&patch, &context().if_match(&created.etag))
        .await;
    expect_api(refused.unwrap_err(), 403, ErrorCode::ScopeDenied);

    // ⑤ 未发布到 JWKS 的 kid（已下线的密钥）→ 401，进入不了授权与绑定判定。
    let retired = new_signer("kid-retired", &common::SDK_KEY_STRANGER);
    let claims = retired
        .write_claims(original.binding().unwrap(), &grant)
        .unwrap();
    let retired_token = retired.sign_claims(&claims).unwrap();
    let refused: Result<idevance_artifact_contract::ArtifactResponse, _> = client
        .execute(
            &original,
            &CallContext::new()
                .token(retired_token)
                .project(common::PROJECT_1),
        )
        .await;
    expect_api(refused.unwrap_err(), 401, ErrorCode::Unauthenticated);
}

/// 授权事实与请求不匹配、或请求无法指纹化时，SDK 在**签名之前**失败：
/// 既不调用签发钩子，也不发出请求。
#[sqlx::test(migrations = "../migrations")]
async fn sdk_refuses_to_sign_misbound_or_unfingerprintable_requests(pool: sqlx::PgPool) {
    let base = common::spawn_live(
        pool,
        &Rs256Signer::jwks([&new_signer(common::SDK_KID, &common::SDK_KEY_PRIMARY)]),
    )
    .await;
    let recording =
        common::RecordingSigner::new(new_signer(common::SDK_KID, &common::SDK_KEY_PRIMARY));
    let sdk = common::delegating(&base, recording.clone());
    let grant = common::sdk_grant();
    let (artifact, other_artifact) = (Uuid::new_v4(), Uuid::new_v4());

    fn refusal(result: Result<(), SdkError>) -> String {
        match result {
            Err(err @ SdkError::Delegation(_)) => err.to_string(),
            other => panic!("expected a pre-signing refusal, got {other:?}"),
        }
    }

    // 浮点输入：v1 指纹对浮点无定义（契约 §3.1.3“签发方必须拒签含浮点的 body”）。
    let floaty = CreateGenerationJobRequest {
        generator_id: "seecode".into(),
        input: json!({
            "schema": "smark.seecode.input",
            "schema_version": "1",
            "scale": 1.5,
            "diagram": {"type": "architecture", "title": "f", "nodes": [], "edges": []}
        }),
        options: None,
        expected_current_version_id: None,
        caller_request_id: Uuid::new_v4(),
    };
    let message = refusal(
        sdk.request_generation(&grant, artifact, floaty, WriteOptions::new())
            .await
            .map(|_| ()),
    );
    assert!(message.contains("floating-point"), "{message}");

    // 收窄到另一个 artifact。
    let message = refusal(
        sdk.patch_artifact(
            &common::sdk_grant().narrowed_to(other_artifact),
            artifact,
            UpdateArtifactRequest::default(),
            WriteOptions::new().if_match("\"r1\""),
        )
        .await
        .map(|_| ()),
    );
    assert!(message.contains("targets artifact"), "{message}");

    // 取消的 operation_id 与契约语法不符。
    let message = refusal(
        sdk.cancel_generation_job(
            &common::sdk_grant().operation_id("generation_job:other"),
            Uuid::new_v4(),
            WriteOptions::new(),
        )
        .await
        .map(|_| ()),
    );
    assert!(message.contains("operation_id"), "{message}");

    // 请求体里的项目不在委托范围内。
    let off_scope = CreateArtifactRequest {
        project_id: common::PROJECT_2,
        ..create_request("x")
    };
    let message = refusal(
        sdk.create_artifact(&grant, off_scope, WriteOptions::new())
            .await
            .map(|_| ()),
    );
    assert!(message.contains("project"), "{message}");

    // 签发记录写不进去：不签发、不发请求（契约 §5.1 fail-closed）。
    let refusing = common::delegating(
        &base,
        Arc::new(common::RefusingSigner {
            inner: new_signer(common::SDK_KID, &common::SDK_KEY_PRIMARY),
        }),
    );
    let message = refusal(
        refusing
            .create_artifact(&grant, create_request("never-sent"), WriteOptions::new())
            .await
            .map(|_| ()),
    );
    assert!(message.contains("persisted"), "{message}");

    // 以上没有一次走到签名，服务端也没有多出任何 Artifact。
    assert_eq!(recording.count(), 0);
    let reads = sdk
        .authorize(&grant, ReadAction::ArtifactRead)
        .await
        .unwrap();
    let page = sdk
        .list_artifacts(&reads, ListArtifactsQuery::default())
        .await
        .unwrap();
    assert!(
        page.items.is_empty(),
        "refused calls must not reach the service"
    );
}

#[sqlx::test(migrations = "../migrations")]
async fn sdk_key_rotation_publishes_both_kids(pool: sqlx::PgPool) {
    let current = Arc::new(new_signer("kid-2026-11", &common::SDK_KEY_PRIMARY));
    let next = Arc::new(new_signer("kid-2026-12", &common::SDK_KEY_ROTATED));
    let base =
        common::spawn_live(pool, &Rs256Signer::jwks([current.as_ref(), next.as_ref()])).await;
    let grant = common::sdk_grant();

    // 轮换窗口内新旧 kid 并存：两把钥匙签发的委托都被接受。
    let mut ids = Vec::new();
    for signer in [&current, &next] {
        let sdk = common::delegating(&base, signer.clone());
        let created = sdk
            .create_artifact(&grant, create_request("SDK rotation"), WriteOptions::new())
            .await
            .unwrap();
        assert_eq!(created.value.resolution, Some(ArtifactResolution::Created));
        ids.push(created.value.artifact.id);
    }
    assert_ne!(ids[0], ids[1]);

    // 已下线（不在 JWKS 里）的私钥 → 401。
    let retired = Arc::new(new_signer("kid-retired", &common::SDK_KEY_STRANGER));
    let sdk = common::delegating(&base, retired);
    expect_api(
        sdk.create_artifact(&grant, create_request("SDK retired"), WriteOptions::new())
            .await
            .unwrap_err(),
        401,
        ErrorCode::Unauthenticated,
    );
}
