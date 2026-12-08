//! 统一错误信封（ART-01 §4.1 / §8.1）：
//! `{ "error": { "code", "message", "request_id", "retryable", "details" } }`
//!
//! 本 crate 只描述线上契约（DTO + 信封），不依赖服务内部类型：领域错误 →
//! 信封的映射在 HTTP 层（`artifact-api::error::domain_envelope`）。这样
//! `idevance-artifact-contract` 与消费它的 `idevance-artifact-client` SDK 可以按版本发布给
//! AI-PM，而不把 `artifact-domain` 带给调用方。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ErrorEnvelope {
    pub error: ErrorDetail,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ErrorDetail {
    pub code: String,
    pub message: String,
    pub request_id: Option<String>,
    pub retryable: bool,
    #[serde(default)]
    pub details: Value,
}

impl ErrorEnvelope {
    pub fn new(
        code: impl Into<String>,
        message: impl Into<String>,
        request_id: Option<String>,
        retryable: bool,
        details: Value,
    ) -> Self {
        Self {
            error: ErrorDetail {
                code: code.into(),
                message: message.into(),
                request_id,
                retryable,
                details: empty_object_if_null(details),
            },
        }
    }

    pub fn unauthenticated(message: impl Into<String>, request_id: Option<String>) -> Self {
        Self::new("UNAUTHENTICATED", message, request_id, false, Value::Null)
    }

    /// ART-01 §8.1 稳定错误码对应的 HTTP 状态。
    pub fn http_status(&self) -> u16 {
        match self.error.code.as_str() {
            "INVALID_REQUEST" => 400,
            "UNAUTHENTICATED" => 401,
            "SCOPE_DENIED" => 403,
            "RESOURCE_NOT_FOUND" => 404,
            "VERSION_CONFLICT"
            | "IDEMPOTENCY_KEY_REUSED"
            | "CALLER_REQUEST_ID_REUSED"
            | "ARTIFACT_KEY_CONFLICT"
            | "ARTIFACT_KEY_LEGACY_UNVERIFIABLE" => 409,
            "INVALID_IDEMPOTENCY_KEY" => 400,
            // ART-04G v3 §9.2.2：指纹版本不匹配与 key 交叉身份是 5xx 完整性错误，
            // 失败关闭，不可重试（retryable() 已排除）；显式映射为 500。
            "CALLER_REQUEST_ID_FINGERPRINT_VERSION_MISMATCH" | "IDEMPOTENCY_KEY_CROSS_IDENTITY" => {
                500
            }
            "PAYLOAD_TOO_LARGE" => 413,
            "UNSUPPORTED_MEDIA_TYPE" => 415,
            "GENERATOR_VALIDATION_FAILED" => 422,
            "RATE_LIMITED" => 429,
            "STORAGE_UNAVAILABLE" | "GENERATOR_UNAVAILABLE" | "PERSISTENCE_UNAVAILABLE" => 503,
            // WP 契约 v0.2 §4：JWKS 不可用时的失败关闭（可重试，但绝不降级为放行）。
            "DELEGATION_VERIFIER_UNAVAILABLE" => 503,
            // WP 契约 v0.2 §5.3（Q1 裁决）：写路径撤销查询不可用 → fail-closed 503，
            // 语义 = 暂不可判定而非凭证无效；禁止任何 fail-open 分支。
            "REVOCATION_UNAVAILABLE" => 503,
            "GENERATION_TIMEOUT" => 504,
            _ => 500,
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("error envelope is always serializable")
    }
}

fn empty_object_if_null(v: Value) -> Value {
    if v.is_null() {
        Value::Object(Map::new())
    } else {
        v
    }
}
