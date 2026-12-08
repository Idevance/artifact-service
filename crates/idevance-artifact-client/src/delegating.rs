//! 委托签发面：[`DelegatingClient`] = [`ArtifactClient`] + [`DelegationSigner`]。
//!
//! * **写调用逐请求签发**：SDK 先把请求字节定稿并算出 v1 指纹，再经签发钩子
//!   拿到操作绑定 token，然后发送。调用方不接触指纹，也没有机会让“签发的”与
//!   “发送的”不一致（V10）。
//! * **读调用复用 token**：[`DelegatingClient::authorize`] 签发一枚只读委托，TTL
//!   内可重复用于同类读请求（读路径无单次消费，契约 §3.1.2 表 2）。
//!
//! 签发钩子里做签发记录的持久化（见 [`DelegationSigner`]）。

use std::fmt;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use idevance_artifact_contract::{
    ArtifactPage, ArtifactVersionResponse, CreateArtifactRequest, CreateGenerationJobRequest,
    CreateReferenceRequest, CreateVersionSessionRequest, GeneratorResponse, HealthResponse,
    ListArtifactsQuery, ReadyResponse, ReferencePage, SetCurrentVersionRequest,
    UpdateArtifactRequest, VersionPage,
};
use uuid::Uuid;

use crate::client::{
    ApiResponse, ArtifactClient, ArtifactClientConfig, CallContext, CreateArtifactOutcome,
    GenerationRequestOutcome, Request, artifact_create_outcome, generation_request_outcome,
};
use crate::delegation::{Action, DelegationClaims, Grant, ReadAction};
use crate::error::SdkError;
use crate::signer::SharedDelegationSigner;

/// 写调用的调用方选项。
#[derive(Debug, Clone, Default)]
pub struct WriteOptions {
    /// 操作绑定键：写进 token 并进入 v1 指纹。只有生成请求把它同时放进请求体、
    /// 由 AS 做幂等（同 caller 同指纹 → 同一 Job）；其余写路由上它只存在于 token
    /// 里，AS 不落库——这些路由的重试安全要靠 `artifact_key` / `idempotency_key` /
    /// `if_match`，而不是复用 caller。缺省每次生成新值；生成请求取自请求体。
    pub caller_request_id: Option<Uuid>,
    /// 创建类写请求的 `Idempotency-Key`：同 key 同请求体重放返回原对象（AS-1）。
    /// 与 `caller_request_id` 互不替代。
    pub idempotency_key: Option<String>,
    /// `If-Match`（PATCH 必填，取 Artifact 的 `etag`）。
    pub if_match: Option<String>,
    /// 透传 `X-Request-Id`。
    pub request_id: Option<Uuid>,
}

impl WriteOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn caller_request_id(mut self, caller_request_id: Uuid) -> Self {
        self.caller_request_id = Some(caller_request_id);
        self
    }

    pub fn idempotency_key(mut self, key: impl Into<String>) -> Self {
        self.idempotency_key = Some(key.into());
        self
    }

    pub fn if_match(mut self, etag: impl Into<String>) -> Self {
        self.if_match = Some(etag.into());
        self
    }

    pub fn request_id(mut self, request_id: Uuid) -> Self {
        self.request_id = Some(request_id);
        self
    }
}

/// 一次写调用的结果：响应值 + 实际签发的委托 claims（`jti` / `exp` / 绑定事实，
/// 供调用方撤销或对账）。
#[derive(Clone)]
pub struct Delegated<T> {
    pub value: T,
    pub delegation: DelegationClaims,
}

impl<T> Delegated<T> {
    pub fn into_value(self) -> T {
        self.value
    }

    pub fn into_parts(self) -> (T, DelegationClaims) {
        (self.value, self.delegation)
    }
}

impl<T: fmt::Debug> fmt::Debug for Delegated<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Delegated")
            .field("value", &self.value)
            .field("delegation", &self.delegation)
            .finish()
    }
}

/// 已签发的只读委托（bearer token + claims）。TTL 内可复用于同一动作的读请求。
pub struct DelegationToken {
    token: String,
    claims: DelegationClaims,
}

impl fmt::Debug for DelegationToken {
    /// token 本体不进日志。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DelegationToken")
            .field("token", &"<redacted>")
            .field("claims", &self.claims)
            .finish()
    }
}

impl DelegationToken {
    pub fn claims(&self) -> &DelegationClaims {
        &self.claims
    }

    pub fn action(&self) -> Action {
        self.claims.action()
    }

    pub fn expires_at(&self) -> DateTime<Utc> {
        self.claims.expires_at()
    }

    /// 是否已过 `exp`（AS 侧另有 60s 时钟偏差容忍）。
    pub fn is_expired(&self) -> bool {
        Utc::now() >= self.expires_at()
    }

    fn ctx(&self) -> CallContext {
        CallContext::new()
            .token(self.token.clone())
            .project(self.claims.project_id())
    }
}

