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

## 当前阶段优先级：功能优先，基础保障，复杂治理后置

当前阶段的首要目标是尽快、可靠地交付用户需要的产品功能。需求理解、端到端业务闭环、可用性和功能验收优先于提前建设复杂的并发控制或高级安全体系。

### 当前阶段必须做到的基础保障

- **功能正确性优先**：先实现当前任务所需的完整业务路径；避免为了尚未出现的规模、理论风险或未来架构而阻塞功能交付。
- **基础并发与数据完整性**：使用适当的数据库事务、主键/外键/必要唯一约束、合法状态转换和基本冲突处理；避免明显的重复写入、数据覆盖和部分成功。按实际业务复杂度选择最简单有效的方案。
- **基础安全不可省略**：适用时保留身份认证、服务端资源授权、输入校验、凭据/密钥保护和必要的安全日志。多租户业务必须有基本租户隔离；未经授权的跨租户或跨 OwnerScope 读写必须由服务端拒绝，不能依赖前端隐藏或前端传入的 Scope 自证权限。
- **不以 mock 代替真实保障**：测试可以使用 mock 验证前端行为，但涉及服务端授权、租户隔离或数据安全的结论，必须有对应服务端实现或真实集成证据支撑。
- **按风险及时处理**：发现会导致数据损坏、越权访问、凭据泄露或核心功能不可用的现实问题，应在当前阶段修复，不得简单以“留到 2.0”为由放过。

### 明确后置到 2.0 的工作

在没有真实业务需求、可复现问题或明确指标前，不主动引入复杂并发架构和高级安全加固，例如分布式锁/租约/Fencing、多阶段并发仲裁、复杂 CAS 状态机、全面 RLS/复杂 ACL 层级、高强度防御纵深体系，以及为极端并发或假设性威胁增加的大量基础设施。

当真实业务规模、风险或合规要求达到需要时，再将这些事项纳入 2.0 规划，基于证据单独设计和验收。

### 决策边界

本规则是当前阶段的优先级与复杂度控制原则，不是取消基础正确性或安全责任的授权。已批准的产品/架构决策、协议契约、任务验收标准及适用法律/合规要求仍然有效；如其明确要求高于上述基础保障的措施，按其权威要求执行。遇到真实风险或规则冲突时，先明确影响并升级确认，不得擅自降低既有强制要求。
