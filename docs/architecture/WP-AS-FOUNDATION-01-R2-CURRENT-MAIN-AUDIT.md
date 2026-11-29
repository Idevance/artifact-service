# WP-AS-FOUNDATION-01-R2 — 当前主干独立审计报告

> **审计结论：CHANGES REQUIRED / NOT APPROVED FOR PRODUCTION ENABLEMENT**
>
> 审计对象：`luqizheng/smark-artifact-service`
> 基线：`main@685adf709a002bfa92a665db9d81a479153afa93`（含 WP-AS-07 / PR #19、WP-AS-11 / PR #21、WP-AS-11.1 / PR #23 与 WP-AS-13 / PR #24）
> 审计分支：`docs/wp-as-foundation-01-r2-current-main-audit`
> 审计日期：2026-11-29
> 范围：本次为 PR #24 / WP-AS-13 的增量独立复核与状态同步；R2 其他 findings 沿用此前 `main@b0eaa65` 的源码审查结论，并非在 `685adf7` 上重新逐文件审计。本报告不声称执行了生产环境验证、真实 LMMS 联调或本地全量测试。

## 1. 执行摘要

WP-AS-05、WP-AS-06、WP-AS-07、WP-AS-11、WP-AS-11.1 与 WP-AS-13 的 SVG 静态检查切片已合并到当前主干。Artifact Service 已不再处于“Version API 全部 503 / GenerationJob 无执行器”的旧状态：

- Version 路径已有 file-service 适配器：调用方先上传对象，再创建 pending Version；提交时下载对象并重算 SHA-256，再通过数据库事务写入 Output 并将 Version 转为 READY。
- GenerationJob 创建路径已接入 AS-2 keyed-create；Worker 已有 SeeCode Adapter、执行轮询、parser-aware SVG XML/CSS 静态检查（policy v2）、输出上传与 0006 单事务提交。
- Worker 使用独立数据库 DSN/角色；业务表写入经受控 SECURITY DEFINER 函数；API 委托验证在无 issuer 配置时保持全拒。
- CI 已包含 fmt、clippy/build/test（PostgreSQL 16）、release binary build、migration hash guard、Docker image build 与 Compose 配置检查。

**但“核心链路代码已接通”不等于“生产可启用”。** 当前有五类生产门禁仍未满足：

1. AI-PM / LMMS 真实签发、JWKS 信任、委托撤销（V11）与 G7 跨服务联调尚无本仓库可验证的端到端证据。
2. File Service 仍采用“上传即正式”的近似协议；没有 upload-intent / finalize / hash attestation / 可靠孤儿清理的完整两阶段对象生命周期。
3. Worker 执行循环具备子进程超时强杀与数据库租约协调，但尚未具备 ART-03B-03 定义的 OS/容器硬隔离、独立监督器和可证明的进程死亡确认。
4. Worker Attempt 全生命周期 heartbeat 已由 WP-AS-07 关闭；但取消信号在对象存储 I/O 中仍需等待当前 HTTP 请求返回，真正可中断取消依赖 LMMS 幂等临时对象/finalize 协议。
5. Worker 执行面仍缺 ART-03B-03 定义的通用 OS/容器网络隔离；SeeCode Google Fonts 特定外网请求路径已由 WP-AS-11.1 / PR #23 关闭（默认 system、显式 google fail-closed），但这不等于整个进程具备网络隔离。

因此，当前状态为 **DEV / CONTROLLED INTEGRATION ONLY**。不得把 Worker 执行循环接通解释为允许真实生产流量。

## 2. 审计基线与证据范围

### 2.1 基线

- main SHA：`685adf709a002bfa92a665db9d81a479153afa93`
- 该基线包含 PR #17（WP-AS-06）、PR #19（WP-AS-07）、PR #20（状态同步）、PR #21（WP-AS-11）、PR #23（WP-AS-11.1 字体外网请求关闭）与 PR #24（WP-AS-13 SVG XML/CSS 静态检查）。
- 此 SHA 是本次状态同步的当前主干基线；R2 既有 findings 的完整源码审查基线为 `b0eaa65ff45bae840f7842a78b31fb28e86f5add`。本次仅对 PR #24 / WP-AS-13 的新增代码与 CI 证据进行独立复核；其他 findings 沿用既有结论，后续如相关代码变化再逐项复审。旧 PR #10/#13 的审计快照不作为当前实现证据。

