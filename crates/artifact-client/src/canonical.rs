//! request_hash v1 —— 签发侧唯一实现。
//!
//! 规范（WP 契约 v0.3 §3.1.3，与服务端权威实现
//! `artifact_application::canonical_request_fingerprint` 同源）：
//!
//! ```text
//! request_hash(v1) = lower_hex(sha256(
//!     METHOD_UPPER || "\n" || PATH || "\n" || CALLER || "\n" || CANONICAL_JSON(body)
//! ))
//! ```
//!
//! * **METHOD_UPPER**：HTTP method 的 ASCII 大写形式；
//! * **PATH**：实例化路径（含 `/v1`，UUID 小写连字符），UTF-8 字节原样，不含 query；
//! * **CALLER**：`caller_request_id` 的小写连字符 UUID；无则空串；
//! * **CANONICAL_JSON(body)**：对象键按 UTF-8 字节序排序、无空白的紧凑 JSON；
//!   字符串与数值的转义/格式与 `serde_json` 一致；body 为空取字面量 `null`。
//!
//! # 签发侧义务（由本模块强制）
//!
//! * **浮点**：v1 的浮点表示依赖 ryu，跨实现不确定——含浮点的 body 直接
//!   拒绝指纹化（[`SdkError::Delegation`]），即“签发方必须拒签含浮点的 body”；
//! * **键序无关**：规范化序列化由本模块自行按键排序，**不依赖** `serde_json`
//!   是否启用 `preserve_order`——调用方依赖图里的特性统一不会改变指纹；
//! * **同源发送**：[`crate::Request`] 发送的字节就是参与指纹的值的序列化，
//!   “签发-执行一致性”（契约 §3.1.3 #4）由构造保证。

use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::SdkError;

/// request_hash 算法版本标识（claim `biz.request_hash_alg`）。
pub const REQUEST_HASH_ALGORITHM_V1: &str = "v1";

/// 按 v1 规范计算请求指纹（64 位小写十六进制）。
///
/// `body` 为 `None` 表示无 body 端点（指纹 body 段取字面量 `null`）。
pub fn request_hash_v1(
    method: &str,
    path: &str,
    caller_request_id: Option<Uuid>,
    body: Option<&Value>,
) -> Result<String, SdkError> {
    let body = body.unwrap_or(&Value::Null);
    let canonical = canonical_json(body)?;
    let mut hasher = Sha256::new();
    hasher.update(method.to_ascii_uppercase().as_bytes());
    hasher.update(b"\n");
    hasher.update(path.as_bytes());
    hasher.update(b"\n");
    hasher.update(
        caller_request_id
            .map(|id| id.to_string())
            .unwrap_or_default()
            .as_bytes(),
    );
    hasher.update(b"\n");
    hasher.update(canonical.as_bytes());
    Ok(lower_hex(&hasher.finalize()))
}

/// v1 规范化 JSON：对象键按 UTF-8 字节序排序、无空白；含浮点即拒绝。
pub fn canonical_json(body: &Value) -> Result<String, SdkError> {
    let mut out = Vec::new();
    write_canonical(body, &mut out)?;
    // 字节只来自 serde_json 的序列化输出与 ASCII 分隔符，必然是合法 UTF-8。
    String::from_utf8(out).map_err(|err| SdkError::Unexpected {
        status: 0,
        body: format!("canonical JSON is not valid UTF-8: {err}"),
    })
}

fn write_canonical(value: &Value, out: &mut Vec<u8>) -> Result<(), SdkError> {
    match value {
        Value::Object(map) => {
            // 键排序独立于 serde_json 的 map 实现（BTreeMap 或 IndexMap 皆可）。
            let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
            keys.sort_unstable();
            out.push(b'{');
            for (index, key) in keys.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut *out, key).map_err(serialize_failure)?;
                out.push(b':');
                write_canonical(&map[*key], out)?;
            }
            out.push(b'}');
            Ok(())
        }
        Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_canonical(item, out)?;
            }
            out.push(b']');
            Ok(())
        }
        Value::Number(number) if number.is_f64() => Err(SdkError::Delegation(
            "request body contains a floating-point number; the v1 request fingerprint is \
             undefined for floats, so the request cannot be signed"
                .into(),
        )),
        // 字符串转义、整数/布尔/null 的文本形态与 serde_json 逐字节一致。
        scalar => serde_json::to_writer(out, scalar).map_err(serialize_failure),
    }
}

fn serialize_failure(err: serde_json::Error) -> SdkError {
    SdkError::Unexpected {
        status: 0,
        body: format!("request body could not be serialized: {err}"),
    }
}

