//! Artifact Service Rust SDK（ART-01 §10.1）——供 AI-PM 调用。
//!
//! AI-PM 把“经过业务授权的用户请求”以短时、受限、可验证、操作绑定的委托凭证
//! 交给 Artifact Service 执行（WP 契约 v0.3，候选 B：AI-PM 签发、AS 以 AI-PM
//! JWKS 验签）。本 SDK 同时提供这条链路的两侧机制：
//!
//! * [`DelegatingClient`]：类型化 API 客户端，覆盖 OpenAPI 全部 19 个操作。写调用
//!   逐请求签发操作绑定 token（`biz.request_hash` 对实际发送的字节计算，v1），
//!   读调用复用一枚只读委托；
//! * [`Rs256Signer`] / [`JwkSet`]：RS256 签发与 `/.well-known/jwks.json` 公钥导出。
//!
//! SDK 只依赖本服务的稳定契约 crate `artifact-contract`（DTO 与错误信封，经
//! [`contract`] 再导出）和公共 crates，不依赖 AI-PM 或 Artifact Service 的内部
//! crate。兼容性由消费者契约测试（本仓库 `tests/tests/sdk_contract.rs` 与
//! `sdk_delegation.rs`）保证：AI-PM 升级 SDK 版本时应重跑这些测试。
//!
//! # 依赖接入
//!
//! 发布到私有 registry 后：
//!
//! ```toml
//! [dependencies]
//! cognivance-artifact-client = { version = "0.1", registry = "kellnr", default-features = false, features = ["tls-native"] }
//! ```
//!
//! 或直接用 git 依赖，锁到一个 tag（示例，tag 以实际发布为准）：
//!
//! ```toml
//! cognivance-artifact-client = { git = "https://github.com/luqizheng/smark-artifact-service", tag = "sdk-v0.1.0", default-features = false, features = ["tls-native"] }
//! ```
//!
//! DTO 与错误信封一律经 [`contract`] 使用：`use cognivance_artifact_client::contract::CreateArtifactRequest;`。
//! 调用方无需、也不应另外依赖 `artifact-contract`（它是 SDK 的传递依赖，单独依赖
//! 会带来版本错位的可能）。
//!
//! TLS 后端由调用方选择（`tls-native` = native-tls，`tls-rustls` = rustls，缺省
//! rustls），避免把调用方没有的 TLS 构建链带进依赖图。只走 http 时两个都不选。
//!
//! # 快速上手（委托签发面）
//!
//! ```no_run
//! use std::sync::Arc;
//!
//! use cognivance_artifact_client::{
//!     ArtifactClientConfig, DelegatingClient, Grant, ReadAction, Rs256Signer, WriteOptions,
//! };
//! use cognivance_artifact_client::contract::CreateArtifactRequest;
//! use uuid::Uuid;
//!
//! # async fn run(signing_key_pem: &str) -> Result<(), Box<dyn std::error::Error>> {
//! let signer = Arc::new(Rs256Signer::new("ai-pm", "2026-11", signing_key_pem)?);
//! // GET /.well-known/jwks.json 的响应体；密钥轮换时新旧 kid 并存：
//! // Rs256Signer::jwks([&signer_a, &signer_b])。
//! let _jwks = Rs256Signer::jwks([signer.as_ref()]);
//! let sdk = DelegatingClient::with_signer(
//!     ArtifactClientConfig::new("http://artifact-api:8110"),
//!     signer,
//! )?;
//!
//! // tenant / project / subject 来自 AI-PM 已验证的会话与成员关系，而不是客户端裸传。
//! let grant = Grant::new(
//!     Uuid::parse_str("0f8e0000-0000-4000-8000-000000000001")?,
//!     Uuid::parse_str("5c1e0000-0000-4000-8000-000000000001")?,
//!     "user-8f2",
//!     Uuid::new_v4(),
//! );
//!
//! // 写：SDK 定稿请求字节 → 计算 v1 指纹 → 签发绑定 token → 发送。
//! let created = sdk
//!     .create_artifact(
//!         &grant,
//!         CreateArtifactRequest {
//!             project_id: grant.project_id,
//!             name: "架构图".into(),
//!             artifact_type: "diagram".into(),
//!             artifact_key: Some("req-1/architecture".into()),
//!             description: None,
//!             category: None,
//!         },
//!         WriteOptions::new(),
//!     )
//!     .await?;
//! // created.delegation.jti() 是撤销主键；created.value.resolution 区分新建与幂等重放。
//!
//! // 读：一次签发，TTL 内复用（轮询 Job 状态不要逐次签发）。
//! let reads = sdk.authorize(&grant, ReadAction::ArtifactRead).await?;
//! let artifact = sdk.get_artifact(&reads, created.value.artifact.id).await?;
//! println!("{}", artifact.etag);
//! # Ok(())
//! # }
//! ```
//!
//! 生产接入时把 [`Rs256Signer`] 包一层实现 [`DelegationSigner`]：在
//! [`DelegationSigner::sign`] 里先写 `pm_delegation` 签发记录再签名（契约 §5.1：
//! 签发即写，写入失败即不签发）。
//!
//! # 自行签发（显式凭证面）
//!
//! 需要完全掌控签发时机时，用两段式：[`prepare_*`](ArtifactClient::prepare_create_artifact) 返回的
//! [`Request`] 携带最终字节与指纹（[`WriteBinding`]），签名后交给
//! [`ArtifactClient::execute`]。发送的就是参与指纹的值。

#![forbid(unsafe_code)]

pub mod canonical;
mod client;
mod delegating;
mod delegation;
pub mod error;
mod signer;

pub use artifact_contract as contract;

pub use client::{
    ApiResponse, ArtifactClient, ArtifactClientConfig, ArtifactResolution, CallContext,
    CreateArtifactOutcome, GenerationJobResolution, GenerationRequestOutcome, Request, RetryPolicy,
    WriteBinding, WriteRoute,
};
pub use delegating::{Delegated, DelegatingClient, DelegationToken, WriteOptions};
pub use delegation::{
    Action, ActorType, DELEGATION_AUDIENCE, DELEGATION_PURPOSE, DelegationClaims, Grant,
    MAX_TOKEN_TTL, RECOMMENDED_TOKEN_TTL, ReadAction,
};
pub use error::{ErrorCode, SdkError};
pub use signer::{DelegationSigner, Jwk, JwkSet, Rs256Signer, SharedDelegationSigner};
