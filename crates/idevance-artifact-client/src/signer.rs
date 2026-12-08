//! 委托签发：签发钩子 [`DelegationSigner`]、RS256 实现 [`Rs256Signer`]，以及
//! 供 `GET /.well-known/jwks.json` 发布的公钥导出。
//!
//! AI-PM 是唯一委托签发方（契约 Q6）。签发决策（业务意图授权、§3.0 验证链）
//! 与签发记录（`pm_delegation`，“签发即写，写入失败即不签发”）都在 AI-PM：
//! 把它们放进 [`DelegationSigner::sign`] 的实现里，[`Rs256Signer`] 只负责纯签名。

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::pkcs8::DecodePrivateKey;
use rsa::traits::PublicKeyParts;
use serde::{Deserialize, Serialize};

use crate::client::WriteBinding;
use crate::delegation::{
    Action, DelegationClaims, Grant, MAX_TOKEN_TTL, RECOMMENDED_TOKEN_TTL, build_read_claims,
    build_write_claims,
};
use crate::error::SdkError;

/// 委托签发钩子：把 SDK 为一次具体请求构造好的 claims 变成 bearer token。
///
/// 推荐用法是把 [`Rs256Signer`] 包一层，在 `sign` 里**先**持久化签发记录、
/// **再**调用内层签名——持久化失败就返回错误，token 不会被签出（契约 §5.1
/// fail-closed）。`claims` 的字段只能由 SDK 构造，这里拿不到“任意 claims”的
/// 签发入口（契约 §3.3 #1：不得提供 `issue_delegation(claims)` 形态）。
#[async_trait]
pub trait DelegationSigner: Send + Sync {
    /// 签发方标识（`iss`；须在 AS 受信 issuer 清单内，缺省恰为 `ai-pm`）。
    fn issuer(&self) -> &str;

    /// token TTL（契约 Q1：建议 120s，硬上限 300s）。
    fn token_ttl(&self) -> Duration;

    /// 为已定稿的写请求构造委托 claims（单动作 + v1 指纹 + 目标绑定）。
    fn write_claims(
        &self,
        binding: &WriteBinding,
        grant: &Grant,
    ) -> Result<DelegationClaims, SdkError> {
        build_write_claims(self.issuer(), self.token_ttl(), binding, grant)
    }

    /// 为只读委托构造 claims（不绑定具体请求，TTL 内可复用）。
    fn read_claims(&self, action: Action, grant: &Grant) -> Result<DelegationClaims, SdkError> {
        build_read_claims(self.issuer(), self.token_ttl(), action, grant)
    }

    /// 对 claims 签名并返回 bearer token（`Authorization: Bearer <token>`）。
    async fn sign(&self, claims: &DelegationClaims) -> Result<String, SdkError>;
}

/// 共享的签发钩子（`Send + Sync`，可放进服务状态）。`Arc<Rs256Signer>` 与
/// 包装了持久化逻辑的自定义实现都能直接传入。
pub type SharedDelegationSigner = Arc<dyn DelegationSigner + Send + Sync>;

/// RS256 签发器（契约 §3.1.1 / §4.1）：持有专用签名私钥，按 `kid` 签发短时
/// 操作绑定委托 token。
///
/// 私钥只在构造时解析一次；[`fmt::Debug`] 不输出任何密钥材料。私钥应来自
/// 独立的安全注入（契约建议 `AI_PM_DELEGATION_SIGNING_KEY`），与数据加密密钥
/// 分离，不入库、不入 git。
pub struct Rs256Signer {
    issuer: String,
    kid: String,
    ttl: Duration,
    encoding: EncodingKey,
    public: rsa::RsaPublicKey,
}

impl fmt::Debug for Rs256Signer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rs256Signer")
            .field("issuer", &self.issuer)
            .field("kid", &self.kid)
            .field("ttl", &self.ttl)
            .field("private_key", &"<redacted>")
            .finish()
    }
}

