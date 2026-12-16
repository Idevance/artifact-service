# AGENTS.md — Artifact Service repository rules

## Repository authority
- This repository owns Artifact Service implementation, migrations, tests, deployment and its OpenAPI contract.
- The canonical machine-readable API description is openapi/openapi.yaml. Do not hand-maintain competing route schemas.
- Artifact metadata and Version lifecycle belong here; object bytes belong to the platform File Service/object-storage plane; business Task/Run acceptance belongs to AI-PM.
- Do not claim blocked operations are available. Keep P0 authorization and File Service protocol gates explicit.


## Central Idevance documentation authority (mandatory)

- `Idevance/dev-ai-om` is the single authoritative home for Idevance project-level product/system architecture, Owner decisions, requirements, plans, cross-repository protocols, security/governance policies, audits and reviews.
- Read and follow the [Documentation Authority and Migration Policy](https://github.com/Idevance/dev-ai-om/blob/main/docs/governance/DOCUMENTATION-AUTHORITY-AND-MIGRATION-POLICY.md) and the [Cross-Repository Documentation Migration Register](https://github.com/Idevance/dev-ai-om/blob/main/docs/governance/CROSS-REPOSITORY-DOCUMENTATION-MIGRATION-REGISTER.md).
- This repository remains authoritative for its source code, migrations/schema-as-coded, tests, CI/runtime evidence, provider-owned machine-readable schemas and local build/test/operation instructions.
- Local project-level architecture, ADRs, policies and protocols are migration sources, not competing authorities. Follow current central documents; when a material conflict or unresolved central gap affects work, stop the affected change and raise it for central resolution.
- Preserve local implementation detail and historical evidence; do not silently rewrite or delete source history. A central Draft/Proposed document does not authorize implementation.


## Cross-repository protocol registry (mandatory)

- Central Idevance protocol registry: https://github.com/Idevance/dev-ai-om/tree/main/protocol
- Before designing, implementing, changing, testing or reviewing communication across repositories, services, processes, agents, Runner, MCP or independently deployed programs, consult the central Protocol Catalog and exact Protocol ID specification.
- This includes HTTP/REST, RPC, events/message buses, webhooks, MCP/tool calls, streaming, CLI/process invocation, file/artifact handoff and agent task handoff.
- Record the Protocol ID and version in the Task/PR/change description. Identify whether this repository is provider, consumer or both.
- If no matching protocol exists, create a Draft from the central protocol template and register it in the catalog before implementing the integration. Mark unknowns TBD; never guess fields, auth semantics, retries, idempotency or lifecycle behavior.
- Every externally observable contract change updates the central detailed protocol record and provider-owned machine-readable schema in the same coordinated change. Notify affected consumers and document compatibility, rollout and rollback.
- Provider owns the semantics of its API/event/resource/command. A protocol record being present does not mean it is Approved or Active.
- Keep local schemas, generated clients and conformance tests in the owning implementation repository, linked to the central Protocol ID. Do not create an unlinked competing contract copy.
- Do not implement against Draft/Proposed protocols unless a Task explicitly authorizes a bounded prototype and labels it non-production.