### 2.2 审查文件

- API：`apps/artifact-api/src/auth.rs`、`config.rs`、`routes/artifacts.rs`、`state.rs`
- Worker：`apps/artifact-worker/src/main.rs`、`config.rs`、`execute.rs`、`render_sandbox.rs`、`seecode_adapter.rs`、`svg_safety.rs`
- Application / Infrastructure：`crates/artifact-application/src/service/worker.rs`、`crates/artifact-infrastructure/src/delegation/*`、`file_service/*`、`postgres/*`
- 数据库：`migrations/0001_init.sql` 至 `0006_generation_output_commit.sql`、`migrations.sha256`、`deploy/db-roles.sql`
- 部署与 CI：`Dockerfile`、`Dockerfile.worker`、`deploy/docker-compose*.yml`、`.github/workflows/ci.yml`
- 既有证据：`WP-AS-05-IMPLEMENTATION-REPORT.md`、`WP-AS-06-IMPLEMENTATION-REPORT.md`、`WP-AS-13-IMPLEMENTATION-REPORT.md`、`ART-02-OPEN-ISSUES.md`、ART-03B-02/#4、DB-BLOCKER-01/#5、ART-03B-03/#6 设计草稿。

### 2.3 证据限制

本次增量审查是 GitHub 源码与 CI 证据复核，不具有生产数据库、真实 file-service/token-service、AI-PM issuer、运行中的 Worker 主机或 Linux container runtime 的访问权；除 PR #24 涉及的 SVG 路径外，不把本次状态同步描述为对所有主干代码的重新审计。因此：
- 不将实现报告中的本地测试声明冒充本轮复测；
- 不把 Fake LMMS / FakeRenderer E2E 等同于真实跨服务联调；
- 不把 CI 当前正在运行的检查提前标为成功；
- 对需要真实 Linux/容器行为的隔离与死亡确认，只能列为未验证门禁。

## 3. 已实现且源码证据成立的能力

| 能力 | 当前主干事实 | 审计判断 |
|---|---|---|
| Artifact / Version / Reference | 元数据 API、scope 复合约束、READY 不可变、current_version READY 约束 | 已实现；仍需生产部署验证 |
| AS-1 durable creation identity | 0004 keyed identity、唯一性与配对不变量、并发测试目标 | 已实现 |
| AS-2 caller identity | 0005 + keyed create、caller_request_id / fingerprint / request_hash 绑定 | 已实现 |
| 委托验证 | RS256/JWKS、固定 audience=`artifact-service`、issuer 配置精确约束、空 issuer 清单全拒 | 安全默认成立；真实 issuer 尚未联调 |
| Version 存储适配器 | file-service 上传、info、下载重算 SHA-256、补偿删除；缺配置诚实 503 | 已实现近似协议；不是完整 finalize 协议 |
| GenerationJob 执行 | SeeCode vendored CLI、Worker claim、渲染沙箱、SVG 检查、上传、提交 | 已实现基础执行链 |
| 输出提交 | 0006 SECURITY DEFINER 函数将 Output、READY Version、Job/Attempt succeeded、audit 放入单事务 | 数据库提交边界已建立 |
| Worker DB 权限 | Worker role NOINHERIT、无业务表 DML、函数级 EXECUTE 授权 | 静态权限设计成立；部署授权仍需现场核验 |
| 默认禁用执行面 | 执行配置五项 all-or-nothing；全缺为 coordination-only | 安全默认成立 |

## 4. Findings（按风险优先级）

### R2-P0-01 — 真实签发/撤销/跨服务信任闭环无证据

**状态：OPEN / RELEASE BLOCKER**

源码证明 AS 可按配置 issuer 的 JWKS 验证短时 delegation，audience 固定为 `artifact-service`；issuer 清单为空时使用 closed verifier，业务请求全拒。该设计符合 default-deny。

但仓库实施报告仍将 AI-PM 签发侧、V11 撤销闭环、G7 联调列为未完成。当前审查没有可验证的真实 issuer/JWKS 配置、密钥轮换、撤销传播、token 生命周期与跨服务端到端测试证据。