#[derive(Clone)]
pub struct DelegatingClient {
    client: Arc<ArtifactClient>,
    signer: SharedDelegationSigner,
}

impl fmt::Debug for DelegatingClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DelegatingClient")
            .field("client", &self.client)
            .field("issuer", &self.signer.issuer())
            .finish()
    }
}

impl DelegatingClient {
    pub fn new(client: Arc<ArtifactClient>, signer: SharedDelegationSigner) -> Self {
        Self { client, signer }
    }

    /// 只用配置装配：HTTP 客户端 + 签发钩子。`Arc<Rs256Signer>` 可直接传入
    /// （纯签名，不持久化签发记录）；生产接入请传包装了签发记录的实现。
    pub fn with_signer(
        config: ArtifactClientConfig,
        signer: SharedDelegationSigner,
    ) -> Result<Self, SdkError> {
        Ok(Self::new(Arc::new(ArtifactClient::new(config)?), signer))
    }

    /// 底层显式凭证客户端（探针、或调用方自行签发的调用）。
    pub fn client(&self) -> &ArtifactClient {
        &self.client
    }

    pub fn signer(&self) -> &SharedDelegationSigner {
        &self.signer
    }

    // ── 探针（无凭证） ──────────────────────────────────────────────────

    pub async fn health(&self) -> Result<HealthResponse, SdkError> {
        self.client.health().await
    }

    pub async fn ready(&self) -> Result<ReadyResponse, SdkError> {
        self.client.ready().await
    }

    // ── 读：一次签发，TTL 内复用 ────────────────────────────────────────

    /// 签发一枚只读委托。轮询等高频读场景请复用返回的 token，而不是逐次签发。
    pub async fn authorize(
        &self,
        grant: &Grant,
        action: ReadAction,
    ) -> Result<DelegationToken, SdkError> {
        let claims = self.signer.read_claims(action.action(), grant)?;
        let token = self.signer.sign(&claims).await?;
        Ok(DelegationToken { token, claims })
    }

    pub async fn generators(
        &self,
        token: &DelegationToken,
    ) -> Result<Vec<GeneratorResponse>, SdkError> {
        self.client.generators(&token.ctx()).await
    }

    pub async fn get_artifact(
        &self,
        token: &DelegationToken,
        artifact_id: Uuid,
    ) -> Result<idevance_artifact_contract::ArtifactResponse, SdkError> {
        self.client.get_artifact(artifact_id, &token.ctx()).await
    }

    pub async fn list_artifacts(
        &self,
        token: &DelegationToken,
        query: ListArtifactsQuery,
    ) -> Result<ArtifactPage, SdkError> {
        self.client.list_artifacts(query, &token.ctx()).await
    }

    pub async fn list_versions(
        &self,
        token: &DelegationToken,
        artifact_id: Uuid,
        limit: Option<i64>,
    ) -> Result<VersionPage, SdkError> {
        self.client
            .list_versions(artifact_id, limit, &token.ctx())
            .await
    }

    pub async fn get_version(
        &self,
        token: &DelegationToken,
        artifact_id: Uuid,
        version_id: Uuid,
    ) -> Result<ArtifactVersionResponse, SdkError> {
        self.client
            .get_version(artifact_id, version_id, &token.ctx())
            .await
    }

    pub async fn list_references(
        &self,
        token: &DelegationToken,
        artifact_id: Uuid,
    ) -> Result<ReferencePage, SdkError> {
        self.client.list_references(artifact_id, &token.ctx()).await
    }

    pub async fn get_generation_job(
        &self,
        token: &DelegationToken,
        job_id: Uuid,
    ) -> Result<idevance_artifact_contract::GenerationJobResponse, SdkError> {
        self.client.get_generation_job(job_id, &token.ctx()).await
    }

    pub async fn get_generation_job_by_caller_request(
        &self,
        token: &DelegationToken,
        caller_request_id: Uuid,
    ) -> Result<idevance_artifact_contract::GenerationJobResponse, SdkError> {
        self.client
            .get_generation_job_by_caller_request(caller_request_id, &token.ctx())
            .await
    }

    // ── 写：逐请求签发操作绑定 token ────────────────────────────────────

    pub async fn create_artifact(
        &self,
        grant: &Grant,
        request: CreateArtifactRequest,
        options: WriteOptions,
    ) -> Result<Delegated<CreateArtifactOutcome>, SdkError> {
        // 请求体里的 project_id 只用于定位；与委托 scope 不一致 AS 会 403，这里提前失败。
        if request.project_id != grant.project_id {
            return Err(SdkError::Delegation(format!(
                "request targets project {} but the grant covers project {}",
                request.project_id, grant.project_id
            )));
        }
        let prepared = self
            .client
            .prepare_create_artifact(&request, options.caller_request_id)?;
        self.send_write(&prepared, grant, &options, artifact_create_outcome)
            .await
    }

