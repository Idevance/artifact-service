//! 类型化 HTTP 客户端（显式凭证面）：覆盖 OpenAPI 全部 19 个操作。
//!
//! # 两种用法
//!
//! * **直接调用**（[`ArtifactClient::create_artifact`] 等）：调用方自带已签发的
//!   凭证（[`CallContext::token`]）。探针与读操作直接可用；**写操作要求 token 的
//!   `biz.request_hash` 与本次请求字节一致**（AS 在全部写路由重算比对）。
//! * **两段式**：调用方自行签发写委托时，用 [`prepare_*`](ArtifactClient::prepare_create_artifact) 取得
//!   [`Request`]——它的字节在构造时定稿并算好指纹——签名后交给
//!   [`ArtifactClient::execute`]。发送的就是参与指纹的值，“签发-执行一致性”由
//!   构造保证。
//!
//! [`crate::DelegatingClient`] 封装了两段式，逐请求签发操作绑定 token，是
//! AI-PM 的推荐入口。
//!
//! # 重试
//!
//! 只有 GET 按 [`RetryPolicy`] 自动重试（读操作幂等）：对连接失败 / 超时与 5xx
//! 做有界指数退避。写请求从不自动重试——是否重试由调用方决定。复用同一个
//! [`Request`] 与同一枚 token 重发时指纹不变、token 仍有效，但**是否产生重复副作用**
//! 取决于 `artifact_key` / `Idempotency-Key` / `If-Match` 这些业务幂等键。

use std::fmt;
use std::marker::PhantomData;
use std::time::Duration;

use idevance_artifact_contract::{
    ArtifactPage, ArtifactVersionResponse, CreateArtifactRequest, CreateGenerationJobRequest,
    CreateReferenceRequest, CreateVersionSessionRequest, GeneratorResponse, HealthResponse,
    ListArtifactsQuery, ReadyResponse, ReferencePage, SetCurrentVersionRequest,
    UpdateArtifactRequest, VersionPage,
};
use reqwest::header::{ACCEPT, HeaderMap as ReqHeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, Method, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::Value;
use uuid::Uuid;

use crate::canonical::request_hash_v1;
use crate::delegation::Action;
use crate::error::SdkError;

/// 只读请求的重试策略（写请求永不重试）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// 首次请求之外的最大重试次数；`0` = 不重试。
    pub max_retries: u32,
    /// 首次重试前的等待；之后逐次翻倍。
    pub base_delay: Duration,
    /// 单次等待上限。
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    /// 默认不重试：行为可预测，是否重试由调用方显式决定。
    fn default() -> Self {
        Self {
            max_retries: 0,
            base_delay: Duration::from_millis(200),
            max_delay: Duration::from_secs(2),
        }
    }
}

impl RetryPolicy {
    /// 对 GET 最多重试 `max_retries` 次。
    pub fn reads(max_retries: u32) -> Self {
        Self {
            max_retries,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone)]
pub struct ArtifactClientConfig {
    /// 服务基址（`http://127.0.0.1:8110` 或带路径前缀的反向代理地址）。
    /// 不强制 https：内网 compose 服务名是合法部署形态。
    pub base_url: String,
    pub timeout: Duration,
    pub connect_timeout: Duration,
    /// 只读请求的重试策略（默认不重试）。
    pub read_retry: RetryPolicy,
}

impl ArtifactClientConfig {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            timeout: Duration::from_secs(10),
            connect_timeout: Duration::from_secs(5),
            read_retry: RetryPolicy::default(),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_connect_timeout(mut self, connect_timeout: Duration) -> Self {
        self.connect_timeout = connect_timeout;
        self
    }

    pub fn with_read_retry(mut self, read_retry: RetryPolicy) -> Self {
        self.read_retry = read_retry;
        self
    }
}

/// 一次调用的凭证与协议头。凭证注入由调用方显式提供（SDK 不缓存、不刷新）。
#[derive(Clone, Default)]
pub struct CallContext {
    pub bearer_token: Option<String>,
    pub project_id: Option<Uuid>,
    pub idempotency_key: Option<String>,
    pub if_match: Option<String>,
    /// 透传 `X-Request-Id`（服务端回显，并写入错误信封的 `request_id`）。
    pub request_id: Option<Uuid>,
}

impl fmt::Debug for CallContext {
    /// bearer token 不进日志。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallContext")
            .field(
                "bearer_token",
                &self.bearer_token.as_deref().map(|_| "<redacted>"),
            )
            .field("project_id", &self.project_id)
            .field("idempotency_key", &self.idempotency_key)
            .field("if_match", &self.if_match)
            .field("request_id", &self.request_id)
            .finish()
    }
}

