# WP-AS-13 — SVG XML / CSS parser hardening

> 状态：Implementation PR / CI pending
> 基线：当前 main（WP-AS-11.1 已合并）
> 优先级：P1 Security

## 1. 原实现的绕过面

旧守卫依赖字符串扫描，不能等价于浏览器/XML parser 的解释：

- namespace alias 可把 evil:script 绑定到 SVG namespace；旧扫描器只比较带前缀的 tag 字面值；
- XML character reference（例如 &#x68;ttps://...）在浏览器解析后会成为 URL，旧扫描器检查的却是未解码源码；
- 相对路径资源引用不匹配旧的外部 scheme 清单，可能在有 base URI 时发起请求；
- XML processing instruction（xml-stylesheet）被旧标签扫描器跳过；
- CSS escape/comment 可将被拆开的 url / @import 还原为浏览器可识别 token。

## 2. 本次修复

- 引入 roxmltree 0.21.2，使用 namespace-aware XML tree；Cargo.lock 精确锁定版本与 checksum；
- XML malformed / DTD、非 SVG root namespace、namespace 切换与 processing instruction 均 fail-closed；
- 按解析后的 local name 检查禁止元素，阻断 namespace-prefixed script / foreignObject；
- XML entity 解码后检查 href；资源引用只允许同文档片段，以及 image/feImage 上受限的内嵌 raster image data URI；相对 URL、协议 URL、未知 data MIME 均拒绝；
- 拒绝 xml:base、未允许的 namespaced attributes、src/poster；
- CSS 扫描跳过普通字符串，对 CSS escape/comment、@import、expression、javascript、behavior、-moz-binding fail-closed；url() 只允许片段、受限 raster image 与 base64 font data URI；
- 保留旧扫描规则作为第二层，违规码按类别去重；
- Sanitizer policy version 从 svg-allowlist-1 升为 svg-allowlist-2。

## 3. 新增回归测试

- namespace-prefixed script；
- XML entity encoded external href；
- relative resource reference；
- xml-stylesheet processing instruction；
- CSS escaped external URL；
- XML entity encoded CSS URL；
- xml:base；
- non-SVG root namespace；
- 既有 SeeCode clean fixture、data image、font data、fragment 与文本转义用例继续通过。

## 4. 未覆盖边界

- 本 WP 是 parser-aware static validation，不是 SVG DOM sanitizer/re-serializer；
- 尚未建立 Chromium/Firefox/WebKit 浏览器差分执行测试；
- 尚未实现 OS/容器级网络隔离；SeeCode Google Fonts 已由 WP-AS-11.1 关闭，但不替代通用 egress control；
- API 入队前逐字段 JSON Schema 仍未完成；
- 不批准生产执行面启用。

## 5. 验收

- fmt / clippy / workspace tests（PostgreSQL 16）全绿；
- 真实 SeeCode e7 仍通过 sanitizer policy v2；
- release binaries、migration hash guard、Docker/Compose 全绿。