**要求：**
- AI-PM 签发方实现与本仓库 verifier 的 claims/JWKS 契约冻结；
- V11 撤销接线需证明已撤销 delegation 的请求不能继续通过；
- 覆盖错误 issuer、错误 audience、过期/未生效、错误 project/action、JWKS 断供/轮换、撤销竞态；
- 由 AI-PM + LMMS + Artifact Service 联合执行 G7 测试并保留可追溯结果。

**门禁：** 未完成前生产 issuer 配置保持关闭；不允许以测试 issuer 或临时静态密钥绕过。

### R2-P0-02 — 对象存储生命周期仍是近似协议

**状态：OPEN / RELEASE BLOCKER（完整对象生命周期）**

`FileServiceStorage` 的源码明确显示：
- upload 使用 `is_temporary=false`，对象上传后立即正式可见；
- `copy_or_finalize_object` 当前是 no-op；
- file-service 没有 hash attestation，AS 通过重新下载对象计算 SHA-256；
- upload-intent 路径明确返回 unavailable；
- 补偿删除失败只记录告警，依赖后续清理，但当前未见本仓库可证明的统一孤儿对象清理闭环。

这比原始 ART-02 状态前进了一步：Version API 不再全路径 503，调用方可上传后引用对象；但不等于已经具备两阶段提交与可靠回收。

**要求：**
- LMMS File Service 提供正式 upload-intent / temporary object / finalize 或等价原子协议；
- 对象 checksum attestation 或等价服务端完整性证明；
- 明确上传成功但 DB commit 失败、进程崩溃、删除失败、重试与孤儿对象回收策略；
- 对 finalize、校验、回收进行真实 LMMS 集成测试。

### R2-P1-01 — Attempt heartbeat 生命周期监督

**状态：CLOSED by WP-AS-07 / PR #19**

WP-AS-07 将 heartbeat 生命周期延长至 render、upload、inspect、finalize 与 commit；新增 e6 回归测试以 3 秒 lease + 4 秒 fake upload 验证慢上传期间仍持续续租。CI run #222 全绿，merge commit：`5b6581c0b3622c9dac1cce44f3d89214ed810465`。后续 PR #20 / #21 未回退该实现。

**保留的相邻限制：** 对象存储 I/O 请求进行中，取消信号仍需等待当前 HTTP 请求返回；这不是 heartbeat 缺陷，依赖 LMMS 幂等临时对象/finalize 协议实现真正可中断取消，继续由 R2-P0-02 跟踪。不得把 heartbeat 已关闭解释为 OS/容器隔离已完成。

### R2-P1-02 — Worker Runtime Isolation / Death Confirmation 未实现验收

**状态：OPEN / RELEASE BLOCKER FOR UNTRUSTED EXECUTION**

当前 Worker 使用子进程沙箱、环境变量白名单、stdin 输入、超时 kill_on_drop 与输出上限；但这不是容器/OS 级安全边界。当前设计 PR #6 仍为 Draft / Changes Required，且明确要求 Linux feasibility spike 证明 Start-admission revoke、迟到 Start、runtime task/container 删除与死亡确认。

**要求：**
- ART-03B-03 设计通过独立评审；
- 固定 Linux kernel / containerd / runc / systemd 目标版本；
- 证明 runtime admission 不可被 Worker 绕过，且所有在途 Start 已收敛；
- DeathConfirmed 必须证明 runtime task/container 已删除、无自动重建、隔离单元不可复活；
- 未 DeathConfirmed 前禁止读取输出、提交结果与清理目录；
- 明确网络隔离、只读根文件系统、CPU/内存/PID/磁盘配额与节点故障监督。

### R2-P1-03 — SVG 安全闸仍缺浏览器差分验证

**状态：PARTIAL / OPEN — WP-AS-13 静态解析切片已合并；浏览器差分仍是安全门禁**