impl CallContext {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn token(mut self, token: impl Into<String>) -> Self {
        self.bearer_token = Some(token.into());
        self
    }

    pub fn project(mut self, project_id: Uuid) -> Self {
        self.project_id = Some(project_id);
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

    fn headers(&self) -> Result<ReqHeaderMap, SdkError> {
        let mut headers = ReqHeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        let mut insert = |name: &'static str, value: &str| -> Result<(), SdkError> {
            headers.insert(
                HeaderName::from_static(name),
                HeaderValue::from_str(value).map_err(|_| {
                    SdkError::InvalidInput(format!("{name} is not a valid HTTP header value"))
                })?,
            );
            Ok(())
        };
        if let Some(project) = self.project_id {
            insert("x-project-id", &project.to_string())?;
        }
        if let Some(key) = &self.idempotency_key {
            insert("idempotency-key", key)?;
        }
        if let Some(etag) = &self.if_match {
            insert("if-match", etag)?;
        }
        if let Some(id) = self.request_id {
            insert("x-request-id", &id.to_string())?;
        }
        if let Some(token) = &self.bearer_token {
            // 空白或控制字符会被静默折叠成另一个凭证，这里直接拒绝。
            let token = token.trim();
            if token.is_empty() || token.chars().any(char::is_control) {
                return Err(SdkError::InvalidInput(
                    "bearer token must be non-empty and contain no control characters".into(),
                ));
            }
            headers.insert(
                reqwest::header::AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
                    SdkError::InvalidInput("bearer token is not a valid HTTP header value".into())
                })?,
            );
        }
        Ok(headers)
    }
}

/// Artifact 创建解析语义（ART-04E §7，响应头 `X-Artifact-Resolution`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactResolution {
    Created,
    ExistingKey,
    IdempotencyReplay,
}

impl ArtifactResolution {
    pub fn as_str(self) -> &'static str {
        match self {
            ArtifactResolution::Created => "created",
            ArtifactResolution::ExistingKey => "existing_key",
            ArtifactResolution::IdempotencyReplay => "idempotency_replay",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "created" => Some(ArtifactResolution::Created),
            "existing_key" => Some(ArtifactResolution::ExistingKey),
            "idempotency_replay" => Some(ArtifactResolution::IdempotencyReplay),
            _ => None,
        }
    }
}

/// 创建结果：Artifact 本体 + 解析语义（旧服务不返回该头时为 `None`）。
#[derive(Debug, Clone)]
pub struct CreateArtifactOutcome {
    pub artifact: idevance_artifact_contract::ArtifactResponse,
    pub resolution: Option<ArtifactResolution>,
}

/// GenerationJob 创建解析语义（ART-04G v3 §5.5，响应头 `X-Generation-Job-Resolution`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenerationJobResolution {
    /// 202：新建 Job。
    Created,
    /// 200：`caller_request_id` 与创建立指纹命中已有 Job（零写入）。
    CallerRequestReplay,
    /// 200：Idempotency-Key 与请求体哈希命中已有 Job。
    IdempotencyReplay,
}

impl GenerationJobResolution {
    pub fn as_str(self) -> &'static str {
        match self {
            GenerationJobResolution::Created => "created",
            GenerationJobResolution::CallerRequestReplay => "caller_request_replay",
            GenerationJobResolution::IdempotencyReplay => "idempotency_replay",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "created" => Some(GenerationJobResolution::Created),
            "caller_request_replay" => Some(GenerationJobResolution::CallerRequestReplay),
            "idempotency_replay" => Some(GenerationJobResolution::IdempotencyReplay),
            _ => None,
        }
    }
}

/// 生成请求结果：Job 本体 + 解析语义。
#[derive(Debug, Clone)]
pub struct GenerationRequestOutcome {
    pub job: idevance_artifact_contract::GenerationJobResponse,
    pub resolution: Option<GenerationJobResolution>,
}

