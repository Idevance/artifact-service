# 发布治理与实施状态

本文记录 Artifact Service 的发布渠道、触发条件与尚未完成的外部准备事项。

## 1. 已确认的发布决策（2026-12-08）

| 制品 | 正式分发目标 | 认证 |
|---|---|---|
| artifact-contract | crates.io | GitHub Actions Secret CRATES → CARGO_REGISTRY_TOKEN |
| cognivance-artifact-client | crates.io | 同上 |
| artifact-api 镜像 | GHCR | GitHub 内置 GITHUB_TOKEN |
| artifact-worker 镜像 | GHCR | GitHub 内置 GITHUB_TOKEN |
| GitHub Release | 当前 Artifact Service 仓库 | GitHub 内置 GITHUB_TOKEN |

- crate 发布顺序固定为 artifact-contract → cognivance-artifact-client。
- 不使用 Kellnr 作为 SDK 的默认或备用分发渠道。
- 不使用 Docker Hub；不需要 DOCKER_USER_NAME / DOCKER_KEY。
- GHCR 镜像只发布版本标签与 sha-<12位> 提交标签，不推送 latest；正式发布前需确认 package/tag 保护策略，不能仅凭标签命名声称注册表已强制不可变。
- 不允许 push tag 自动触发发布；发布只允许由人工手动 dispatch。
- 正式发布属于不可逆外部操作，代码准备与 CI 通过不构成发布授权。

## 2. 工作流

入口：.github/workflows/release.yml

1. 操作者明确输入已审查的 vMAJOR.MINOR.PATCH tag。
2. Validate job checkout 精确 tag，校验 tag 格式、tag commit 位于 main 历史、服务版本与 tag 一致。
3. Validate job 检查 SDK crate 版本一致、package 文件清单、Contract 完整打包验证与 Client all-features build；并检查 crates.io crate 归属及版本归档 SHA-256。
4. Publish job 绑定 GitHub Environment release-public，等待 Environment 审批后执行。
5. 按 Contract → Client 顺序发布 crates.io；重跑时只有仓库归属与当前版本归档校验和完全匹配才跳过，冲突即 fail-closed。
6. 构建并推送 GHCR 固定版本与 SHA 标签。
7. 创建 GitHub Release。

### 外部配置前置条件

在任何人运行发布工作流之前，仓库管理员必须：

- 在 GitHub Repository Settings → Environments 创建 release-public。
- 为该 Environment 配置 required reviewers，并限制可部署分支/标签（至少只允许受信任的 main 历史 tag）。
- 在 Actions Secrets 中配置 CRATES，值为 crates.io API token。
- 确认 GHCR package 可由该仓库的 GITHUB_TOKEN 写入，并配置镜像可见性。

工作流文件引用 Environment，但不会替仓库创建 required reviewers 规则。如果 Environment 尚未配置保护规则，不得运行发布工作流。

## 3. 本地预检

scripts/release.sh 仅执行本地验证：

- 工作区必须干净。
- cargo fmt --all -- --check
- 两个 SDK crate 的 package file list。
- artifact-contract 的 cargo package（只打包，不发布）。
- Client 的 all-features build。

该脚本不会发布 crates、镜像、Git tag 或 GitHub Release。

## 4. 当前实施状态

- [x] workspace dependency 移除 Kellnr registry 绑定。
- [x] 两个 SDK crate 的 publish 范围改为仅 crates-io。
- [x] 移除仓库内 .cargo/config.toml 的 Kellnr endpoint。
- [x] 为两个 SDK package 增加独立 README 与 docs.rs metadata。
- [x] 将原 tag 自动发布工作流改为手动 workflow_dispatch。
- [x] 工作流绑定 release-public Environment。
- [x] README 与 AI-PM SDK integration guide 更新为 crates.io。
- [x] 本地 release 脚本降级为只读预检，使用 cargo package，不执行 publish。
- [x] crates.io 发布预检增加仓库归属与不可变版本 checksum 校验，支持安全重试。
- [ ] 确认 crates.io 上两个 crate 名称可用且未被他人占用。
- [ ] 完成本地 Cargo package / dry-run 与全量 workspace CI。
- [ ] 配置并验证 GitHub Environment required reviewers、CRATES secret 与 GHCR 权限。
- [ ] 单独审批后执行第一次正式发布。

## 5. 风险与约束

- crates.io 发布版本不可覆盖或删除。第一次发布前必须完成 API、文档、license、package contents、依赖闭包与消费者编译验收。
- 两个 SDK crate 当前版本为 0.1.0，workspace/service 版本为 0.1.1；两套版本号独立管理。SDK 0.1.0 是否适合首次公开发布，需与 SDK API 稳定性评审一起确认。
- crates.io crate 名称占用状态尚未通过 crates.io API 的权威结果确认；发布工作流不得被视为已可直接执行。
- 当前 Artifact Service 仍为 DEV / 受控联调状态；公开 SDK 不等于服务获准生产部署。
- 本次 PR 不执行 crate publication、Docker push、tag 创建或 GitHub Release。
