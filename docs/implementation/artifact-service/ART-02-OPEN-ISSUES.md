# ART-02 开放问题清单

> **状态说明（WP-AS-FOUNDATION-01-R2 + WP-AS-07 + WP-AS-11 + WP-AS-11.1 + WP-AS-13 / 2026-11-29）：** 本清单原始问题已随 WP-AS-05 / WP-AS-06 有部分关闭或转化。当前权威状态以 [R2 当前主干审计](../../architecture/WP-AS-FOUNDATION-01-R2-CURRENT-MAIN-AUDIT.md) 为准。本文中旧 ART-02 问题编号保留用于追溯，不应按早期描述判断当前实现。

## 当前状态速览

| 领域 | 当前事实 | 未关闭事项 |
|---|---|---|
| 委托授权 | RS256/JWKS verifier 已实现；空 issuer 清单全拒 | AI-PM 真实 issuer、V11 撤销、G7 联调 |
| Version 存储 | upload + 下载重算 SHA-256 + DB READY 提交已实现 | upload-intent、temporary/finalize、hash attestation、可靠孤儿回收 |
| GenerationJob | AS-2 创建、WP-AS-07 全阶段 heartbeat、WP-AS-11 envelope 编译/e7、WP-AS-11.1 离线字体默认值、WP-AS-13 parser-aware SVG XML/CSS 静态检查已实现/验证 | OS/容器隔离、DeathConfirmed、I/O 中断式取消、真实 issuer/V11/G7 联调 |
| Worker 网络出口 | SeeCode Google Fonts 特定请求路径已由 WP-AS-11.1 / PR #23 fail-closed（默认 system、拒绝 google） | ART-03B-03 通用 OS/容器网络隔离仍未验收 |
| 输入安全 | envelope/options/provenance allowlist、60 个 CLI type slugs、Worker CLI schema validation、WP-AS-13 `svg-allowlist-2` parser-aware XML/CSS 静态检查已实现 | API 入队前逐字段 JSON Schema、Chromium/Firefox/WebKit 浏览器差分验证 |
| 生产放行 | 未批准 | R2 P0/P1 门禁关闭前禁止生产开放 |


按优先级排列；"待裁决"项需要产品/架构拍板，"待实现"项属已排期的后续阶段。

## P0 相关（ART-02 初始问题记录；当前状态见上方速览）

| # | 问题 | 影响 | 建议 |
|---|---|---|---|
| 1 | **委托链路未完成生产闭环**：AS verifier 已支持 RS256/JWKS、固定 audience 与 default-deny；但 AI-PM 真实 issuer、V11 撤销与 G7 联调仍无完成证据 | 生产业务请求必须保持拒绝，不能使用临时 issuer 绕过 | 完成 AI-PM 签发契约、JWKS 轮换/异常测试、V11 撤销传播及三服务 G7 端到端验收 |
| 2 | **对象生命周期协议仍不完整**：WP-AS-05 已实现 upload + 下载重算 SHA-256 + DB READY 提交；但当前 is_temporary=false、finalize no-op，缺少服务端 hash attestation 与可靠孤儿回收 | Version 路径可在受控环境使用近似协议；生产对象生命周期仍阻断 | 与 LMMS 协作实现 upload-intent / temporary / finalize 或等价协议、完整性证明与崩溃恢复/孤儿回收测试 |

## 契约层待裁决

| # | 问题 | 现状 | 建议 |
|---|---|---|---|
| 3 | `artifact_key` 冲突错误码 | DB 唯一冲突映射为 400 INVALID_REQUEST（details 注明 duplicate）；ART-01 §8.1 无通用 CONFLICT 码 | 向 ART-01 契约提 errata：新增 409 `DUPLICATE_KEY`（或明确 400 语义） |
| 4 | Reference 重复创建语义 | 返回既有活跃记录（200/201 幂等语义），未返回 409 | 与 #3 一并裁决；当前实现幂等友好，契约测试已锁定 |
| 5 | Artifact lifecycle（archive/delete）无端点 | ART-01 §4.2 清单未定义 archive/delete API；DB 状态机（active→archived→deleted）已建但无 HTTP 入口 | ART-04+ 补端点设计（需 artifact:archive/delete 动作，已在 Action 集合中预留） |
| 6 | `X-Project-Id` 头是过渡态定位机制 | 正式委托签发后 project 应来自 claims；当前头仅作资源定位并与凭证核对（不一致即 403） | P0-① 关闭后评估移除或保留为冗余一致性校验 |
| 7 | GET /v1/generators 无需认证 | 注册表为全局元数据（无租户数据）；ART-01 §5 未明确其授权要求 | 若裁决需鉴权，加 scope 检查即可（单中间件路径） |