/// 写路由（与服务端 `WriteOperationType` 一一对应，矩阵 W1–W9）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WriteRoute {
    /// POST /v1/artifacts
    ArtifactCreate,
    /// PATCH /v1/artifacts/{artifact_id}
    ArtifactPatchMetadata,
    /// POST /v1/artifacts/{artifact_id}/versions
    VersionSessionCreate,
    /// POST /v1/artifacts/{artifact_id}/versions/{version_id}/commit
    VersionCommit,
    /// POST /v1/artifacts/{artifact_id}/current-version
    CurrentVersionSet,
    /// POST /v1/artifacts/{artifact_id}/references
    ReferenceCreate,
    /// DELETE /v1/artifacts/{artifact_id}/references/{reference_id}
    ReferenceRemove,
    /// POST /v1/artifacts/{artifact_id}/generation-jobs
    GenerationRequest,
    /// POST /v1/generation-jobs/{job_id}/cancel
    GenerationCancel,
}

impl WriteRoute {
    /// 本路由要求的唯一精确动作（服务端 `delegation.require` 的同一映射）。
    pub fn action(self) -> Action {
        match self {
            WriteRoute::ArtifactCreate => Action::ArtifactCreate,
            WriteRoute::ArtifactPatchMetadata => Action::ArtifactUpdateMetadata,
            WriteRoute::VersionSessionCreate => Action::VersionCreate,
            WriteRoute::VersionCommit => Action::VersionCommit,
            WriteRoute::CurrentVersionSet => Action::VersionSetCurrent,
            WriteRoute::ReferenceCreate => Action::ReferenceWrite,
            WriteRoute::ReferenceRemove => Action::ReferenceRemove,
            WriteRoute::GenerationRequest => Action::GenerationRequest,
            WriteRoute::GenerationCancel => Action::GenerationCancel,
        }
    }

    fn method(self) -> Method {
        match self {
            WriteRoute::ArtifactPatchMetadata => Method::PATCH,
            WriteRoute::ReferenceRemove => Method::DELETE,
            _ => Method::POST,
        }
    }
}

/// 写请求的操作绑定事实：签发委托 token 的依据（与服务层
/// `WriteOperationBinding` 同语义）。指纹在 [`Request`] 构造时按 v1 规范算好。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteBinding {
    route: WriteRoute,
    method: Method,
    path: String,
    caller_request_id: Option<Uuid>,
    request_hash: String,
    target_artifact_id: Option<Uuid>,
    target_job_id: Option<Uuid>,
}

impl WriteBinding {
    pub fn route(&self) -> WriteRoute {
        self.route
    }

    pub fn action(&self) -> Action {
        self.route.action()
    }

    /// HTTP method（大写）。
    pub fn method(&self) -> &str {
        self.method.as_str()
    }

    /// 实例化路径（参与指纹；不含 query）。
    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn caller_request_id(&self) -> Option<Uuid> {
        self.caller_request_id
    }

    /// v1 请求指纹（claim `biz.request_hash`）。
    pub fn request_hash(&self) -> &str {
        &self.request_hash
    }

    pub fn target_artifact_id(&self) -> Option<Uuid> {
        self.target_artifact_id
    }

    pub fn job_id(&self) -> Option<Uuid> {
        self.target_job_id
    }
}

/// 已定稿的请求：URL、header 之外的全部内容（method / path / body 字节）在构造
/// 时固定；写请求同时持有其 v1 指纹。可克隆、可重复执行。
pub struct Request<T> {
    method: Method,
    url: String,
    body: Option<Vec<u8>>,
    binding: Option<WriteBinding>,
    marker: PhantomData<fn() -> T>,
}

impl<T> Clone for Request<T> {
    fn clone(&self) -> Self {
        Self {
            method: self.method.clone(),
            url: self.url.clone(),
            body: self.body.clone(),
            binding: self.binding.clone(),
            marker: PhantomData,
        }
    }
}

impl<T> fmt::Debug for Request<T> {
    /// 不打印 body：生成输入正文不得进入日志。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("write", &self.binding.is_some())
            .finish_non_exhaustive()
    }
}

enum WriteBody {
    Json(Value),
    Empty,
}