fn lower_hex(digest: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 向量固定输入（与服务端 `delegation_request` 测试的 `vector_caller()` 相同）。
    fn vector_caller() -> Uuid {
        Uuid::parse_str("0b2e5f1a-9c4d-4e8a-b7f6-2a1d3c5e7f90").unwrap()
    }

    #[test]
    fn frozen_vector_minimal_body() {
        // 与服务端 delegation_request::v1_frozen_vector_minimal_body 同一基准。
        let hash = request_hash_v1(
            "post",
            "/v1/artifacts",
            Some(vector_caller()),
            Some(&json!({"artifact_type": "visualization", "name": "wp03-vector"})),
        )
        .unwrap();
        assert_eq!(
            hash,
            "64cc551d71fd091999486c83377cc492b2e38aa5946d23c93d771f49de5f4d8f"
        );
    }

    #[test]
    fn frozen_vector_null_body_and_missing_caller() {
        let hash = request_hash_v1("POST", "/v1/generation-jobs", None, None).unwrap();
        assert_eq!(
            hash,
            "645127e060bbdab9760aafb82c012f212a1da5d582f6f8a9912e8cdd539ec266"
        );
        // 显式 `null` body 与无 body 等价。
        assert_eq!(
            hash,
            request_hash_v1("POST", "/v1/generation-jobs", None, Some(&Value::Null)).unwrap()
        );
    }

    #[test]
    fn frozen_vector_unicode_is_byte_exact() {
        let hash = request_hash_v1(
            "PATCH",
            "/v1/artifacts/5c1e0000-0000-4000-8000-000000000001",
            Some(vector_caller()),
            Some(&json!({"标题": "中文✓"})),
        )
        .unwrap();
        assert_eq!(
            hash,
            "51dae3324e1caaef6466b5f782c2d8a079e871917e7237197bb893f991975019"
        );
    }

    #[test]
    fn key_order_and_method_case_do_not_change_the_hash() {
        let a = json!({"b": [true, "x"], "a": 1});
        let b = json!({"a": 1, "b": [true, "x"]});
        let ha = request_hash_v1("post", "/v1/artifacts", Some(vector_caller()), Some(&a)).unwrap();
        let hb = request_hash_v1("POST", "/v1/artifacts", Some(vector_caller()), Some(&b)).unwrap();
        assert_eq!(ha, hb);
    }

    #[test]
    fn canonical_json_sorts_by_utf8_bytes_and_matches_serde_json_scalars() {
        // 多字节键按字节序排在全部 ASCII 键之后：{"a"} < {"n"} < {"z"} < {"é"} < {"标题"}。
        let value = json!({"标题": 1, "é": -2, "z": "quote\"back\\slash\n\t\u{1}", "a": null, "n": [0, -9223372036854775808i64, 18446744073709551615u64]});
        let canonical = canonical_json(&value).unwrap();
        assert_eq!(
            canonical,
            r#"{"a":null,"n":[0,-9223372036854775808,18446744073709551615],"z":"quote\"back\\slash\n\t\u0001","é":-2,"标题":1}"#
        );
        // 键排序后的紧凑形态与 serde_json 对同一值的序列化语义一致（往返不变）。
        let reparsed: Value = serde_json::from_str(&canonical).unwrap();
        assert_eq!(reparsed, value);
    }

    #[test]
    fn floats_are_refused_at_any_depth() {
        for body in [
            json!({"n": 1.0}),
            json!({"nested": {"list": [1, 2.5]}}),
            json!([[[3.25]]]),
        ] {
            let err = request_hash_v1("POST", "/v1/x", None, Some(&body)).unwrap_err();
            assert!(matches!(err, SdkError::Delegation(ref m) if m.contains("floating-point")));
        }
        // 整数形态不受影响：1 / "1" 是不同指纹。
        let int = request_hash_v1("POST", "/v1/x", None, Some(&json!({"n": 1}))).unwrap();
        let string = request_hash_v1("POST", "/v1/x", None, Some(&json!({"n": "1"}))).unwrap();
        assert_ne!(int, string);
    }

    #[test]
    fn method_path_and_caller_each_change_the_hash() {
        let body = json!({"k": "v"});
        let base = request_hash_v1("POST", "/v1/x", Some(vector_caller()), Some(&body)).unwrap();
        assert_ne!(
            base,
            request_hash_v1("PATCH", "/v1/x", Some(vector_caller()), Some(&body)).unwrap()
        );
        assert_ne!(
            base,
            request_hash_v1("POST", "/v1/y", Some(vector_caller()), Some(&body)).unwrap()
        );
        assert_ne!(
            base,
            request_hash_v1("POST", "/v1/x", None, Some(&body)).unwrap()
        );
        assert_eq!(base.len(), 64);
        assert!(
            base.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
    }
}
