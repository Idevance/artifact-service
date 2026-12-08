//! 委托 claims（WP 契约 v0.3 §3.1.1）：动作枚举、授权事实与待签发 claims。
//!
//! SDK 是签发方的**机制**，不是决策者：是否应当委托由 AI-PM 的业务意图接口
//! 判定（契约 §3.3 红线），并把结论填进 [`Grant`]；SDK 只负责把一次具体请求
//! 所需的 claims 组装正确：
//!
//! * `actions` 恒为**单个**精确动作，由被调用的操作决定——调用方无法指定通配
//!   或多余动作（Q3/Q4）；
//! * 写委托必带 `caller_request_id` + `biz.request_hash(_alg)`，指纹取自
//!   [`crate::Request`] 在构造时定稿的字节（V10）；
//! * `artifact_id` / `operation_id` 目标绑定按路由规则校验，不一致在签名**之前**
//!   失败（fail-closed，而不是等 AS 返回 403）。

use std::fmt;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

use crate::client::WriteBinding;
use crate::error::SdkError;

/// 委托 Token 固定受众（契约 §3.1.1；AS 侧为编译期常量，不可配置）。
pub const DELEGATION_AUDIENCE: &str = "artifact-service";
/// `purpose` 固定值。
pub const DELEGATION_PURPOSE: &str = "delegation";
/// Token TTL 硬上限（Q1 裁决；AS 对超出者直接拒绝）。
pub const MAX_TOKEN_TTL: Duration = Duration::from_secs(300);
/// Token TTL 建议值（Q1 裁决）。
pub const RECOMMENDED_TOKEN_TTL: Duration = Duration::from_secs(120);

/// AS 精确动作（Q4：15 个，无通配）。字符串形式与 token `actions` claim 相同。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Action {
    ArtifactRead,
    ArtifactCreate,
    ArtifactUpdateMetadata,
    ArtifactArchive,
    ArtifactDelete,
    VersionCreate,
    VersionRead,
    VersionCommit,
    VersionSetCurrent,
    ReferenceWrite,
    ReferenceRemove,
    GenerationRequest,
    GenerationRead,
    GenerationCancel,
    OutputDownload,
}

impl Action {
    /// 全部 15 个精确动作。
    pub const ALL: &'static [Action] = &[
        Action::ArtifactRead,
        Action::ArtifactCreate,
        Action::ArtifactUpdateMetadata,
        Action::ArtifactArchive,
        Action::ArtifactDelete,
        Action::VersionCreate,
        Action::VersionRead,
        Action::VersionCommit,
        Action::VersionSetCurrent,
        Action::ReferenceWrite,
        Action::ReferenceRemove,
        Action::GenerationRequest,
        Action::GenerationRead,
        Action::GenerationCancel,
        Action::OutputDownload,
    ];

    /// token `actions` claim 中的稳定字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            Action::ArtifactRead => "artifact:read",
            Action::ArtifactCreate => "artifact:create",
            Action::ArtifactUpdateMetadata => "artifact:update_metadata",
            Action::ArtifactArchive => "artifact:archive",
            Action::ArtifactDelete => "artifact:delete",
            Action::VersionCreate => "version:create",
            Action::VersionRead => "version:read",
            Action::VersionCommit => "version:commit",
            Action::VersionSetCurrent => "version:set_current",
            Action::ReferenceWrite => "reference:write",
            Action::ReferenceRemove => "reference:remove",
            Action::GenerationRequest => "generation:request",
            Action::GenerationRead => "generation:read",
            Action::GenerationCancel => "generation:cancel",
            Action::OutputDownload => "output:download",
        }
    }

    /// 解析动作字符串（未知值 → `None`，绝不回落为通配）。
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|action| action.as_str() == raw)
    }

    /// 是否写动作（契约 §5.3 的 11 个：写委托必须携带 `caller_request_id`）。
    pub fn is_write(self) -> bool {
        !matches!(
            self,
            Action::ArtifactRead
                | Action::VersionRead
                | Action::GenerationRead
                | Action::OutputDownload
        )
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 只读动作：读委托不绑定具体请求，签发后可在 TTL 内复用。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReadAction {
    ArtifactRead,
    VersionRead,
    GenerationRead,
}

impl ReadAction {
    pub fn action(self) -> Action {
        match self {
            ReadAction::ArtifactRead => Action::ArtifactRead,
            ReadAction::VersionRead => Action::VersionRead,
            ReadAction::GenerationRead => Action::GenerationRead,
        }
    }
}

/// 主体类别（`actor_type`，缺省 `user`；白名单外 AS 拒绝）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ActorType {
    #[default]
    User,
    Agent,
    Service,
}

