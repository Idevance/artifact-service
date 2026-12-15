# AGENTS.md — Artifact Service repository rules

## Repository authority
- This repository owns Artifact Service implementation, migrations, tests, deployment and its OpenAPI contract.
- The canonical machine-readable API description is openapi/openapi.yaml. Do not hand-maintain competing route schemas.
- Artifact metadata and Version lifecycle belong here; object bytes belong to the platform File Service/object-storage plane; business Task/Run acceptance belongs to AI-PM.
- Do not claim blocked operations are available. Keep P0 authorization and File Service protocol gates explicit.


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