impl<T> Request<T> {
    fn write(
        route: WriteRoute,
        path: String,
        body: WriteBody,
        caller_request_id: Option<Uuid>,
        target_artifact_id: Option<Uuid>,
        target_job_id: Option<Uuid>,
    ) -> Result<Self, SdkError> {
        let method = route.method();
        // 无 body 端点：v1 指纹 body 段 = 字面量 null（契约 §3.1.3）。
        let value = match &body {
            WriteBody::Json(value) => value.clone(),
            WriteBody::Empty => Value::Null,
        };
        // 浮点等无法指纹化的 body 在这里失败——早于签名与任何网络请求。
        let request_hash =
            request_hash_v1(method.as_str(), &path, caller_request_id, Some(&value))?;
        let bytes = match body {
            // 发送的字节就是参与指纹的值的序列化：AS 解析后得到同一个 Value。
            WriteBody::Json(value) => {
                Some(
                    serde_json::to_vec(&value).map_err(|e| SdkError::Unexpected {
                        status: 0,
                        body: format!("request body could not be serialized: {e}"),
                    })?,
                )
            }
            WriteBody::Empty => None,
        };
        Ok(Self {
            method: method.clone(),
            url: path.clone(),
            body: bytes,
            binding: Some(WriteBinding {
                route,
                method,
                path,
                caller_request_id,
                request_hash,
                target_artifact_id,
                target_job_id,
            }),
            marker: PhantomData,
        })
    }

    fn get(url: String) -> Self {
        Self {
            method: Method::GET,
            url,
            body: None,
            binding: None,
            marker: PhantomData,
        }
    }

    /// HTTP method。
    pub fn method(&self) -> &Method {
        &self.method
    }

    /// 路径（含 query），不含服务基址。
    pub fn url(&self) -> &str {
        &self.url
    }

    /// 将要发送的 body 字节（无 body 端点为 `None`）。
    pub fn body(&self) -> Option<&[u8]> {
        self.body.as_deref()
    }

    /// 写请求的操作绑定（读请求为 `None`）。
    pub fn binding(&self) -> Option<&WriteBinding> {
        self.binding.as_ref()
    }

    pub fn is_write(&self) -> bool {
        self.binding.is_some()
    }
}

/// 一次成功响应：反序列化后的值、状态码与响应头（ETag / Location / 解析语义头）。
#[derive(Debug, Clone)]
pub struct ApiResponse<T> {
    pub value: T,
    pub status: StatusCode,
    pub headers: ReqHeaderMap,
}

impl<T> ApiResponse<T> {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }
}

pub(crate) fn artifact_create_outcome(
    response: ApiResponse<idevance_artifact_contract::ArtifactResponse>,
) -> CreateArtifactOutcome {
    let resolution = response
        .header("x-artifact-resolution")
        .and_then(ArtifactResolution::parse);
    CreateArtifactOutcome {
        artifact: response.value,
        resolution,
    }
}

pub(crate) fn generation_request_outcome(
    response: ApiResponse<idevance_artifact_contract::GenerationJobResponse>,
) -> GenerationRequestOutcome {
    let resolution = response
        .header("x-generation-job-resolution")
        .and_then(GenerationJobResolution::parse);
    GenerationRequestOutcome {
        job: response.value,
        resolution,
    }
}

fn path_with_query(path: &str, pairs: &[(&str, Option<String>)]) -> String {
    let mut url = reqwest::Url::parse("http://sdk.invalid").expect("placeholder URL is valid");
    url.set_path(path);
    {
        let mut query = url.query_pairs_mut();
        for (key, value) in pairs {
            if let Some(value) = value {
                query.append_pair(key, value);
            }
        }
    }
    match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_string(),
    }
}

fn is_transport_blip(err: &reqwest::Error) -> bool {
    err.is_connect() || err.is_timeout()
}

#[derive(Clone)]
pub struct ArtifactClient {
    base_url: String,
    http: Client,
    read_retry: RetryPolicy,
}

impl fmt::Debug for ArtifactClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArtifactClient")
            .field("base_url", &self.base_url)
            .field("read_retry", &self.read_retry)
            .finish()
    }
}

impl ArtifactClient {
    pub fn new(config: ArtifactClientConfig) -> Result<Self, SdkError> {
        let parsed = reqwest::Url::parse(&config.base_url).map_err(|_| {
            SdkError::InvalidInput(format!("base_url '{}' is not a valid URL", config.base_url))
        })?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err(SdkError::InvalidInput(format!(
                "base_url '{}' must be an absolute http(s) URL",
                config.base_url
            )));
        }
        let http = Client::builder()
            .timeout(config.timeout)
            .connect_timeout(config.connect_timeout)
            // 携带委托 token 的请求不跟随重定向：3xx 一律按错误暴露，不把凭证
            // 带到调用方没有配置过的地址。
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            base_url: config.base_url.trim_end_matches('/').to_string(),
            http,
            read_retry: config.read_retry,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn read_retry(&self) -> RetryPolicy {
        self.read_retry
    }