impl ActorType {
    fn as_str(self) -> &'static str {
        match self {
            ActorType::User => "user",
            ActorType::Agent => "agent",
            ActorType::Service => "service",
        }
    }
}

/// 一次业务委托的授权事实：AI-PM 完成业务授权判定后给出，SDK 据此签发。
///
/// `tenant_id` / `project_id` 必须来自 AI-PM 已验证的会话与成员关系，而不是
///客户端裸传（契约 Q2 / §3.3 #6）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    /// AI-PM 内部租户 UUID（授权作用域唯一来源，P0-01）。
    pub tenant_id: Uuid,
    /// 目标项目（AI-PM DB 验证过的成员关系）。
    pub project_id: Uuid,
    /// 实际用户（LMMS `sub` 原样传递），非空。
    pub subject: String,
    pub actor_type: ActorType,
    /// 仅来源追溯：LMMS 数值 tid 的字符串形式；不参与授权。
    pub lmms_tid: Option<String>,
    /// AI-PM 侧签发记录 ID（`pm_delegation` 外键）。
    pub delegation_id: Uuid,
    /// 把委托收窄到单个 Artifact（可选）。目标寻址的写路由上 AS 强制相等；
    /// Artifact 创建与 Job 取消没有可比对的目标，携带即被拒。
    pub artifact_id: Option<Uuid>,
    /// 稳定操作标识（可选）。目前只有取消路由在契约内冻结语法
    /// （`generation_job:{job_id}`），SDK 自动填入；其余路由 AS 不比对。
    pub operation_id: Option<String>,
    /// 与 AS-2 durable caller identity 串联的业务标识（不承担授权语义）。
    pub task_run_id: Option<String>,
}

impl Grant {
    /// 人类用户的委托；其余字段按需用 builder 补充。
    pub fn new(
        tenant_id: Uuid,
        project_id: Uuid,
        subject: impl Into<String>,
        delegation_id: Uuid,
    ) -> Self {
        Self {
            tenant_id,
            project_id,
            subject: subject.into(),
            actor_type: ActorType::User,
            lmms_tid: None,
            delegation_id,
            artifact_id: None,
            operation_id: None,
            task_run_id: None,
        }
    }

    pub fn actor_type(mut self, actor_type: ActorType) -> Self {
        self.actor_type = actor_type;
        self
    }

    pub fn lmms_tid(mut self, lmms_tid: impl Into<String>) -> Self {
        self.lmms_tid = Some(lmms_tid.into());
        self
    }

    /// 收窄到单个 Artifact。
    pub fn narrowed_to(mut self, artifact_id: Uuid) -> Self {
        self.artifact_id = Some(artifact_id);
        self
    }

    pub fn operation_id(mut self, operation_id: impl Into<String>) -> Self {
        self.operation_id = Some(operation_id.into());
        self
    }

    pub fn task_run_id(mut self, task_run_id: impl Into<String>) -> Self {
        self.task_run_id = Some(task_run_id.into());
        self
    }
}

/// 待签发（或已签发）的委托 claims：即将被签名的全部字段。
///
/// 只能由 SDK 为一次具体请求构造（字段私有），因此不变量——单动作、写委托带
/// 指纹配对、TTL 不超限、目标绑定一致——不可能被调用方绕过。调用方的签发
/// 钩子（[`crate::DelegationSigner::sign`]）在签名前读取它来持久化签发记录。
#[derive(Clone, Serialize)]
pub struct DelegationClaims {
    iss: String,
    sub: String,
    aud: &'static str,
    purpose: &'static str,
    tenant_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    lmms_tid: Option<String>,
    project_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    artifact_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    operation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    caller_request_id: Option<Uuid>,
    actions: Vec<&'static str>,
    iat: i64,
    exp: i64,
    jti: Uuid,
    delegation_id: Uuid,
    actor_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    biz: Option<BizClaims>,
}

#[derive(Debug, Clone, Serialize)]
struct BizClaims {
    #[serde(skip_serializing_if = "Option::is_none")]
    task_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_hash_alg: Option<&'static str>,
}