impl Rs256Signer {
    /// 用 PKCS#1（`BEGIN RSA PRIVATE KEY`）或 PKCS#8（`BEGIN PRIVATE KEY`）PEM
    /// 构造。密钥短于 2048 位直接拒绝。TTL 缺省为建议值 120s。
    pub fn new(
        issuer: impl Into<String>,
        kid: impl Into<String>,
        private_key_pem: &str,
    ) -> Result<Self, SdkError> {
        let issuer = issuer.into();
        let kid = kid.into();
        if issuer.trim().is_empty() {
            return Err(SdkError::Delegation("issuer must not be empty".into()));
        }
        if kid.trim().is_empty() {
            return Err(SdkError::Delegation("kid must not be empty".into()));
        }
        // AS 的验证器 kid-strict：header 必须带 kid，且 kid 必须出现在 JWKS 中。
        let private = rsa::RsaPrivateKey::from_pkcs8_pem(private_key_pem)
            .or_else(|_| rsa::RsaPrivateKey::from_pkcs1_pem(private_key_pem))
            .map_err(|_| {
                SdkError::Delegation(
                    "signing key is not a parseable RSA private key (PKCS#1 or PKCS#8 PEM)".into(),
                )
            })?;
        if private.size() < MIN_KEY_BYTES {
            return Err(SdkError::Delegation(format!(
                "signing key is {} bits; at least {} bits are required",
                private.size() * 8,
                MIN_KEY_BYTES * 8
            )));
        }
        let encoding = EncodingKey::from_rsa_pem(private_key_pem.as_bytes()).map_err(|_| {
            SdkError::Delegation("signing key could not be loaded for RS256".into())
        })?;
        Ok(Self {
            issuer,
            kid,
            ttl: RECOMMENDED_TOKEN_TTL,
            encoding,
            public: rsa::RsaPublicKey::from(&private),
        })
    }

    /// 覆盖 TTL（≤ 300s）。读委托在 TTL 内复用，写委托逐请求签发。
    pub fn with_ttl(mut self, ttl: Duration) -> Result<Self, SdkError> {
        if ttl.is_zero() || ttl > MAX_TOKEN_TTL {
            return Err(SdkError::Delegation(format!(
                "token ttl must be within (0, {}s]",
                MAX_TOKEN_TTL.as_secs()
            )));
        }
        self.ttl = ttl;
        Ok(self)
    }

    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    pub fn kid(&self) -> &str {
        &self.kid
    }

    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// 本签发器的公钥 JWK（发布到 `GET /.well-known/jwks.json`）。
    pub fn public_jwk(&self) -> Jwk {
        Jwk {
            kty: "RSA".into(),
            key_use: "sig".into(),
            alg: "RS256".into(),
            kid: self.kid.clone(),
            n: b64(&self.public.n().to_bytes_be()),
            e: b64(&self.public.e().to_bytes_be()),
        }
    }

    /// 多个签发器（密钥轮换的双 kid 并存窗口）合成一个 JWKS。
    pub fn jwks<'a>(signers: impl IntoIterator<Item = &'a Rs256Signer>) -> JwkSet {
        JwkSet {
            keys: signers.into_iter().map(Self::public_jwk).collect(),
        }
    }

    /// 纯签名（同步，不持久化任何记录）：claims → compact JWT（`alg=RS256`，
    /// header 带 `kid`）。实现自定义签发钩子时，在内层调用它。
    pub fn sign_claims(&self, claims: &DelegationClaims) -> Result<String, SdkError> {
        let header = Header {
            alg: Algorithm::RS256,
            kid: Some(self.kid.clone()),
            ..Header::default()
        };
        encode(&header, claims, &self.encoding)
            .map_err(|_| SdkError::Delegation("RS256 signing failed".into()))
    }
}

#[async_trait]
impl DelegationSigner for Rs256Signer {
    fn issuer(&self) -> &str {
        &self.issuer
    }

    fn token_ttl(&self) -> Duration {
        self.ttl
    }

    async fn sign(&self, claims: &DelegationClaims) -> Result<String, SdkError> {
        self.sign_claims(claims)
    }
}

/// 2048 位 = 256 字节。
const MIN_KEY_BYTES: usize = 256;

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// RSA 公钥的 JWK 表示（RFC 7517）；字段与 AS 验证器 `DecodingKey::from_jwk`
/// 的解析形态一致（`kty` / `n` / `e` / `kid`，`use` 与 `alg` 为信息性字段）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Jwk {
    pub kty: String,
    #[serde(rename = "use")]
    pub key_use: String,
    pub alg: String,
    pub kid: String,
    /// 模数，base64url 无填充。
    pub n: String,
    /// 指数，base64url 无填充。
    pub e: String,
}

