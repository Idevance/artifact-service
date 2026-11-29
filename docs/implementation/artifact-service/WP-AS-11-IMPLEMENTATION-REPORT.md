# WP-AS-11 — SeeCode 输入 envelope 编译与真实 CLI 验证

> 状态：Merged to main（PR #21；merge commit `136e0ed8683e5238ca537d86b89fdecd5a5b2e0e`）
> 实施分支基线：`5b6581c0b3622c9dac1cce44f3d89214ed810465`（WP-AS-07 / PR #19 merge commit）；WP-AS-11 merge：`136e0ed8683e5238ca537d86b89fdecd5a5b2e0e`；WP-AS-11.1 merge 后 main：`b0eaa65ff45bae840f7842a78b31fb28e86f5add`
> 目标：修复 R2 复核发现的真实 SeeCode CLI 输入契约不匹配，以及 diagram type allowlist 与 CLI 注册表不一致的问题。

## 1. 根因

### 1.1 Envelope 与 CLI spec 形状不一致

Artifact Service 持久化的公开输入是：

```json
{
  "schema": "smark.seecode.input",
  "schema_version": "1",
  "diagram": { "type": "architecture", "nodes": [], "edges": [] },
  "options": { "theme": "light", "font_mode": "system" },
  "provenance": { "source_system": "ai-pm", "source_schema": "aipm.vizspec/1" }
}
```

但 SeeCode `renderSpec()` 接收的是根级 spec（根级 `type`、`nodes`、`edges`）。原 Adapter 只读取 `input.diagram.type` 做 allowlist 检查，却把整个 envelope 原样写入 `spec.json`。因此 CLI 读不到根级 `type`，真实渲染会返回 unknown type。

原 E2E 使用 FakeRenderer，没有经过真实 SeeCode CLI，未能发现该问题。

### 1.2 Type allowlist 错把 schema 文件名当成 diagram type

旧 `DIAGRAM_TYPES` 从 `tools/seecode/schemas/*.schema.json` 文件名生成。Schema 名称（例如 `graph`、`stages`、`common`）不是 SeeCode 对外接受的 type slug；真实 type slug 位于 `types.mjs` 的 `TYPES + ALIASES`。旧清单会拒绝大量合法 type，同时放行部分 CLI 不认识的 schema 名称。

## 2. 本次修复

- 新增 `compile_input_envelope()`：只提取 `diagram` 作为 CLI 根级 spec；
- 将 envelope `options.theme` 映射到 SeeCode `skin`；Worker 统一强制 `fonts=system`，不接受 Google Fonts；
- `schema` / `schema_version` / `provenance` 不传给 CLI；provenance 仅允许 `source_system`、`source_schema`、`correlation_id`，且只接受有界非空字符串；
- options 只允许 `theme` 与 `font_mode=system`，未知选项及 `font_mode=google` 均 fail-closed；
- `DIAGRAM_TYPES` 改为 vendored CLI 的 45 个 TYPES + 15 个 ALIASES（共 60 个），不再把 schema 文件名误作 type slug；
- API 的 `validate_job_input_envelope` 同步校验 render options / provenance，避免明显非法 envelope 入队；
- CI 安装 Node 20，并新增真实 CLI 测试，不再只依赖 FakeRenderer。

## 3. 回归测试

- Unit：envelope 转换后根级 `type`、`title`、`nodes`、`edges` 正确；theme 映射正确、fonts 固定为 system；schema/provenance/options wrapper 不进入 CLI spec。
- Unit：未知 options、错误 schema/version、未知 type、非法 provenance、显式 Google Fonts 模式均拒绝；请求级 options 也拒绝 `font_mode=google`。
- Registry：60 个 type slug 必须存在于 vendored `types.mjs`；拒绝 `common`、`graph` 这种 schema 名称。
- E2E（新增 e7）：在 CI Node 20 环境实际执行 vendored SeeCode `render → export SVG`，使用公开 envelope，断言真实 SVG 与 title 输出，并确认通过 `svg_safety::inspect_svg`。

## 4. 尚未解决的边界

- 本 WP 不完成逐字段 JSON Schema 在 API 入队前的完整验证；当前 API 对 envelope/options/provenance 做 allowlist 与结构上限，SeeCode CLI 在 Worker 执行阶段执行 diagram spec 的逐字段 schema 校验。API 端逐字段 schema 双侧验证仍是后续工作。
- 本 WP 不改变 SVG 静态扫描器；解析器级 SVG sanitizer 与浏览器差分验证仍未完成。
- 不改变 File Service 两阶段对象生命周期、真实 issuer/V11/G7、Worker OS/容器隔离与 DeathConfirmed 门禁。
- WP-AS-11.1 / PR #23 已关闭 SeeCode Google Fonts 外网请求路径：Worker 默认 `fonts=system`，API admission 与 Adapter 拒绝 `font_mode=google`，e7 省略 `font_mode` 并通过。Merge commit `b0eaa65ff45bae840f7842a78b31fb28e86f5add`，CI run `46226249096` 全绿。ART-03B-03 通用 OS/容器网络隔离仍未验收。
- 不批准生产执行面启用。

## 5. 验收结果

- CI run `46225689152`：fmt、clippy、workspace tests（PostgreSQL 16）、release API/Worker binaries、migration hash guard、Docker images 与 Compose 全部成功；
- e7 真实 SeeCode CLI `render → export SVG` + SVG safety gate 通过；WP-AS-07 e6 慢上传租约测试也通过；
- PR #21 已合并，main merge commit：`136e0ed8683e5238ca537d86b89fdecd5a5b2e0e`；
- 本 WP 修复真实渲染输入契约，不构成 Worker 生产启用批准。