impl fmt::Debug for DelegationClaims {
    /// claims 不含签名与密钥，可安全落日志/审计。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DelegationClaims")
            .field("iss", &self.iss)
            .field("sub", &self.sub)
            .field("aud", &self.aud)
            .field("purpose", &self.purpose)
            .field("tenant_id", &self.tenant_id)
            .field("lmms_tid", &self.lmms_tid)
            .field("project_id", &self.project_id)
            .field("artifact_id", &self.artifact_id)
            .field("operation_id", &self.operation_id)
            .field("caller_request_id", &self.caller_request_id)
            .field("actions", &self.actions)
            .field("iat", &self.iat)
            .field("exp", &self.exp)
            .field("jti", &self.jti)
            .field("delegation_id", &self.delegation_id)
            .field("actor_type", &self.actor_type)
            .field("biz", &self.biz)
            .finish()
    }
}

impl DelegationClaims {
    /// 签发方标识（`iss`，须在 AS 受信 issuer 清单内）。
    pub fn issuer(&self) -> &str {
        &self.iss
    }

    pub fn subject(&self) -> &str {
        &self.sub
    }

    pub fn tenant_id(&self) -> Uuid {
        self.tenant_id
    }

    pub fn project_id(&self) -> Uuid {
        self.project_id
    }

    /// 被委托的唯一动作。
    pub fn action(&self) -> Action {
        // 构造时只放入 `Action::as_str()` 的输出，必然可解析。
        Action::parse(self.actions[0]).expect("claims carry a single known action")
    }

    pub fn is_write(&self) -> bool {
        self.action().is_write()
    }

    /// 委托唯一标识（撤销查询主键；AI-PM 签发记录的 `jti`）。
    pub fn jti(&self) -> Uuid {
        self.jti
    }

    pub fn delegation_id(&self) -> Uuid {
        self.delegation_id
    }

    pub fn issued_at(&self) -> DateTime<Utc> {
        timestamp(self.iat)
    }

    pub fn expires_at(&self) -> DateTime<Utc> {
        timestamp(self.exp)
    }

    pub fn caller_request_id(&self) -> Option<Uuid> {
        self.caller_request_id
    }

    /// 写委托绑定的 v1 请求指纹（`biz.request_hash`）。
    pub fn request_hash(&self) -> Option<&str> {
        self.biz
            .as_ref()
            .and_then(|biz| biz.request_hash.as_deref())
    }

    pub fn artifact_id(&self) -> Option<Uuid> {
        self.artifact_id
    }

    pub fn operation_id(&self) -> Option<&str> {
        self.operation_id.as_deref()
    }

    pub fn task_run_id(&self) -> Option<&str> {
        self.biz.as_ref().and_then(|biz| biz.task_run_id.as_deref())
    }

    /// 即将被签名的 claims JSON（与 token payload 语义相同，无签名）。
    pub fn to_json_value(&self) -> serde_json::Value {
        serde_json::to_value(self).expect("delegation claims are always serializable")
    }
}

fn timestamp(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(seconds, 0).unwrap_or(DateTime::<Utc>::MIN_UTC)
}

