//! SDK 错误模型：服务端稳定错误码（ART-01 §8.1）、错误信封字段透出，以及
//! 传输 / 委托签发失败的分类。调用方据 [`SdkError::retryable`] 决定是否重试。

use serde_json::Value;
use std::fmt;

/// ART-01 §8.1 稳定错误码。文档化取值与 `openapi/openapi.yaml` 的
/// `Error.error.code` 枚举一一对应（`sdk_contract::sdk_error_codes_match_openapi_enum`
/// 双向校验）；服务端返回本 SDK 版本不认识的码时落到 [`ErrorCode::Unknown`]，
/// 调用方必须容忍未知值。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorCode {
    InvalidRequest,
    Unauthenticated,
    ScopeDenied,
    ResourceNotFound,
    VersionConflict,
    IdempotencyKeyReused,
    CallerRequestIdReused,
    InvalidIdempotencyKey,
    CallerRequestIdFingerprintVersionMismatch,
    IdempotencyKeyCrossIdentity,
    ArtifactKeyConflict,
    ArtifactKeyLegacyUnverifiable,
    PersistenceUnavailable,
    PayloadTooLarge,
    UnsupportedMediaType,
    GeneratorValidationFailed,
    RateLimited,
    StorageUnavailable,
    GeneratorUnavailable,
    GenerationTimeout,
    InternalError,
    DelegationVerifierUnavailable,
    RevocationUnavailable,
    /// 服务端返回了未知错误码（服务端新增错误码时保持前向兼容）。
    Unknown(String),
}