    /// SDK 版本（`CARGO_PKG_VERSION`），排障时与服务端 `/v1/health` 的 version 对照。
    pub fn sdk_version() -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    // ── 无凭证探针 ──────────────────────────────────────────────────────

    pub async fn health(&self) -> Result<HealthResponse, SdkError> {
        self.get("/v1/health", &CallContext::new()).await
    }

    /// 依赖就绪检查。未就绪时服务端返回 503 + 同一 schema（`status=not_ready`）：
    /// 只要响应体合法就作为 `Ok` 返回，由调用方读 `status` / `components` 判断。
    pub async fn ready(&self) -> Result<ReadyResponse, SdkError> {
        let request = Request::<ReadyResponse>::get("/v1/ready".into());
        let response = self.send_once(&request, &CallContext::new()).await?;
        let status = response.status();
        let bytes = response.bytes().await?;
        if (status == StatusCode::OK || status == StatusCode::SERVICE_UNAVAILABLE)
            && let Ok(ready) = serde_json::from_slice::<ReadyResponse>(&bytes)
        {
            return Ok(ready);
        }
        Err(SdkError::from_error_status(status.as_u16(), &bytes))
    }

    // ── 两段式：预备（定稿字节 + 指纹）→ 执行 ───────────────────────────

    /// `caller_request_id` 为 `None` 时生成随机值。它是操作绑定键（语义见
    /// [`crate::WriteOptions`]）；重发同一请求时复用同一个 [`Request`]，指纹才与
    /// 已签发的 token 一致。
    pub fn prepare_create_artifact(
        &self,
        request: &CreateArtifactRequest,
        caller_request_id: Option<Uuid>,
    ) -> Result<Request<idevance_artifact_contract::ArtifactResponse>, SdkError> {
        Request::write(
            WriteRoute::ArtifactCreate,
            "/v1/artifacts".into(),
            WriteBody::Json(serde_json::to_value(request)?),
            Some(caller_request_id.unwrap_or_else(Uuid::new_v4)),
            None,
            None,
        )
    }

    pub fn prepare_patch_artifact(
        &self,
        artifact_id: Uuid,
        request: &UpdateArtifactRequest,
        caller_request_id: Option<Uuid>,
    ) -> Result<Request<idevance_artifact_contract::ArtifactResponse>, SdkError> {
        Request::write(
            WriteRoute::ArtifactPatchMetadata,
            format!("/v1/artifacts/{artifact_id}"),
            WriteBody::Json(serde_json::to_value(request)?),
            Some(caller_request_id.unwrap_or_else(Uuid::new_v4)),
            Some(artifact_id),
            None,
        )
    }

    pub fn prepare_create_version_session(
        &self,
        artifact_id: Uuid,
        request: &CreateVersionSessionRequest,
        caller_request_id: Option<Uuid>,
    ) -> Result<Request<ArtifactVersionResponse>, SdkError> {
        Request::write(
            WriteRoute::VersionSessionCreate,
            format!("/v1/artifacts/{artifact_id}/versions"),
            WriteBody::Json(serde_json::to_value(request)?),
            Some(caller_request_id.unwrap_or_else(Uuid::new_v4)),
            Some(artifact_id),
            None,
        )
    }

    pub fn prepare_commit_version(
        &self,
        artifact_id: Uuid,
        version_id: Uuid,
        caller_request_id: Option<Uuid>,
    ) -> Result<Request<ArtifactVersionResponse>, SdkError> {
        Request::write(
            WriteRoute::VersionCommit,
            format!("/v1/artifacts/{artifact_id}/versions/{version_id}/commit"),
            WriteBody::Empty,
            Some(caller_request_id.unwrap_or_else(Uuid::new_v4)),
            Some(artifact_id),
            None,
        )
    }

    pub fn prepare_set_current_version(
        &self,
        artifact_id: Uuid,
        request: &SetCurrentVersionRequest,
        caller_request_id: Option<Uuid>,
    ) -> Result<Request<idevance_artifact_contract::ArtifactResponse>, SdkError> {
        Request::write(
            WriteRoute::CurrentVersionSet,
            format!("/v1/artifacts/{artifact_id}/current-version"),
            WriteBody::Json(serde_json::to_value(request)?),
            Some(caller_request_id.unwrap_or_else(Uuid::new_v4)),
            Some(artifact_id),
            None,
        )
    }

