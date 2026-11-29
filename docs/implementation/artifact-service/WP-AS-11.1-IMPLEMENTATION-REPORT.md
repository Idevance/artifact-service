# WP-AS-11.1 — Worker 字体外网请求 fail-closed

> 状态：Merged to main（PR #23）
> Merge commit：`b0eaa65ff45bae840f7842a78b31fb28e86f5add`
> CI run：`46226249096`

## 1. 风险

vendored SeeCode 默认 `fonts=google`。当输入 envelope 省略 `font_mode` 时，旧 Adapter 没有覆盖该默认值；SVG 导出阶段的 `embedFonts()` 会请求 Google Fonts，并把图中文字提取出的字符集合放入字体请求的 `text=` 参数。Worker 虽清理环境变量与凭据，但此前没有 ART-03B-03 OS/容器网络隔离，因而形成不必要的外网请求与文本元数据外泄路径。

## 2. 修复

- Worker envelope 编译默认强制 SeeCode spec 的 `fonts=system`，即使调用方省略 `font_mode`；
- API admission 对 envelope options 与 request-level options 均只接受 `font_mode=system`，明确拒绝 `google`；
- Worker Adapter 同样 fail-closed，拒绝 `font_mode=google`；
- diagram 内部若携带 `fonts=google`，编译时也由系统字体策略覆盖；
- e7 真实 CLI 测试移除显式 `font_mode`，验证默认路径仍可 render/export SVG，并通过 SVG safety gate。

## 3. 验收

- PR #23 已合并；
- CI run `46226249096`：fmt、clippy、PostgreSQL 16 全量测试、release binaries、migration hash guard、Docker images 与 Compose 全部成功；
- 真实 CLI e7 在缺省 `font_mode` 情况下通过，SVG safety gate 通过。

## 4. 边界

本 WP 只关闭已知 SeeCode Google Fonts 字体请求路径，不构成通用网络隔离。ART-03B-03 仍需提供 OS/容器级网络策略、独立监督器与 DeathConfirmed；其他潜在外部资源访问也不能仅凭本 WP 宣称已被隔离。

**生产执行面仍未获批准。**