PR #24 / WP-AS-13 已把原先单纯字符串扫描升级为 parser-aware 静态检查：
- 使用 roxmltree 0.21.2 解析 XML；DTD 明确禁用，输入上限 16 MiB、节点上限 100,000；
- XML 解析先于旧扫描器；严格要求 SVG root namespace，按 expanded local name 检查元素与属性，拒绝 namespace switching、processing instruction、xml:base、事件属性与活动元素；
- href 仅允许同文档片段，以及 image/feImage 上受限的 raster data URI；相对 URL、协议 URL 与未知 data MIME 拒绝；
- CSS 检查覆盖 style/style block 与 URL-capable presentation attributes；注释先移除再扫描，CSS escape 与 active construct fail-closed；
- sanitizer policy 从 `svg-allowlist-1` 升级为 `svg-allowlist-2`；真实 SeeCode e7 render/export 测试通过。

**合并证据：** PR #24 merge commit `685adf709a002bfa92a665db9d81a479153afa93`；CI run `46228373432` 在 head `52176f0498a5f97836646fbfd28b1a7c466828e2` 上 fmt、clippy、PostgreSQL 16 全量测试、release API/Worker binaries、migration hash guard 与 Docker/Compose 全部通过。

**剩余限制：** 这是 parser-aware static validation，不是 SVG DOM sanitizer/re-serializer；CSS 部分采用保守词法扫描，不是完整 CSS parser。当前仍没有 Chromium / Firefox / WebKit 浏览器差分证据，不能证明不同浏览器在 standalone SVG、img/embed、data URI、CSS 与 XML 边界上的行为完全一致。该 PR 不构成生产安全放行。

**后续要求：**
- 建立恶意 SVG corpus，覆盖 namespace、XML entity、CSS escape/comment、relative/data URI、script、foreignObject、processing instruction 与嵌入上下文；
- 用 Chromium / Firefox / WebKit 分别测试 standalone、img 与 embed 加载，拦截并断言无外网请求、无脚本执行、无 HTML 嵌入；
- 对浏览器差分发现的解析差异采取拒绝或规范化处理；策略升级继续版本化并保留历史策略版本。
### R2-P1-04 — 单 Worker 串行执行，容量/故障恢复语义未完成

**状态：OPEN / SCALE & OPERATIONS**

当前 `run_loop` 每次 tick 调用 `claim_and_execute().await`，一个 Worker 进程串行完成单个 Job；这不会自动形成多 Job 并行。多实例可以水平扩展，但没有在本轮证据中看到以 CPU/RAM/disk、并发上限、节点健康和运行监督状态为依据的调度/容量验收。

**要求：**
- 明确每 Worker 并发上限与节点总并发上限；
- 加入资源上报/背压/故障摘除策略；
- 在容器隔离落实后验证多 Job 并发、节点重启、进程崩溃、DB 断连、对象存储断供；
- 运行手册定义积压、重试风暴、毒任务与人工介入处置。

### R2-P2-01 — 输入 Schema 未冻结

**状态：OPEN / CONTRACT HARDENING**

WP-AS-06 报告明确指出当前冻结的是 envelope allowlist 与 diagram.type 清单；逐字段 JSON Schema 校验仍是后续增强。当前不应把 SeeCode CLI 对非法 spec 的失败响应等同于 API 层输入契约验证。

**要求：**
- 发布版本化 JSON Schema；
- API 创建前与 Worker 执行前使用同一版本校验；
- 对 schema version、diagram type、字段边界与兼容策略添加契约测试。

### R2-P2-02 — 生产供应链与可观测性尚未形成完整门禁

**状态：OPEN**

CI 目前有 fmt、clippy/build/test、迁移哈希与 Docker/Compose 检查；本轮未发现已接入的 cargo-deny、镜像 CVE 扫描、SBOM/签名/来源证明、运行时 metrics/告警门禁。

**要求：**
- 增加依赖许可/漏洞审计、容器镜像扫描、SBOM 与签名验证；
- 为 Job queue、attempt age、retry、cancel latency、storage failures、worker capacity、orphan objects 提供指标和告警；
- 建立发布制品与 Git SHA、Migration SHA、镜像 digest 的追溯链。

## 5. 修正过时文档

当前 `README.md` 与 `docs/implementation/artifact-service/ART-02-OPEN-ISSUES.md` 仍含 WP-AS-05/WP-AS-06 合并前的陈述，例如 Version 生命周期整体 503、SeeCode Adapter 未实现、GenerationJob 创建返回 503、Worker 无执行循环。这些陈述已被当前源码和实施报告取代。