    pub fn prepare_create_reference(
        &self,
        artifact_id: Uuid,
        request: &CreateReferenceRequest,
        caller_request_id: Option<Uuid>,
    ) -> Result<Request<idevance_artifact_contract::ReferenceResponse>, SdkError> {
        Request::write(
            WriteRoute::ReferenceCreate,
            format!("/v1/artifacts/{artifact_id}/references"),
            WriteBody::Json(serde_json::to_value(request)?),
            Some(caller_request_id.unwrap_or_else(Uuid::new_v4)),
            Some(artifact_id),
            None,
        )
    }

    pub fn prepare_remove_reference(
        &self,
        artifact_id: Uuid,
        reference_id: Uuid,
        caller_request_id: Option<Uuid>,
    ) -> Result<Request<()>, SdkError> {
        Request::write(
            WriteRoute::ReferenceRemove,
            format!("/v1/artifacts/{artifact_id}/references/{reference_id}"),
            WriteBody::Empty,
            Some(caller_request_id.unwrap_or_else(Uuid::new_v4)),
            Some(artifact_id),
            None,
        )
    }

    /// 生成请求的 caller 取自请求体 `caller_request_id`（AS 以 body 字段与 token
    /// claim 交叉比对，二者必须相等）。
    pub fn prepare_request_generation(
        &self,
        artifact_id: Uuid,
        request: &CreateGenerationJobRequest,
    ) -> Result<Request<idevance_artifact_contract::GenerationJobResponse>, SdkError> {
        Request::write(
            WriteRoute::GenerationRequest,
            format!("/v1/artifacts/{artifact_id}/generation-jobs"),
            WriteBody::Json(serde_json::to_value(request)?),
            Some(request.caller_request_id),
            Some(artifact_id),
            None,
        )
    }

    pub fn prepare_cancel_generation_job(
        &self,
        job_id: Uuid,
        caller_request_id: Option<Uuid>,
    ) -> Result<Request<idevance_artifact_contract::GenerationJobResponse>, SdkError> {
        Request::write(
            WriteRoute::GenerationCancel,
            format!("/v1/generation-jobs/{job_id}/cancel"),
            WriteBody::Empty,
            Some(caller_request_id.unwrap_or_else(Uuid::new_v4)),
            None,
            Some(job_id),
        )
    }

    /// 发送一个已预备的请求并返回值（丢弃响应头）。
    pub async fn execute<T: DeserializeOwned>(
        &self,
        request: &Request<T>,
        ctx: &CallContext,
    ) -> Result<T, SdkError> {
        Ok(self.execute_raw(request, ctx).await?.value)
    }

    /// [`Self::execute`] 的完整形式：同时返回状态码与响应头。
    pub async fn execute_raw<T: DeserializeOwned>(
        &self,
        request: &Request<T>,
        ctx: &CallContext,
    ) -> Result<ApiResponse<T>, SdkError> {
        let mut retries_left = if request.method == Method::GET {
            self.read_retry.max_retries
        } else {
            0
        };
        let mut delay = self.read_retry.base_delay;
        loop {
            match self.send_once(request, ctx).await {
                Ok(response) => {
                    let status = response.status();
                    if retries_left > 0 && status.is_server_error() {
                        retries_left -= 1;
                    } else {
                        return decode(response).await;
                    }
                }
                // 连接失败 / 超时才重试；构造类错误（参数非法）原样返回。
                Err(SdkError::Transport(ref err)) if retries_left > 0 && is_transport_blip(err) => {
                    retries_left -= 1;
                }
                Err(err) => return Err(err),
            }
            tokio::time::sleep(delay).await;
            delay = delay.saturating_mul(2).min(self.read_retry.max_delay);
        }
    }

    async fn send_once<T>(
        &self,
        request: &Request<T>,
        ctx: &CallContext,
    ) -> Result<reqwest::Response, SdkError> {
        let mut builder = self
            .http
            .request(
                request.method.clone(),
                format!("{}{}", self.base_url, request.url),
            )
            .headers(ctx.headers()?);
        if let Some(body) = &request.body {
            builder = builder
                .header(
                    reqwest::header::CONTENT_TYPE,
                    HeaderValue::from_static("application/json"),
                )
                .body(body.clone());
        }
        Ok(builder.send().await?)
    }

    // ── Generator 注册表 ────────────────────────────────────────────────

    /// 需 `generation:read`；注册表全局共享，不需要 `X-Project-Id`。
    pub async fn generators(&self, ctx: &CallContext) -> Result<Vec<GeneratorResponse>, SdkError> {
        #[derive(serde::Deserialize)]
        struct Generators {
            generators: Vec<GeneratorResponse>,
        }
        let wrapped: Generators = self.get("/v1/generators", ctx).await?;
        Ok(wrapped.generators)
    }