/// 为一个已定稿的写请求构造委托 claims（签发侧唯一入口）。
pub(crate) fn build_write_claims(
    issuer: &str,
    ttl: Duration,
    binding: &WriteBinding,
    grant: &Grant,
) -> Result<DelegationClaims, SdkError> {
    let rejected = |reason: String| Err(SdkError::Delegation(reason));

    // ① 目标绑定（契约 §3.1.2；与服务层 enforce_write_binding 同一判定矩阵）。
    let artifact_id = match (grant.artifact_id, binding.target_artifact_id()) {
        (Some(bound), Some(target)) if bound == target => Some(bound),
        (Some(bound), Some(target)) => {
            return rejected(format!(
                "grant narrows the delegation to artifact {bound}, but the request targets \
                 artifact {target}"
            ));
        }
        // 创建（目标尚不存在）与取消（路径只有 job_id）没有可比对的目标：字面拒绝（D2）。
        (Some(_), None) => {
            return rejected(
                "grant narrows the delegation to an artifact, but this operation has no \
                 artifact target to verify the binding against"
                    .into(),
            );
        }
        (None, _) => None,
    };

    // ② operation_id：只有取消路由在契约内冻结语法（`generation_job:{job_id}`）。
    let operation_id = match binding.job_id() {
        Some(job_id) => {
            let expected = format!("generation_job:{job_id}");
            match grant.operation_id.as_deref() {
                Some(given) if given != expected => {
                    return rejected(format!(
                        "grant operation_id '{given}' does not match the cancel binding \
                         '{expected}'"
                    ));
                }
                _ => Some(expected),
            }
        }
        None => grant.operation_id.clone(),
    };

    let Some(caller_request_id) = binding.caller_request_id() else {
        return Err(SdkError::Delegation(
            "write requests require a caller_request_id".into(),
        ));
    };

    let (iat, exp) = issuance_window(ttl)?;
    Ok(DelegationClaims {
        iss: validate_issuer(issuer)?,
        sub: validate_subject(grant)?,
        aud: DELEGATION_AUDIENCE,
        purpose: DELEGATION_PURPOSE,
        tenant_id: grant.tenant_id,
        lmms_tid: grant.lmms_tid.clone(),
        project_id: grant.project_id,
        artifact_id,
        operation_id,
        caller_request_id: Some(caller_request_id),
        actions: vec![binding.action().as_str()],
        iat,
        exp,
        jti: Uuid::new_v4(),
        delegation_id: grant.delegation_id,
        actor_type: grant.actor_type.as_str(),
        biz: Some(BizClaims {
            task_run_id: grant.task_run_id.clone(),
            request_hash: Some(binding.request_hash().to_string()),
            request_hash_alg: Some(crate::canonical::REQUEST_HASH_ALGORITHM_V1),
        }),
    })
}

/// 为只读委托构造 claims（不绑定具体请求，TTL 内可复用）。
pub(crate) fn build_read_claims(
    issuer: &str,
    ttl: Duration,
    action: Action,
    grant: &Grant,
) -> Result<DelegationClaims, SdkError> {
    if action.is_write() {
        return Err(SdkError::Delegation(format!(
            "action {action} is a write action; write delegations must be issued per request"
        )));
    }
    let (iat, exp) = issuance_window(ttl)?;
    let biz = grant.task_run_id.as_ref().map(|task_run_id| BizClaims {
        task_run_id: Some(task_run_id.clone()),
        request_hash: None,
        request_hash_alg: None,
    });
    Ok(DelegationClaims {
        iss: validate_issuer(issuer)?,
        sub: validate_subject(grant)?,
        aud: DELEGATION_AUDIENCE,
        purpose: DELEGATION_PURPOSE,
        tenant_id: grant.tenant_id,
        lmms_tid: grant.lmms_tid.clone(),
        project_id: grant.project_id,
        // AS 只在写路径强制目标绑定；读委托不携带 artifact_id / operation_id，
        // 以免给出“已收窄”的错误印象。
        artifact_id: None,
        operation_id: None,
        caller_request_id: None,
        actions: vec![action.as_str()],
        iat,
        exp,
        jti: Uuid::new_v4(),
        delegation_id: grant.delegation_id,
        actor_type: grant.actor_type.as_str(),
        biz,
    })
}

fn issuance_window(ttl: Duration) -> Result<(i64, i64), SdkError> {
    let ttl_secs = ttl.as_secs();
    if ttl_secs == 0 {
        return Err(SdkError::Delegation("token ttl must be positive".into()));
    }
    if ttl > MAX_TOKEN_TTL {
        return Err(SdkError::Delegation(format!(
            "token ttl {ttl_secs}s exceeds the {}s maximum",
            MAX_TOKEN_TTL.as_secs()
        )));
    }
    let iat = Utc::now().timestamp();
    Ok((iat, iat.saturating_add(ttl_secs as i64)))
}

fn validate_issuer(issuer: &str) -> Result<String, SdkError> {
    if issuer.trim().is_empty() {
        return Err(SdkError::Delegation("issuer must not be empty".into()));
    }
    Ok(issuer.to_string())
}