## 待实现（已排期，不在 ART-02 范围）

| # | 项 | 归属 |
|---|---|---|
| 8 | SeeCode Adapter 与基础 Worker 执行链路 | **WP-AS-06 + WP-AS-11 + WP-AS-13 已实现/验证**（envelope 编译、TYPES/ALIASES、真实 CLI render/export e7、parser-aware SVG XML/CSS 静态检查、输出提交）；浏览器差分和生产隔离仍未验收 | 后续 ART-03B-03 runtime isolation 与安全差分验证 |
| 9 | GenerationJob Attempt/Lease、受控 Worker DB 权限、输入快照清理、基础执行循环与全阶段 heartbeat | **已实现并测试**（迁移 0002/0003/0006；WP-AS-06/07）。仍缺 ART-03B-03 容器隔离与 DeathConfirmed；对象存储 I/O 期间取消受当前请求超时约束 |
| 10 | Mermaid Adapter | **已取消**：由前端 Markdown 编辑器负责解析与预览；Artifact Service 不提供专用能力。0001 中的 Mermaid seed 已由迁移 0002 删除。 |
| 11 | `/metrics`（网络受限）+ Job 队列深度等指标 | 可观测性批次 |
| 12 | outbox_event 表与事件通知 | ART-01 标注"若启用"；轮询为 V1 必选，事件通知后补 |
| 13 | PATCH 更新语义：无法区分"未提供字段"与"显式置 null"（当前 Option 三态缺省） | 契约演进时处理（如 JSON Merge Patch） |
| 14 | 速率限制（429 RATE_LIMITED 码已预留，无实现） | 部署 profile 阶段 |
| 15 | 仓库基建：依赖审计（cargo-deny）、镜像扫描（CVE）、supply-chain 签名 | 发布管线加固批次 |
| 16 | sdk_contract 的 SDK 依赖面守卫目前是 Cargo.toml 文本断言 | 建议升级为 CI 层 cargo-metadata/依赖图断言 |

## 运维备忘

| # | 项 | 说明 |
|---|---|---|
| 17 | PAT scope | fine-grained PAT 未包含新仓库 → 本仓库 push 暂走 SSH（fetch 保持 https）；如需统一 HTTPS，请把 `smark-artifact-service` 加入 PAT 的 repository access |
| 18 | compose 样例凭据 | `deploy/` 全部为本地 dev 值（显式标注）；生产部署须走 secret 注入 + `db-roles.sql` |
| 19 | OpenAPI 未用代码生成 | DTO/SDK 走"规范 + 双向契约测试"路线（任务 §4.4 允许）；若未来多语言客户端增多，可引入 spec 生成校验 |

## ART-03B-01 评审后新增

| # | 问题 | 现状 | 建议 |
|---|---|---|---|
| 20 | `GenerationJob` 响应新增字段与 409 / 413 | OpenAPI 与实现已对齐（`error_code`、`attempt_count`、`max_attempts`、`cancel_requested`；`requestGeneration` 的 409 与 413） | 向 ART-01 契约提 errata 确认；均为向后兼容的新增 |
| 21 | SeeCode 输入 schema 未完全冻结 | envelope/options/provenance allowlist 已实现；Worker 的 SeeCode CLI 执行逐字段 schema 校验；API 入队前尚未执行同一套逐字段 JSON Schema | 发布版本化 JSON Schema，并让 API admission 与 Worker 使用同一版本校验 |
| 22 | 重试与时限的默认值 | 退避、排队时限 24 小时、单次执行 300 秒是 ART-03A §11 的默认值 | 裁决是否需要按生成器配置 |
| 23 | 每次迁移之后必须重新执行 `deploy/db-roles.sql` | 已写进脚本头与 README；compose 由 `db-grants` 服务完成，没有自动校验 | 生产部署流水线把"迁移、授权、启动"固化为同一流程 |