    // ── Artifact ────────────────────────────────────────────────────────

    pub async fn create_artifact(
        &self,
        request: CreateArtifactRequest,
        ctx: &CallContext,
    ) -> Result<idevance_artifact_contract::ArtifactResponse, SdkError> {
        self.execute(&self.prepare_create_artifact(&request, None)?, ctx)
            .await
    }

    /// 与 [`Self::create_artifact`] 相同的创建调用，但额外暴露
    /// `X-Artifact-Resolution`（created / existing_key / idempotency_replay）。
    pub async fn create_artifact_with_resolution(
        &self,
        request: CreateArtifactRequest,
        ctx: &CallContext,
    ) -> Result<CreateArtifactOutcome, SdkError> {
        let prepared = self.prepare_create_artifact(&request, None)?;
        Ok(artifact_create_outcome(
            self.execute_raw(&prepared, ctx).await?,
        ))
    }

    pub async fn get_artifact(
        &self,
        artifact_id: Uuid,
        ctx: &CallContext,
    ) -> Result<idevance_artifact_contract::ArtifactResponse, SdkError> {
        self.get(&format!("/v1/artifacts/{artifact_id}"), ctx).await
    }

    pub async fn list_artifacts(
        &self,
        query: ListArtifactsQuery,
        ctx: &CallContext,
    ) -> Result<ArtifactPage, SdkError> {
        if ctx.project_id.is_none() {
            return Err(SdkError::InvalidInput(
                "list_artifacts requires CallContext.project_id".into(),
            ));
        }
        let path = path_with_query(
            "/v1/artifacts",
            &[
                ("limit", query.limit.map(|v| v.to_string())),
                ("cursor", query.cursor),
                ("artifact_type", query.artifact_type),
                ("lifecycle_state", query.lifecycle_state),
            ],
        );
        self.get(&path, ctx).await
    }

    /// `If-Match` 取自 `ctx.if_match`（Artifact 的 `etag`）。
    pub async fn patch_artifact(
        &self,
        artifact_id: Uuid,
        request: UpdateArtifactRequest,
        ctx: &CallContext,
    ) -> Result<idevance_artifact_contract::ArtifactResponse, SdkError> {
        self.execute(
            &self.prepare_patch_artifact(artifact_id, &request, None)?,
            ctx,
        )
        .await
    }

    pub async fn set_current_version(
        &self,
        artifact_id: Uuid,
        request: SetCurrentVersionRequest,
        ctx: &CallContext,
    ) -> Result<idevance_artifact_contract::ArtifactResponse, SdkError> {
        self.execute(
            &self.prepare_set_current_version(artifact_id, &request, None)?,
            ctx,
        )
        .await
    }

    // ── Version ─────────────────────────────────────────────────────────

    /// 创建 pending 版本会话（对象须已上传 file-service）。
    pub async fn create_version_session(
        &self,
        artifact_id: Uuid,
        request: CreateVersionSessionRequest,
        ctx: &CallContext,
    ) -> Result<ArtifactVersionResponse, SdkError> {
        self.execute(
            &self.prepare_create_version_session(artifact_id, &request, None)?,
            ctx,
        )
        .await
    }

    /// 列出版本（`version_number` 降序）；`limit` 缺省时服务端取 50。
    pub async fn list_versions(
        &self,
        artifact_id: Uuid,
        limit: Option<i64>,
        ctx: &CallContext,
    ) -> Result<VersionPage, SdkError> {
        let path = path_with_query(
            &format!("/v1/artifacts/{artifact_id}/versions"),
            &[("limit", limit.map(|v| v.to_string()))],
        );
        self.get(&path, ctx).await
    }

    pub async fn get_version(
        &self,
        artifact_id: Uuid,
        version_id: Uuid,
        ctx: &CallContext,
    ) -> Result<ArtifactVersionResponse, SdkError> {
        self.get(
            &format!("/v1/artifacts/{artifact_id}/versions/{version_id}"),
            ctx,
        )
        .await
    }

    /// 校验对象指纹并提交 Version（`pending → ready`）。
    pub async fn commit_version(
        &self,
        artifact_id: Uuid,
        version_id: Uuid,
        ctx: &CallContext,
    ) -> Result<ArtifactVersionResponse, SdkError> {
        self.execute(
            &self.prepare_commit_version(artifact_id, version_id, None)?,
            ctx,
        )
        .await
    }