/// `GET /.well-known/jwks.json` 的响应体。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JwkSet {
    pub keys: Vec<Jwk>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{ArtifactClient, ArtifactClientConfig};
    use crate::delegation::{DELEGATION_AUDIENCE, DELEGATION_PURPOSE};
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use idevance_artifact_contract::CreateArtifactRequest;
    use rand::rngs::OsRng;
    use rsa::pkcs1::EncodeRsaPrivateKey;
    use rsa::pkcs8::EncodePrivateKey;
    use std::sync::LazyLock;
    use uuid::Uuid;

    static KEY: LazyLock<rsa::RsaPrivateKey> =
        LazyLock::new(|| rsa::RsaPrivateKey::new(&mut OsRng, 2048).expect("test keygen"));
    static KEY_PKCS8: LazyLock<String> = LazyLock::new(|| {
        KEY.to_pkcs8_pem(rsa::pkcs8::LineEnding::LF)
            .expect("pkcs8 pem")
            .to_string()
    });

    fn pkcs1_pem() -> String {
        KEY.to_pkcs1_pem(rsa::pkcs1::LineEnding::LF)
            .expect("pkcs1 pem")
            .to_string()
    }

    fn signer() -> Rs256Signer {
        Rs256Signer::new("ai-pm", "kid-2026-11", &KEY_PKCS8).unwrap()
    }

    fn grant() -> Grant {
        Grant::new(
            Uuid::from_u128(1),
            Uuid::from_u128(2),
            "user-1",
            Uuid::from_u128(3),
        )
    }

    fn create_request() -> CreateArtifactRequest {
        CreateArtifactRequest {
            project_id: Uuid::from_u128(2),
            name: "signed".into(),
            artifact_type: "diagram".into(),
            artifact_key: None,
            description: None,
            category: None,
        }
    }

    /// 不依赖验证方库的 token 解析：拆段、base64url 解码、验签。
    fn decode_token(token: &str) -> (serde_json::Value, serde_json::Value, Vec<u8>) {
        let mut parts = token.split('.');
        let header = URL_SAFE_NO_PAD.decode(parts.next().unwrap()).unwrap();
        let payload = URL_SAFE_NO_PAD.decode(parts.next().unwrap()).unwrap();
        let signature = URL_SAFE_NO_PAD.decode(parts.next().unwrap()).unwrap();
        assert!(parts.next().is_none(), "exactly three segments");
        let header = serde_json::from_slice(&header).unwrap();
        let payload = serde_json::from_slice(&payload).unwrap();
        (header, payload, signature)
    }

    #[tokio::test]
    async fn token_is_rs256_with_kid_and_contract_claims() {
        let client =
            ArtifactClient::new(ArtifactClientConfig::new("http://127.0.0.1:8110")).unwrap();
        let signer = signer();
        let request = client
            .prepare_create_artifact(&create_request(), None)
            .unwrap();
        let claims = signer
            .write_claims(request.binding().unwrap(), &grant())
            .unwrap();
        let token = DelegationSigner::sign(&signer, &claims).await.unwrap();

        let (header, payload, signature) = decode_token(&token);
        assert_eq!(
            header,
            serde_json::json!({"typ": "JWT", "alg": "RS256", "kid": "kid-2026-11"})
        );
        assert_eq!(
            payload,
            claims.to_json_value(),
            "payload is exactly the claims"
        );
        assert_eq!(payload["aud"], DELEGATION_AUDIENCE);
        assert_eq!(payload["purpose"], DELEGATION_PURPOSE);
        assert!(
            payload["jti"].as_str().unwrap().parse::<Uuid>().is_ok(),
            "jti is a UUID"
        );

        // 验签走与 AS 验证器相同的库（jsonwebtoken）：公钥验签通过，payload 即
        // claims；签名长度等于模数长度；任何一段被改动都验签失败。
        use jsonwebtoken::{DecodingKey, Validation, decode};
        use rsa::pkcs1::EncodeRsaPublicKey;
        let public_pem = KEY
            .to_public_key()
            .to_pkcs1_pem(rsa::pkcs1::LineEnding::LF)
            .expect("public pem")
            .to_string();
        let decoding = DecodingKey::from_rsa_pem(public_pem.as_bytes()).unwrap();
        let mut validation = Validation::new(Algorithm::RS256);
        validation.required_spec_claims.clear();
        validation.validate_exp = false;
        validation.validate_aud = false;
        let verified = decode::<serde_json::Value>(&token, &decoding, &validation).unwrap();
        assert_eq!(verified.claims, claims.to_json_value());
        assert_eq!(signature.len(), KEY.size(), "signature is one RSA block");

        let mut parts = token.split('.');
        let (header, _, trailer) = (
            parts.next().unwrap(),
            parts.next().unwrap(),
            parts.next().unwrap(),
        );
        let forged = format!(
            "{header}.{}.{trailer}",
            URL_SAFE_NO_PAD.encode(br#"{"sub":"attacker"}"#)
        );
        assert!(decode::<serde_json::Value>(&forged, &decoding, &validation).is_err());

        // 同步入口与异步钩子产出同一枚 token（确定性签名）。
        assert_eq!(signer.sign_claims(&claims).unwrap(), token);
    }

    #[test]
    fn accepts_pkcs1_and_pkcs8_and_rejects_weak_or_invalid_keys() {
        assert_eq!(signer().kid(), "kid-2026-11");
        let pkcs1 = Rs256Signer::new("ai-pm", "kid-2026-11", &pkcs1_pem()).unwrap();
        assert_eq!(
            pkcs1.public_jwk(),
            signer().public_jwk(),
            "same key, same JWK"
        );

        let weak = rsa::RsaPrivateKey::new(&mut OsRng, 1024).unwrap();
        let weak_pem = weak.to_pkcs8_pem(rsa::pkcs8::LineEnding::LF).unwrap();
        let err = Rs256Signer::new("ai-pm", "k", weak_pem.as_str())
            .err()
            .unwrap();
        assert!(matches!(err, SdkError::Delegation(ref m) if m.contains("1024 bits")));

        assert!(Rs256Signer::new("ai-pm", "k", "not a pem").is_err());
        assert!(Rs256Signer::new("", "k", &KEY_PKCS8).is_err());
        assert!(Rs256Signer::new("ai-pm", "  ", &KEY_PKCS8).is_err());
        assert!(signer().with_ttl(Duration::ZERO).is_err());
        assert!(
            signer()
                .with_ttl(MAX_TOKEN_TTL + Duration::from_secs(1))
                .is_err()
        );
        assert_eq!(
            signer().with_ttl(MAX_TOKEN_TTL).unwrap().ttl(),
            MAX_TOKEN_TTL
        );
        assert_eq!(signer().ttl(), RECOMMENDED_TOKEN_TTL);
    }

    #[test]
    fn jwks_exposes_only_public_material() {
        let a = signer();
        let b = Rs256Signer::new("ai-pm", "kid-next", &pkcs1_pem()).unwrap();
        let set = Rs256Signer::jwks([&a, &b]);
        assert_eq!(set.keys.len(), 2);
        let jwk = &set.keys[0];
        assert_eq!(jwk.kid, "kid-2026-11");
        assert_eq!(jwk.kty, "RSA");
        assert_eq!(jwk.alg, "RS256");
        assert_eq!(jwk.key_use, "sig");
        // n / e 与私钥的公钥部分逐字节一致（base64url 无填充）。
        assert_eq!(
            URL_SAFE_NO_PAD.decode(&jwk.n).unwrap(),
            KEY.n().to_bytes_be()
        );
        assert_eq!(
            URL_SAFE_NO_PAD.decode(&jwk.e).unwrap(),
            KEY.e().to_bytes_be()
        );

        let json = serde_json::to_value(&set).unwrap();
        let rendered = json.to_string();
        assert!(!rendered.contains(" PRIVATE KEY"), "no private material");
        assert_eq!(json["keys"][1]["kid"], "kid-next");
        // 往返：发布方序列化、消费方反序列化。
        let round: JwkSet = serde_json::from_value(json).unwrap();
        assert_eq!(round, set);
    }

    #[test]
    fn debug_output_never_contains_key_material() {
        let pem = KEY_PKCS8.trim();
        assert!(!format!("{:?}", signer()).contains(pem));
        assert!(format!("{:?}", signer()).contains("redacted"));
    }
}
