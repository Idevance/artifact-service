# 发布治理与实施状态

本文记录 Artifact Service 的发布渠道、触发条件与尚未完成的外部准备事项。

## 1. 已确认的发布决策（2026-12-08）

| 制品 | 正式分发目标 | 认证 |
|---|---|---|
| artifact-contract | crates.io | GitHub Environment `release-public` Secret `CRATES_RELEASE_PUBLIC` → `CARGO_REGISTRY_TOKEN` |
| cognivance-artifact-client | crates.io | 同上 |
| artifact-api 镜像 | GHCR | GitHub 内置 GITHUB_TOKEN |
| artifact-worker 镜像 | GHCR | GitHub 内置 GITHUB_TOKEN |
| GitHub Release | 当前 Artifact Service 仓库 | GitHub 内置 GITHUB_TOKEN |

- crate 发布顺序固定为 artifact-contract → cognivance-artifact-client。
- 不使用 Kellnr 作为 SDK 的默认或备用分发渠道。
- 不使用 Docker Hub；不需要 DOCKER_USER_NAME / DOCKER_KEY。
- GHCR 镜像只发布版本标签与 `sha-<12位>` 提交标签，不推送 `latest`。两个 Package 的目标可见性均已由用户确认是 Public；当前两个 Package 均尚不存在，首次推送后必须立即核验 Public 可见性、关联仓库 `luqizheng/smark-artifact-service` 与最小写入/管理权限。GHCR 未证明具备 Registry 强制的 per-tag immutability；digest guard + workflow concurrency 不能防止外部写入者竞态或覆盖，消费者应优先按 digest 拉取。
- 不允许 push tag 自动触发发布；发布只允许由人工手动 dispatch。
- 正式发布属于不可逆外部操作，代码准备与 CI 通过不构成发布授权。

## 2. 工作流

入口：.github/workflows/release.yml

1. 操作者明确输入已审查的 vMAJOR.MINOR.PATCH tag。
2. Validate job checkout 精确 tag，校验 tag 格式、tag commit 位于 main 历史、服务版本与 tag 一致。
3. Validate job 检查 SDK crate 版本一致、package 文件清单、Contract 完整打包验证与 Client all-features build；并检查 crates.io crate 归属及版本归档 SHA-256。
4. 发布分两次手动 dispatch：第一次选择 `mode=bootstrap-ghcr`，仅推送带 source label 的 bootstrap 镜像以创建两个 GHCR Package，不发布 crate、不创建 Release；用户在 GitHub UI 将两个 Package 改为 Public，并核验 repository linkage 与最小写入/管理权限。第二次选择 `mode=publish`；工作流先匿名拉取两个 bootstrap 标签，只有都可匿名拉取才继续 crates.io 与正式 GHCR 标签发布。Publish job 两种模式均绑定 `release-public` Environment。Required reviewers 已由用户确认启用，Deployment branches 已由用户确认限制为 `main`；crates.io 凭证仅从该 Environment Secret `CRATES_RELEASE_PUBLIC` 读取，bootstrap 模式不读取 crates.io secret。
5. 按 Contract → Client 顺序发布 crates.io；重跑时只有仓库归属与当前版本归档校验和完全匹配才跳过，冲突即 fail-closed。
6. 构建并推送 GHCR 固定版本与 SHA 标签。
7. 创建 GitHub Release。

### 外部配置前置条件

在任何人运行发布工作流之前，仓库管理员必须：

- 已由用户在 GitHub Settings → Environments → `release-public` 确认 Required reviewers 已启用，Deployment branches 仅允许 `main`。
- 已由用户确认创建 `CRATES_RELEASE_PUBLIC`；必须是 `release-public` Environment Secret，不得放在 Repository Secrets。
- GHCR 当前尚无两个 Package；先运行 `mode=bootstrap-ghcr` 创建后，需在 UI 将 `smark-artifact-service` 与 `artifact-worker` 均改为 Public，确认关联本仓库并核验 Actions 的最小写入/管理权限。正式 `mode=publish` 会通过匿名拉取再次验证 Public 可读。

工作流自身的 main 分支检查只是纵深防御；可信的 main-only 发布边界由 `release-public` Environment 的 Deployment branches 外部策略提供。Environment 的 Required reviewers 与 main-only 策略已由用户确认配置。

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
- [x] GHCR 首次创建拆分为 `bootstrap-ghcr` 与 `publish` 两阶段；正式发布前匿名拉取验证两个 Package 已为 Public。
- [x] 两个 Docker 镜像加入 `org.opencontainers.image.source` OCI label，支持关联到本仓库。
- [x] README 与 AI-PM SDK integration guide 更新为 crates.io。
- [x] 本地 release 脚本降级为只读预检，使用 cargo package，不执行 publish。
- [x] crates.io 发布预检增加仓库归属与不可变版本 checksum 校验，支持安全重试。
- [ ] 确认 crates.io 上两个 crate 名称可用且未被他人占用。
- [ ] 完成本地 Cargo package / dry-run 与全量 workspace CI。
- [x] 用户确认 `release-public` Required reviewers、main-only Deployment branches 与 `CRATES_RELEASE_PUBLIC` Environment Secret 已配置。
- [ ] 首次 GHCR Package 创建后，验证两个 Package 的 Public 可见性、仓库关联与最小写入/管理权限。
- [ ] 首次 crates.io 发布前，核验两个 crate 名称可用性与 SDK 0.1.0 API 稳定性决策。
- [ ] 单独审批后执行第一次正式发布。

## 5. 风险与约束

- crates.io 发布版本不可覆盖或删除。第一次发布前必须完成 API、文档、license、package contents、依赖闭包与消费者编译验收。
- 两个 SDK crate 当前版本为 0.1.0，workspace/service 版本为 0.1.1；两套版本号独立管理。SDK 0.1.0 是否适合首次公开发布，需与 SDK API 稳定性评审一起确认。
- crates.io crate 名称占用状态尚未通过 crates.io API 的权威结果确认；发布工作流不得被视为已可直接执行。
- 当前 Artifact Service 仍为 DEV / 受控联调状态；公开 SDK 不等于服务获准生产部署。
- 本次 PR 不执行 crate publication、Docker push、tag 创建或 GitHub Release。