    pub async fn patch_artifact(
        &self,
        grant: &Grant,
        artifact_id: Uuid,
        request: UpdateArtifactRequest,
        options: WriteOptions,
    ) -> Result<Delegated<idevance_artifact_contract::ArtifactResponse>, SdkError> {
        let prepared =
            self.client
                .prepare_patch_artifact(artifact_id, &request, options.caller_request_id)?;
        self.send_write(&prepared, grant, &options, ApiResponse::into_value)
            .await
    }

    pub async fn set_current_version(
        &self,
        grant: &Grant,
        artifact_id: Uuid,
        request: SetCurrentVersionRequest,
        options: WriteOptions,
    ) -> Result<Delegated<idevance_artifact_contract::ArtifactResponse>, SdkError> {
        let prepared = self.client.prepare_set_current_version(
            artifact_id,
            &request,
            options.caller_request_id,
        )?;
        self.send_write(&prepared, grant, &options, ApiResponse::into_value)
            .await
    }

    pub async fn create_version_session(
        &self,
        grant: &Grant,
        artifact_id: Uuid,
        request: CreateVersionSessionRequest,
        options: WriteOptions,
    ) -> Result<Delegated<ArtifactVersionResponse>, SdkError> {
        let prepared = self.client.prepare_create_version_session(
            artifact_id,
            &request,
            options.caller_request_id,
        )?;
        self.send_write(&prepared, grant, &options, ApiResponse::into_value)
            .await
    }

    pub async fn commit_version(
        &self,
        grant: &Grant,
        artifact_id: Uuid,
        version_id: Uuid,
        options: WriteOptions,
    ) -> Result<Delegated<ArtifactVersionResponse>, SdkError> {
        let prepared = self.client.prepare_commit_version(
            artifact_id,
            version_id,
            options.caller_request_id,
        )?;
        self.send_write(&prepared, grant, &options, ApiResponse::into_value)
            .await
    }

    pub async fn create_reference(
        &self,
        grant: &Grant,
        artifact_id: Uuid,
        request: CreateReferenceRequest,
        options: WriteOptions,
    ) -> Result<Delegated<idevance_artifact_contract::ReferenceResponse>, SdkError> {
        let prepared = self.client.prepare_create_reference(
            artifact_id,
            &request,
            options.caller_request_id,
        )?;
        self.send_write(&prepared, grant, &options, ApiResponse::into_value)
            .await
    }

    pub async fn remove_reference(
        &self,
        grant: &Grant,
        artifact_id: Uuid,
        reference_id: Uuid,
        options: WriteOptions,
    ) -> Result<Delegated<()>, SdkError> {
        let prepared = self.client.prepare_remove_reference(
            artifact_id,
            reference_id,
            options.caller_request_id,
        )?;
        self.send_write(&prepared, grant, &options, ApiResponse::into_value)
            .await
    }

    /// caller 取自 `request.caller_request_id`（`options.caller_request_id` 被忽略）。
    /// 重放（200）不会创建新 Job：以 `value.resolution` 区分。
    pub async fn request_generation(
        &self,
        grant: &Grant,
        artifact_id: Uuid,
        request: CreateGenerationJobRequest,
        options: WriteOptions,
    ) -> Result<Delegated<GenerationRequestOutcome>, SdkError> {
        let prepared = self
            .client
            .prepare_request_generation(artifact_id, &request)?;
        self.send_write(&prepared, grant, &options, generation_request_outcome)
            .await
    }

    pub async fn cancel_generation_job(
        &self,
        grant: &Grant,
        job_id: Uuid,
        options: WriteOptions,
    ) -> Result<Delegated<idevance_artifact_contract::GenerationJobResponse>, SdkError> {
        let prepared = self
            .client
            .prepare_cancel_generation_job(job_id, options.caller_request_id)?;
        self.send_write(&prepared, grant, &options, ApiResponse::into_value)
            .await
    }

    async fn send_write<T: serde::de::DeserializeOwned, U>(
        &self,
        request: &Request<T>,
        grant: &Grant,
        options: &WriteOptions,
        into_value: fn(ApiResponse<T>) -> U,
    ) -> Result<Delegated<U>, SdkError> {
        let binding = request.binding().ok_or_else(|| {
            SdkError::InvalidInput("a delegated call requires a prepared write request".into())
        })?;
        // 签发钩子可以在这里先落签发记录再签名；任何一步失败都不会发出请求。
        let claims = self.signer.write_claims(binding, grant)?;
        let token = self.signer.sign(&claims).await?;

        let mut ctx = CallContext::new().token(token).project(grant.project_id);
        if let Some(key) = &options.idempotency_key {
            ctx = ctx.idempotency_key(key.clone());
        }
        if let Some(etag) = &options.if_match {
            ctx = ctx.if_match(etag.clone());
        }
        if let Some(id) = options.request_id {
            ctx = ctx.request_id(id);
        }
        let response = self.client.execute_raw(request, &ctx).await?;
        Ok(Delegated {
            value: into_value(response),
            delegation: claims,
        })
    }
}

impl<T> ApiResponse<T> {
    fn into_value(self) -> T {
        self.value
    }
}
