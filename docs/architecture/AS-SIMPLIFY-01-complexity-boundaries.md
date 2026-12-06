# AS-SIMPLIFY-01 — Complexity Boundaries and Minimal Simplification Plan

- Status: review baseline recorded; implementation changes require evidence gates below.
- Baseline branch: `main`
- Baseline commit: `972fd726c57ce314221af6f554cd957a37169ef0`
- Working branch: `feat/as-simplify-01`
- Scope: reduce accidental complexity without changing runtime contracts or reliability/security guarantees.

## 1. Decisions

### Keep

- PostgreSQL-backed GenerationJob queue, attempts, leases/heartbeats, recovery and cancellation.
- Transactional create-or-resolve paths for Artifact and GenerationJob.
- The distinct identity/integrity values: Artifact creation fingerprint, GenerationJob caller-operation fingerprint, raw HTTP request hash for Idempotency-Key replay, and persisted input snapshot SHA-256. They have different semantics and must not be collapsed.
- SeeCode adapter and the current SVG security validation pipeline.
- API/Worker separation, public Rust SDK/contract, and the existing application/domain/infrastructure boundaries. Do not add crates or split existing layers further.

### Do not build

- A generic generator plugin marketplace/registry runtime.
- A general-purpose job execution platform or resource scheduler.
- Redis/message-broker replacement for the PostgreSQL queue.
- Online diagram editor/rendering platform or a Mermaid generator.
- Generalized Reference ownership schema solely for hypothetical consumers.

## 2. Evidence-based review items

### AS-01 — IdempotencyStore and Port reachability

Inspect all production call sites and dependency wiring for:
- `crates/artifact-application/src/port/idempotency.rs`
- `KeyedArtifactCreationPort`
- `UnkeyedArtifactCreationPort`
- `KeyedGenerationJobCreatePort`

The keyed and unkeyed Artifact creation ports explicitly require a single transaction to cover idempotency resolution, resource creation and completion snapshot. Do not replace these atomic boundaries with independently committed generic stores.

**Finding and implementation (AS-01):** repository-wide Rust source inspection found that the generic `IdempotencyStore` had no call sites in `ArtifactService` or other production paths. Its only production references were the unused service field, API dependency injection, and `PgIdempotencyStore` implementation. The live creation paths use the dedicated transactional ports directly:
- keyed Artifact creation: `KeyedArtifactCreationPort`;
- unkeyed Artifact creation with an Idempotency-Key: `UnkeyedArtifactCreationPort`;
- GenerationJob creation: `KeyedGenerationJobCreatePort`.

The unused generic port, PostgreSQL adapter, and DI field were removed on this branch. The `artifact.idempotency_record` table and the dedicated ports' SQL-level idempotency handling remain intact. CI must confirm compilation and integration behavior before this cleanup is accepted.

`GeneratorService::get()` also has no in-repository production caller in the inspected routes; it is left unchanged for now because it is a public application-crate method and removing it is a separate public-surface decision.

### AS-02 — Mermaid historical registration

The initial migration registers Mermaid and SeeCode generators as unavailable. The current worker production assembly uses the SeeCode adapter; migration 0006 makes SeeCode available. This is historical database state, not evidence that a Mermaid adapter exists.

- Do not edit already-published migration 0001.
- Do not delete the Mermaid registry row without checking foreign-key references from artifacts/versions/jobs and deployed data.
- If a follow-up migration is justified, prefer an explicit retired/disabled state only if the current schema supports it; otherwise leave the historical row untouched and document it.
- Do not remove unrelated Mermaid import/conversion scripts bundled with SeeCode.

**Static schema finding (AS-02):** `artifact.artifact_version.generator_id` and `artifact.generation_job.generator_id` both reference `artifact.generator_registry(generator_id)` by foreign key. Migration 0001 seeds both `mermaid` and `seecode` as unavailable; migration 0006 only promotes SeeCode to available. Therefore, deleting the Mermaid registry row is not a safe cleanup based on source inspection alone: existing Version/Job rows can reference it, and the FK will reject deletion unless references are migrated or retained. No source evidence establishes that deployed databases have zero Mermaid references.

**Decision:** keep the historical Mermaid registry row and do not add a migration in AS-SIMPLIFY-01. This is the smallest safe choice; the unused generator is already unavailable and does not require runtime implementation.

**Decision gate for any future retirement:** inspect representative deployed data for references from both tables, then plan an explicit compatibility migration only if operationally justified.

### AS-03 — Worker scope

Verify production assembly and call graph. The intended supported path remains:
claim → heartbeat → SeeCode render → SVG security validation → LMMS file-service upload → digest verification → atomic output commit.

Retain narrow interfaces that enable deterministic tests or isolate external I/O. Do not add dynamic plugin discovery, arbitrary command execution, generic workflow steps or resource scheduling without a concrete second production use case.

**Static call-graph finding (AS-03):** the production Worker assembly is limited to `PgWorkerCoordination`, `FileServiceStorage` and `SeeCodeAdapter`. The execution path is linear and explicit: claim → heartbeat → render in a child process → SVG validation → upload → downloaded digest verification → one database output-commit function. The adapter and storage ports are narrow substitution seams for tests and external I/O; they are not a plugin framework. Keep them.

