# idevance-artifact-contract

Stable Rust data-transfer types and error envelopes for Idevance Artifact Service.

This crate is the shared API contract used by `idevance-artifact-client`. It is
intended to be consumed through the SDK's `contract` module unless a caller has a
specific reason to depend on the contract crate directly.

- License: Apache-2.0
- Source: https://github.com/Idevance/artifact-service
- API definition: repository `openapi/openapi.yaml`