fn validate_subject(grant: &Grant) -> Result<String, SdkError> {
    if grant.subject.trim().is_empty() {
        return Err(SdkError::Delegation(
            "grant subject (the delegated user) must not be empty".into(),
        ));
    }
    Ok(grant.subject.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{ArtifactClient, ArtifactClientConfig, WriteRoute};
    use idevance_artifact_contract::CreateArtifactRequest;
    use serde_json::json;

    const TENANT: Uuid = Uuid::from_u128(1);
    const PROJECT: Uuid = Uuid::from_u128(2);
    const ISSUER: &str = "ai-pm";

    fn grant() -> Grant {
        Grant::new(TENANT, PROJECT, "user-1", Uuid::from_u128(3))
    }

    fn client() -> ArtifactClient {
        ArtifactClient::new(ArtifactClientConfig::new("http://127.0.0.1:8110")).unwrap()
    }

    fn create_request() -> CreateArtifactRequest {
        CreateArtifactRequest {
            project_id: PROJECT,
            name: "claims".into(),
            artifact_type: "diagram".into(),
            artifact_key: None,
            description: None,
            category: None,
        }
    }

    fn set_current_request() -> idevance_artifact_contract::SetCurrentVersionRequest {
        idevance_artifact_contract::SetCurrentVersionRequest {
            version_id: Uuid::from_u128(0x5E),
            expected_current_version_id: None,
        }
    }

    #[test]
    fn actions_mirror_the_contract_exactly() {
        assert_eq!(Action::ALL.len(), 15);
        for action in Action::ALL {
            assert_eq!(Action::parse(action.as_str()), Some(*action));
            assert_eq!(action.to_string(), action.as_str());
        }
        assert_eq!(Action::parse("*"), None);
        assert_eq!(Action::parse("artifact:*"), None);
        assert_eq!(Action::parse("reference:read"), None);
        // 写 / 读分类与契约 §5.3 冻结矩阵一致：11 写 / 4 读。
        let writes = Action::ALL.iter().filter(|a| a.is_write()).count();
        assert_eq!(writes, 11);
        assert!(!Action::ArtifactRead.is_write());
        assert!(!Action::VersionRead.is_write());
        assert!(!Action::GenerationRead.is_write());
        assert!(!Action::OutputDownload.is_write());
    }

    #[test]
    fn write_claims_carry_single_action_and_fingerprint_pair() {
        let client = client();
        let caller = Uuid::from_u128(0xC0DE);
        let request = client
            .prepare_create_artifact(&create_request(), Some(caller))
            .unwrap();
        let claims = build_write_claims(
            ISSUER,
            RECOMMENDED_TOKEN_TTL,
            request.binding().unwrap(),
            &grant(),
        )
        .unwrap();
        let json = claims.to_json_value();
        assert_eq!(json["iss"], "ai-pm");
        assert_eq!(json["aud"], "artifact-service");
        assert_eq!(json["purpose"], "delegation");
        assert_eq!(json["tenant_id"], TENANT.to_string());
        assert_eq!(json["project_id"], PROJECT.to_string());
        assert_eq!(json["actions"], json!(["artifact:create"]));
        assert_eq!(json["caller_request_id"], caller.to_string());
        assert_eq!(json["jti"], claims.jti().to_string());
        assert!(
            json.get("lmms_tid").is_none(),
            "optional claims are omitted"
        );
        assert!(json.get("artifact_id").is_none());
        assert!(json.get("biz.task_run_id").is_none());
        let biz = &json["biz"];
        assert_eq!(biz["request_hash_alg"], "v1");
        assert_eq!(
            biz["request_hash"],
            request.binding().unwrap().request_hash()
        );
        assert_eq!(claims.exp - claims.iat, 120);
    }

    #[test]
    fn optional_grant_fields_are_projected_into_claims() {
        let client = client();
        let artifact = Uuid::from_u128(0xA17);
        let request = client
            .prepare_set_current_version(artifact, &set_current_request(), None)
            .unwrap();
        let grant = grant()
            .actor_type(ActorType::Agent)
            .lmms_tid("42")
            .narrowed_to(artifact)
            .operation_id("version-set:anything")
            .task_run_id("run-7");
        let claims = build_write_claims(
            ISSUER,
            RECOMMENDED_TOKEN_TTL,
            request.binding().unwrap(),
            &grant,
        )
        .unwrap();
        let json = claims.to_json_value();
        assert_eq!(json["actor_type"], "agent");
        assert_eq!(json["lmms_tid"], "42");
        assert_eq!(json["artifact_id"], artifact.to_string());
        assert_eq!(json["operation_id"], "version-set:anything");
        assert_eq!(json["biz"]["task_run_id"], "run-7");
        assert_eq!(json["actions"], json!(["version:set_current"]));
        assert_eq!(claims.action(), Action::VersionSetCurrent);
        assert!(claims.is_write());
    }

    #[test]
    fn narrowing_mismatch_fails_before_signing() {
        let client = client();
        let artifact = Uuid::from_u128(0xA17);
        let other = Uuid::from_u128(0xA18);
        let request = client
            .prepare_set_current_version(artifact, &set_current_request(), None)
            .unwrap();
        let err = build_write_claims(
            ISSUER,
            RECOMMENDED_TOKEN_TTL,
            request.binding().unwrap(),
            &grant().narrowed_to(other),
        )
        .unwrap_err();
        assert!(matches!(err, SdkError::Delegation(ref m) if m.contains("targets artifact")));

        // 创建路由没有 artifact 目标：携带收窄即拒绝（裁决 D2）。
        let create = client
            .prepare_create_artifact(&create_request(), None)
            .unwrap();
        let err = build_write_claims(
            ISSUER,
            RECOMMENDED_TOKEN_TTL,
            create.binding().unwrap(),
            &grant().narrowed_to(artifact),
        )
        .unwrap_err();
        assert!(matches!(err, SdkError::Delegation(ref m) if m.contains("no artifact target")));
    }

    #[test]
    fn cancel_binds_the_contract_operation_id() {
        let client = client();
        let job = Uuid::from_u128(0xB0B);
        let request = client.prepare_cancel_generation_job(job, None).unwrap();
        assert_eq!(
            request.binding().unwrap().route(),
            WriteRoute::GenerationCancel
        );
        let auto = build_write_claims(
            ISSUER,
            RECOMMENDED_TOKEN_TTL,
            request.binding().unwrap(),
            &grant(),
        )
        .unwrap();
        assert_eq!(
            auto.operation_id(),
            Some(format!("generation_job:{job}").as_str())
        );

        let mismatch = build_write_claims(
            ISSUER,
            RECOMMENDED_TOKEN_TTL,
            request.binding().unwrap(),
            &grant().operation_id(format!("generation_job:{}", Uuid::from_u128(0xBAD))),
        )
        .unwrap_err();
        assert!(matches!(mismatch, SdkError::Delegation(ref m) if m.contains("operation_id")));
        // 取消路由同样没有 artifact 目标。
        let narrowed = build_write_claims(
            ISSUER,
            RECOMMENDED_TOKEN_TTL,
            request.binding().unwrap(),
            &grant().narrowed_to(Uuid::from_u128(0xA17)),
        )
        .unwrap_err();
        assert!(matches!(narrowed, SdkError::Delegation(_)));
    }

    #[test]
    fn read_claims_are_unbound_and_reject_write_actions() {
        let claims = build_read_claims(
            ISSUER,
            RECOMMENDED_TOKEN_TTL,
            Action::GenerationRead,
            &grant(),
        )
        .unwrap();
        let json = claims.to_json_value();
        assert_eq!(json["actions"], json!(["generation:read"]));
        assert!(json.get("caller_request_id").is_none());
        assert!(json.get("biz").is_none());
        assert!(json.get("artifact_id").is_none());
        assert!(!claims.is_write());

        let err = build_read_claims(
            ISSUER,
            RECOMMENDED_TOKEN_TTL,
            Action::ArtifactCreate,
            &grant(),
        )
        .unwrap_err();
        assert!(matches!(err, SdkError::Delegation(ref m) if m.contains("write action")));
    }

    #[test]
    fn invalid_issuance_inputs_are_rejected() {
        let read = |issuer: &str, ttl: Duration, grant: &Grant| {
            build_read_claims(issuer, ttl, Action::ArtifactRead, grant)
        };
        assert!(
            read(ISSUER, MAX_TOKEN_TTL, &grant()).is_ok(),
            "300s is the inclusive maximum"
        );
        assert!(read(ISSUER, MAX_TOKEN_TTL + Duration::from_secs(1), &grant()).is_err());
        assert!(read(ISSUER, Duration::ZERO, &grant()).is_err());
        assert!(read("  ", RECOMMENDED_TOKEN_TTL, &grant()).is_err());
        assert!(
            read(
                ISSUER,
                RECOMMENDED_TOKEN_TTL,
                &Grant::new(TENANT, PROJECT, "  ", Uuid::from_u128(3))
            )
            .is_err()
        );
    }
}