impl ErrorCode {
    /// 全部文档化取值（不含 [`ErrorCode::Unknown`]）。
    pub const DOCUMENTED: &'static [ErrorCode] = &[
        ErrorCode::InvalidRequest,
        ErrorCode::Unauthenticated,
        ErrorCode::ScopeDenied,
        ErrorCode::ResourceNotFound,
        ErrorCode::VersionConflict,
        ErrorCode::IdempotencyKeyReused,
        ErrorCode::CallerRequestIdReused,
        ErrorCode::InvalidIdempotencyKey,
        ErrorCode::CallerRequestIdFingerprintVersionMismatch,
        ErrorCode::IdempotencyKeyCrossIdentity,
        ErrorCode::ArtifactKeyConflict,
        ErrorCode::ArtifactKeyLegacyUnverifiable,
        ErrorCode::PersistenceUnavailable,
        ErrorCode::PayloadTooLarge,
        ErrorCode::UnsupportedMediaType,
        ErrorCode::GeneratorValidationFailed,
        ErrorCode::RateLimited,
        ErrorCode::StorageUnavailable,
        ErrorCode::GeneratorUnavailable,
        ErrorCode::GenerationTimeout,
        ErrorCode::InternalError,
        ErrorCode::DelegationVerifierUnavailable,
        ErrorCode::RevocationUnavailable,
    ];

    /// 与服务端错误信封 `error.code` 逐字相同的稳定字符串。
    pub fn as_str(&self) -> &str {
        match self {
            ErrorCode::InvalidRequest => "INVALID_REQUEST",
            ErrorCode::Unauthenticated => "UNAUTHENTICATED",
            ErrorCode::ScopeDenied => "SCOPE_DENIED",
            ErrorCode::ResourceNotFound => "RESOURCE_NOT_FOUND",
            ErrorCode::VersionConflict => "VERSION_CONFLICT",
            ErrorCode::IdempotencyKeyReused => "IDEMPOTENCY_KEY_REUSED",
            ErrorCode::CallerRequestIdReused => "CALLER_REQUEST_ID_REUSED",
            ErrorCode::InvalidIdempotencyKey => "INVALID_IDEMPOTENCY_KEY",
            ErrorCode::CallerRequestIdFingerprintVersionMismatch => {
                "CALLER_REQUEST_ID_FINGERPRINT_VERSION_MISMATCH"
            }
            ErrorCode::IdempotencyKeyCrossIdentity => "IDEMPOTENCY_KEY_CROSS_IDENTITY",
            ErrorCode::ArtifactKeyConflict => "ARTIFACT_KEY_CONFLICT",
            ErrorCode::ArtifactKeyLegacyUnverifiable => "ARTIFACT_KEY_LEGACY_UNVERIFIABLE",
            ErrorCode::PersistenceUnavailable => "PERSISTENCE_UNAVAILABLE",
            ErrorCode::PayloadTooLarge => "PAYLOAD_TOO_LARGE",
            ErrorCode::UnsupportedMediaType => "UNSUPPORTED_MEDIA_TYPE",
            ErrorCode::GeneratorValidationFailed => "GENERATOR_VALIDATION_FAILED",
            ErrorCode::RateLimited => "RATE_LIMITED",
            ErrorCode::StorageUnavailable => "STORAGE_UNAVAILABLE",
            ErrorCode::GeneratorUnavailable => "GENERATOR_UNAVAILABLE",
            ErrorCode::GenerationTimeout => "GENERATION_TIMEOUT",
            ErrorCode::InternalError => "INTERNAL_ERROR",
            ErrorCode::DelegationVerifierUnavailable => "DELEGATION_VERIFIER_UNAVAILABLE",
            ErrorCode::RevocationUnavailable => "REVOCATION_UNAVAILABLE",
            ErrorCode::Unknown(code) => code,
        }
    }

    /// 解析服务端错误码；未知值归入 [`ErrorCode::Unknown`]（绝不失败）。
    pub fn parse(code: &str) -> Self {
        Self::DOCUMENTED
            .iter()
            .find(|known| known.as_str() == code)
            .cloned()
            .unwrap_or_else(|| ErrorCode::Unknown(code.to_string()))
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// SDK 层错误：携带稳定 code / status，供调用方按 retryable 决策。
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SdkError {
    /// 服务返回的错误信封（4xx/5xx）：稳定码、HTTP 状态、request_id、
    /// 可重试标记与结构化 `details` 原样透出。
    #[error("artifact service error {status} {code}: {message}")]
    Api {
        status: u16,
        code: ErrorCode,
        message: String,
        request_id: Option<String>,
        retryable: bool,
        details: Value,
    },
    /// 网络传输/超时错误（可重试）。
    #[error("transport error: {0}")]
    Transport(#[from] reqwest::Error),
    /// 非成功状态且响应体不是错误信封，或成功响应体无法反序列化。
    #[error("unexpected response (status {status}): {body}")]
    Unexpected { status: u16, body: String },
    /// 委托无法签发：授权事实不满足契约、请求体无法指纹化（含浮点）、
    /// 签名密钥不可用，或调用方的签发钩子拒绝。
    #[error("delegation could not be issued: {0}")]
    Delegation(String),
    /// 调用方传入的参数无法构成合法请求（例如非法 header 值）。
    #[error("invalid input: {0}")]
    InvalidInput(String),
}

impl SdkError {
    /// 稳定错误码文本；非服务端错误时为 SDK 侧分类码
    ///（`TRANSPORT_ERROR` / `UNEXPECTED_RESPONSE` / `DELEGATION_ERROR` / `INVALID_INPUT`）。
    pub fn code(&self) -> &str {
        match self {
            SdkError::Api { code, .. } => code.as_str(),
            SdkError::Transport(_) => "TRANSPORT_ERROR",
            SdkError::Unexpected { .. } => "UNEXPECTED_RESPONSE",
            SdkError::Delegation(_) => "DELEGATION_ERROR",
            SdkError::InvalidInput(_) => "INVALID_INPUT",
        }
    }

    /// 服务端稳定错误码（仅 [`SdkError::Api`]）。
    pub fn error_code(&self) -> Option<&ErrorCode> {
        match self {
            SdkError::Api { code, .. } => Some(code),
            _ => None,
        }
    }

    /// HTTP 状态（传输层失败与签发失败为 `None`）。
    pub fn status(&self) -> Option<u16> {
        match self {
            SdkError::Api { status, .. } | SdkError::Unexpected { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// 服务端 request_id（排障时提供给服务端日志检索）。
    pub fn request_id(&self) -> Option<&str> {
        match self {
            SdkError::Api { request_id, .. } => request_id.as_deref(),
            _ => None,
        }
    }

    /// 服务端错误信封的结构化 `details`（例如生成输入被拒的 `reason` / `field`）。
    pub fn details(&self) -> Option<&Value> {
        match self {
            SdkError::Api { details, .. } => Some(details),
            _ => None,
        }
    }

    pub fn retryable(&self) -> bool {
        match self {
            SdkError::Api { retryable, .. } => *retryable,
            SdkError::Transport(_) => true,
            SdkError::Unexpected { .. } => false,
            SdkError::Delegation(_) => false,
            SdkError::InvalidInput(_) => false,
        }
    }

    /// 把一个非 2xx 响应体折叠为错误：能解析为统一错误信封则取稳定字段，
    /// 否则原样保留（截断）为 [`SdkError::Unexpected`]。
    pub(crate) fn from_error_status(status: u16, body: &[u8]) -> Self {
        let truncated = truncate_utf8(body, MAX_ERROR_BODY_BYTES);
        match serde_json::from_slice::<idevance_artifact_contract::ErrorEnvelope>(body) {
            Ok(envelope) => SdkError::Api {
                status,
                code: ErrorCode::parse(&envelope.error.code),
                message: envelope.error.message,
                request_id: envelope.error.request_id,
                retryable: envelope.error.retryable,
                details: envelope.error.details,
            },
            Err(_) => SdkError::Unexpected {
                status,
                body: truncated,
            },
        }
    }
}

/// 错误消息中保留的响应体上限：足以辨认代理错误页，又不至于把大响应灌进日志。
const MAX_ERROR_BODY_BYTES: usize = 2048;

impl From<serde_json::Error> for SdkError {
    /// 来源是请求 DTO → JSON 的序列化：DTO 不含不可序列化的类型，到这里即属
    /// 编程错误（响应侧的解析失败另行报告为带状态码的 [`SdkError::Unexpected`]）。
    fn from(err: serde_json::Error) -> Self {
        SdkError::Unexpected {
            status: 0,
            body: format!("request body could not be serialized: {err}"),
        }
    }
}

fn truncate_utf8(bytes: &[u8], max: usize) -> String {
    let cut = bytes.len().min(max);
    let mut end = cut;
    while end > 0 && std::str::from_utf8(&bytes[..end]).is_err() {
        end -= 1;
    }
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documented_codes_round_trip_through_their_wire_form() {
        for code in ErrorCode::DOCUMENTED {
            assert_eq!(&ErrorCode::parse(code.as_str()), code);
            assert_eq!(code.to_string(), code.as_str());
        }
        let mut seen = std::collections::HashSet::new();
        for code in ErrorCode::DOCUMENTED {
            assert!(seen.insert(code.as_str()), "duplicate wire code");
        }
    }

    #[test]
    fn unknown_codes_are_preserved_not_dropped() {
        let code = ErrorCode::parse("SOME_FUTURE_CODE");
        assert_eq!(code, ErrorCode::Unknown("SOME_FUTURE_CODE".into()));
        assert_eq!(code.as_str(), "SOME_FUTURE_CODE");
    }

    #[test]
    fn error_body_is_truncated_on_a_char_boundary() {
        // "✓" 占三个字节：上限 2048 落在字符中间，截断不能产生非法 UTF-8。
        let body = "✓".repeat(2000);
        let out = truncate_utf8(body.as_bytes(), MAX_ERROR_BODY_BYTES);
        assert_eq!(out.len(), MAX_ERROR_BODY_BYTES - 2);
        assert_eq!(out.chars().count(), (MAX_ERROR_BODY_BYTES - 2) / 3);
        assert_eq!(truncate_utf8(b"short", MAX_ERROR_BODY_BYTES), "short");
        assert_eq!(truncate_utf8(b"", MAX_ERROR_BODY_BYTES), "");
    }
}