R2 交付应同步修正文档状态：
- Version API：改为“近似 file-service 协议已实现；完整 upload-intent/finalize 仍阻断生产”；
- GenerationJob：改为“创建与 SeeCode 执行链路已实现；Worker 执行面默认关闭”；
- 生产授权：明确 issuer 未配置仍全拒，V11/G7 未完成；
- Worker：明确 WP-AS-07 已补齐全阶段 heartbeat；对象存储 I/O 期间取消仍受请求超时约束；ART-03B-03 隔离与 DeathConfirmed 未验收。

## 6. 生产放行矩阵

| 门禁 | 当前状态 | 放行条件 |
|---|---|---|
| API 委托 default-deny | PASS（源码级） | 保持空 issuer 默认拒绝 |
| 真实 AI-PM issuer / JWKS | BLOCKED | 联调 + 轮换/异常测试 |
| V11 撤销闭环 | BLOCKED | 撤销传播与竞态测试 |
| G7 跨服务联调 | BLOCKED | 三仓端到端证据 |
| Version 对象生命周期 | PARTIAL | upload-intent/finalize/hash/recovery |
| GenerationJob 主链 | IMPLEMENTED | 不代表生产可开放 |
| Worker 全阶段租约监督 | PASS（WP-AS-07） | 保持 heartbeat 覆盖 render/upload/inspect/finalize/commit |
| Worker OS/容器隔离 | BLOCKED | ART-03B-03 feasibility + 独立验收 |
| Worker 字体外网请求 | CLOSED（WP-AS-11.1 / PR #23） | 默认 system fonts；API 与 Adapter 拒绝 google；e7 默认路径通过 |
| SVG sanitizer | PARTIAL（WP-AS-13 静态解析切片已合并，policy v2） | Chromium/Firefox/WebKit 浏览器差分验证与嵌入上下文测试 |
| 输入 JSON Schema | PARTIAL | 版本化 schema 与双侧校验 |
| Worker 容量与运维 | PARTIAL | 资源限制、指标、故障演练 |
| CI | PRESENT | 当前基线 CI 全部完成且成功 |
| Supply-chain 安全 | PARTIAL | 依赖/镜像扫描、SBOM、签名 |

**结论：当前不具备生产放行条件。** 允许继续开发环境与受控联调，但真实业务 issuer 与 Worker 执行面不应在未满足上述门禁前开放。

## 7. 后续工作包顺序

1. **WP-AS-08（P0）**：与 LMMS 协同完成 File Service 两阶段对象生命周期与孤儿回收协议。
2. **WP-AS-09（P0）**：与 AI-PM / LMMS 联合完成 issuer、V11 撤销与 G7 联调。
3. **WP-AS-10（P1）**：ART-03B-03 Linux runtime feasibility spike 与独立设计复审。
4. **WP-AS-13B（P1）**：在 WP-AS-13 / PR #24 parser-aware 静态检查基础上，完成 Chromium/Firefox/WebKit 浏览器差分与无脚本/无外网/无 HTML 嵌入验证。
5. **WP-AS-14（P2）**：发布版本化 JSON Schema，并让 API admission 与 Worker 执行前使用同一版本校验。
6. **WP-AS-12（P2）**：容量、可观测性与供应链发布门禁。

依赖关系：WP-AS-10、WP-AS-13B 与 WP-AS-14 可并行；WP-AS-08 需要 LMMS 侧协作；WP-AS-09 需要 AI-PM 与 LMMS 协作。WP-AS-08/09/10 是生产放行前置，不能由文档完成替代。

## 8. R2 最终裁决

**CHANGES REQUIRED / NOT APPROVED FOR PRODUCTION ENABLEMENT**

本报告更新了当前主干审计基线与实施状态。它不批准 PR #10/#13 原样合并，不批准生产部署，也不批准打开 Worker 执行面。旧审计只作为历史工作记录；当前主干状态以本报告与后续逐项关闭的 WP 为准。


## 9. R2 后续关闭记录（2026-11-29）