The shared `StoragePort` has two methods with no current application/API/Worker caller (`create_upload_intent` and `create_download_intent`); both are explicit LMMS protocol placeholders, not active runtime layers. Do not implement or expand them in this work package. Revisit removal only alongside the LMMS upload-intent/finalize contract decision, because removing public port methods now would create unrelated surface churn. `head_object` and `copy_or_finalize_object` do have application/Worker call sites and must remain.

**Lifecycle issue found (not a simplification candidate):** `apps/artifact-worker/src/main.rs` handles SIGTERM by dropping the executor future from an outer `select!`, while `Executor::execute_job` owns a spawned heartbeat task. A Tokio `JoinHandle` is detached when dropped; the render child is protected by `kill_on_drop`, but the heartbeat task can continue renewing the lease until its database deadline after the Worker begins shutdown. Record this as a separate, narrowly scoped shutdown-cleanup follow-up (abort the heartbeat task when its owning execution future is dropped); do not mix it into the architecture simplification or alter lease/recovery semantics here.

**Security-contract gap (separate follow-up; not a simplification change):** ART-03A A3A-07 requires strict allowlist parse-and-rebuild, but the current implementation does not meet that contract:
- `inspect_svg` parses XML and checks namespaces, event attributes, external references, CSS constructs, and a list of forbidden elements; it does not enforce an allowlist of all permitted elements/attributes. The element loop rejects known forbidden tags but does not reject an otherwise unknown tag.
- `inspect_svg` returns only a report. The Worker then uploads the original `svg_text` bytes; no sanitized/rebuilt SVG is produced.
- The SeeCode adapter comment also describes its output as statically checked, while the actual check occurs in the executor.

This is a concrete security-contract mismatch, not merely stale wording. Do not claim A3A-07 is satisfied by the current denylist inspection. Keep this outside AS-SIMPLIFY-01: a separate security task must implement strict element/attribute allowlists and rebuild a fresh SVG document, then validate the rebuilt output and cover positive/negative fixtures. Do not weaken existing checks or broaden accepted SVG constructs as a shortcut.

**Decision:** no generic execution framework, extra Worker abstraction, crate split or broad refactor is justified. Preserve the current production path; track the shutdown task-lifecycle and SVG contract discrepancies separately.

### AS-04 — Reference ownership coupling

The current owner-type constraint contains AI-PM concepts (requirement/design/adr/task/knowledge/project). Record this as a known coupling. Do not change the schema or SDK in this work package: there is no demonstrated second consumer requiring generalized ownership, and a change would create compatibility/migration cost.

**Static call-path finding (AS-04):** the coupling is enforced consistently at three layers:
- `artifact_reference.owner_type` has a database CHECK limited to `requirement/design/adr/task/knowledge/project` in migration 0001;
- `artifact-domain::OwnerType` parses and serializes the same six values;
- `ArtifactService::create_reference` validates the value before calling `ReferenceRepository`, and the API exposes create/list/remove reference routes.

The domain comment explicitly delegates the referenced object's business meaning to AI-PM and says Artifact Service does not resolve or authorize that object. This is a deliberate consumer-specific contract, not accidental logic duplicated across services.

**Decision:** keep the current six-value contract. Do not replace it with `owner_system/owner_type/owner_id` or a generic registry without a concrete second consumer; such a change would require coordinated DB/API/SDK compatibility work and adds no current capability.

Revisit only when a concrete non-AI-PM consumer and its ownership semantics are specified.

### AS-05 — Architecture boundary documentation

Keep the existing crate boundaries. Update only documentation that is stale or contradictory; do not duplicate existing architecture documents with another broad architecture specification. This file is the concise decision record for this work package.

## 3. Hard constraints

- No HTTP API or public SDK/contract changes.
- No database migration changes in this work package unless a separate evidence-backed proposal is approved.
- No changes to GenerationJob identity, idempotency, retry, lease fencing, cancellation or recovery semantics.
- No reduction of SVG/XML/CSS security checks or malicious-input tests.
- No new infrastructure, crates, queues or generator framework.
- No broad refactor or formatting-only churn.

## 4. Required validation before code deletion

For each proposed deletion:
1. Show repository-wide references and production dependency wiring.
2. Run focused unit/integration tests.
3. Run `cargo test --workspace` and `cargo clippy --workspace --all-targets --all-features` (or document the repository's canonical equivalents).
4. Run migration/integration tests where database behavior is affected.
5. Verify the AI-PM consumer and SDK contract remain unchanged.

A missing local build/test environment is not a pass. In that case, keep the code and report the validation gap.

## 5. Current execution record

- Created branch `feat/as-simplify-01` from the baseline `main` commit above.
- AS-01 removed only the unused generic `IdempotencyStore` port/adapter and its dependency-injection field; dedicated transactional create ports and the database table remain.
- No SQL migration, HTTP API, SDK contract or security control was changed.
- PR CI on the initial documentation commit passed clippy/build/tests and Docker/Compose; `cargo fmt --all -- --check` failed. The PR changed documentation only at that point, so the formatting failure is outside the PR's source diff. The post-cleanup CI run is required before accepting the deletion.
- No local Cargo/Docker/migration commands have been run in this environment.
