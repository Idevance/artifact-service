# idevance-artifact-client

Typed Rust SDK for Idevance Artifact Service, including request-bound delegation
signing and selectable TLS backends.

The default feature enables rustls. Consumers that need another TLS backend should
disable default features and enable the corresponding SDK feature, for example
`default-features = false, features = ["tls-native"]`.

DTOs are re-exported through `idevance_artifact_client::contract`.

- License: Apache-2.0
- Source: https://github.com/Idevance/artifact-service
- Documentation: https://docs.rs/idevance-artifact-client