- **R2-P1-01 Attempt heartbeat gap：已由 WP-AS-07 / PR #19 关闭。** Worker heartbeat 现在覆盖 render、upload、inspect、finalize 与 commit；新增 3 秒 lease + 4 秒 fake file-service upload 回归测试。CI 全绿，merge commit：`5b6581c0b3622c9dac1cce44f3d89214ed810465`。
- 取消请求在对象存储 I/O 中仍需等待当前 HTTP 请求返回；这不是强制中断，需依赖后续 LMMS 幂等临时对象协议解决。
- R2-P1-03 已由 WP-AS-13 / PR #24 完成 parser-aware 静态检查切片，但浏览器差分仍未完成，保持 PARTIAL / OPEN；R2-P2-01 输入 JSON Schema 仍 OPEN。R2-P0-01、R2-P0-02、R2-P1-02、R2-P1-04 与其他 R2-P2 findings 仍未关闭，生产放行裁决不变。


## 10. R2 后续关闭记录 — WP-AS-11（2026-11-29）

R2 基线之后追加发现 **R2-P0-03 — SeeCode envelope / CLI spec shape mismatch**：API 持久化 `smark.seecode.input`，Worker 原样传递 envelope，而 vendored CLI 读取根级 `spec.type`；同时旧 `DIAGRAM_TYPES` 混用了 schema 文件名与真实 type slug。原 WP-AS-06 FakeRenderer E2E 未覆盖此真实 CLI 路径。

**状态：已由 WP-AS-11 / PR #21 关闭。** Merge commit：`136e0ed8683e5238ca537d86b89fdecd5a5b2e0e`。CI run `46225689152` 全绿；e7 在 Node 20 下真实执行 vendored SeeCode `render → export SVG`，并通过 SVG safety gate。类型清单与 `types.mjs` 的 45 个 TYPES + 15 个 ALIASES 对齐。

仍未关闭：API 入队前逐字段 JSON Schema 验证、SVG 解析器/浏览器差分验证、File Service 两阶段对象生命周期、真实 issuer/V11/G7、ART-03B-03 runtime isolation 与 DeathConfirmed。生产放行裁决不变。


## 11. R2 后续发现 — Worker 字体外网请求（2026-11-29）

**R2-P1-05 — SeeCode Google Fonts 导致 Worker 外网请求及文本字符外泄**

**状态：CLOSED / SECURITY HARDENING（WP-AS-11.1 / PR #23）**

独立追踪 vendored SeeCode 的默认配置与 SVG 导出路径发现：
- `tools/seecode/scripts/lib/config/config.mjs` 默认 `fonts='google'`；
- 当输入 envelope 未提供 `options.font_mode` 时，旧 Worker Adapter 未覆盖该默认值；
- `tools/seecode/scripts/lib/page.mjs` 会生成 Google Fonts stylesheet；`tools/seecode/scripts/lib/export/fonts.mjs` 的 `embedFonts()` 会向 Google Fonts / 字体主机发起 `fetch()`，并将从图中文字提取的字符集合放入 `text=` 请求参数；
- Worker 子进程清理凭据和环境变量，但 ART-03B-03 OS/容器网络隔离尚未验收；PR #21 的 e7 显式传入 `font_mode=system`，未覆盖省略选项的默认路径。

**关闭证据：** PR #23 / WP-AS-11.1 merge commit `b0eaa65ff45bae840f7842a78b31fb28e86f5add`；CI run `46226249096` 的 fmt、clippy、PostgreSQL 16 全量测试、release binaries 与 Docker/Compose 全部成功。Worker 编译结果默认 `fonts=system`，API admission（envelope 与请求级 options）及 Worker Adapter 两侧拒绝 `font_mode=google`；真实 CLI e7 省略 `font_mode` 并通过 SVG safety gate。该 finding 仅关闭 SeeCode 字体导出外网请求路径，不替代 ART-03B-03 对整个执行进程的网络隔离。

## 12. 工作包编号修订

R2 原计划将 **WP-AS-11** 用于 SVG sanitizer / 输入 schema hardening；实际 WP-AS-11 已用于 envelope 编译与真实 CLI 验证。后续 **WP-AS-13 / PR #24** 已完成 parser-aware SVG XML/CSS 静态检查切片；浏览器差分后续编号为 **WP-AS-13B**，版本化 API/Worker JSON Schema 编号为 **WP-AS-14**。WP-AS-11.1（PR #23）已关闭 Worker Google Fonts 外网请求路径；它不代表整个 runtime egress isolation 已完成。