    // ── Reference ───────────────────────────────────────────────────────

    pub async fn create_reference(
        &self,
        artifact_id: Uuid,
        request: CreateReferenceRequest,
        ctx: &CallContext,
    ) -> Result<idevance_artifact_contract::ReferenceResponse, SdkError> {
        self.execute(
            &self.prepare_create_reference(artifact_id, &request, None)?,
            ctx,
        )
        .await
    }

    /// 列出有效引用。
    pub async fn list_references(
        &self,
        artifact_id: Uuid,
        ctx: &CallContext,
    ) -> Result<ReferencePage, SdkError> {
        self.get(&format!("/v1/artifacts/{artifact_id}/references"), ctx)
            .await
    }

    pub async fn remove_reference(
        &self,
        artifact_id: Uuid,
        reference_id: Uuid,
        ctx: &CallContext,
    ) -> Result<(), SdkError> {
        self.execute(
            &self.prepare_remove_reference(artifact_id, reference_id, None)?,
            ctx,
        )
        .await
    }

    // ── GenerationJob ───────────────────────────────────────────────────

    pub async fn request_generation(
        &self,
        artifact_id: Uuid,
        request: CreateGenerationJobRequest,
        ctx: &CallContext,
    ) -> Result<idevance_artifact_contract::GenerationJobResponse, SdkError> {
        self.execute(
            &self.prepare_request_generation(artifact_id, &request)?,
            ctx,
        )
        .await
    }

    /// 与 [`Self::request_generation`] 相同，但额外暴露
    /// `X-Generation-Job-Resolution`（created / caller_request_replay /
    /// idempotency_replay）——重放时不会创建新 Job，调用方必须据此区分。
    pub async fn request_generation_with_resolution(
        &self,
        artifact_id: Uuid,
        request: CreateGenerationJobRequest,
        ctx: &CallContext,
    ) -> Result<GenerationRequestOutcome, SdkError> {
        let prepared = self.prepare_request_generation(artifact_id, &request)?;
        Ok(generation_request_outcome(
            self.execute_raw(&prepared, ctx).await?,
        ))
    }

    /// 按 `caller_request_id` 解析 Job（响应丢失后的恢复路径）。
    pub async fn get_generation_job_by_caller_request(
        &self,
        caller_request_id: Uuid,
        ctx: &CallContext,
    ) -> Result<idevance_artifact_contract::GenerationJobResponse, SdkError> {
        self.get(
            &format!("/v1/generation-jobs/by-caller-request/{caller_request_id}"),
            ctx,
        )
        .await
    }

    /// 查询 Job 状态。响应不含输入正文。
    pub async fn get_generation_job(
        &self,
        job_id: Uuid,
        ctx: &CallContext,
    ) -> Result<idevance_artifact_contract::GenerationJobResponse, SdkError> {
        self.get(&format!("/v1/generation-jobs/{job_id}"), ctx)
            .await
    }

    /// 取消 Job（尽力而为）：queued / retry_wait 直接取消；running 只登记取消请求
    /// （`cancel_requested=true`，终态由 Worker 确认）；终态 Job 原样返回。
    pub async fn cancel_generation_job(
        &self,
        job_id: Uuid,
        ctx: &CallContext,
    ) -> Result<idevance_artifact_contract::GenerationJobResponse, SdkError> {
        self.execute(&self.prepare_cancel_generation_job(job_id, None)?, ctx)
            .await
    }

    // ── HTTP 基元 ───────────────────────────────────────────────────────

    async fn get<T: DeserializeOwned>(&self, path: &str, ctx: &CallContext) -> Result<T, SdkError> {
        self.execute(&Request::get(path.to_string()), ctx).await
    }
}

async fn decode<T: DeserializeOwned>(
    response: reqwest::Response,
) -> Result<ApiResponse<T>, SdkError> {
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.bytes().await?;
    if !status.is_success() {
        return Err(SdkError::from_error_status(status.as_u16(), &bytes));
    }
    // 204 等空 body 按 JSON `null` 反序列化：`Request<()>` 由此得到 `()`。
    let source: &[u8] = if bytes.is_empty() { b"null" } else { &bytes };
    let value = serde_json::from_slice(source).map_err(|e| SdkError::Unexpected {
        status: status.as_u16(),
        body: format!("response deserialization failed: {e}"),
    })?;
    Ok(ApiResponse {
        value,
        status,
        headers,
    })
}
