# 计划（已决定、暂不实施的工作）

记录已经决定但**现在不做**的事项：为什么不做、动工前要满足什么、方案要点、怎样算做完。
已经实施的发布路径是 `scripts/release.sh`（内网）；接入方式见
`docs/integration/ai-pm-sdk-integration.md`。

---

## 1. GitHub Actions 发布到公网

| | |
|---|---|
| 状态 | **暂不实施**（2026-11-29 决定） |
| 已覆盖的部分 | 内网发布：`scripts/release.sh`（SDK → kellnr，镜像 → 内网 Harbor） |
| 未覆盖的部分 | SDK 没有任何公网发布路径；镜像的公网发布只有现存的 `release.yml`（见 1.1） |

### 1.1 现状（动工前必须知道）

- `.github/workflows/release.yml` **现在就会**在推送 `v*` tag 时把 `artifact-api`、
  `artifact-worker` 镜像推到 `ghcr.io/<仓库>`（同时推可变的 `latest`），并创建
  GitHub Release。也就是说镜像的“公网发布”其实已经存在一条未受保护的通道。
  在本方案定稿之前**不要推送 `v*` tag**；是否先停用这个 workflow 需要单独裁决。
- SDK 两个 crate 的 `publish = ["kellnr"]` 明确禁止发到 crates.io（cargo 实测：
  `cargo publish --registry crates-io` 直接报 "cannot be published"）。
- 公网 runner 访问不了内网（kellnr、Harbor），所以内网目标永远只能由发布机上的
  本地脚本发布——这与 lmms 的双 registry 约定一致（`docs/releases/dual-registry-release.md`）。

### 1.2 目标

与平台约定对齐：**GitHub Actions 只发公网目标，触发器是 `v*` tag**。

| 制品 | 公网目标 | 备注 |
|---|---|---|
| `artifact-contract`、`cognivance-artifact-client` | crates.io | 顺序固定：先 contract 后 client |
| `artifact-api`、`artifact-worker` 镜像 | GHCR 或 Docker Hub（待裁决，见 1.5） | 固定标签，不推可变 `latest` |

### 1.3 前置条件（都是仓库之外的人工动作）

1. **crate 命名**。`artifact-client` / `artifact-contract` 在 crates.io 上要么已被占用、
   要么过于通用。建议改成 `smark-artifact-client` / `smark-artifact-contract`，同时保留
   `[lib] name`，调用方的 `use artifact_client::…` 不变。
   （2026-11-29 更新：client 已随更名 PR #27 定为 `cognivance-artifact-client`，未保留
   `[lib] name`，调用方写 `use cognivance_artifact_client::…`。`artifact-contract` 裁决
   **不改名**：两个 crate 已以旧名发布到 kellnr（`artifact-client@0.1.0` /
   `artifact-contract@0.1.0`，不可删除），已发布的 client 与调用方锁文件都依赖
   `artifact-contract`，而调用方不直接引用它——再改名只会在 kellnr 上多留一个孤儿。
   另：`cognivance-artifact-client` 尚未发布到 kellnr，调用方目前依赖的是旧名
   `artifact-client@0.1.0`，见 1.5 #5。）
   **这件事必须在第一次发布到 kellnr 之前定下来**：kellnr 上的 crate 名与版本发布后
   不可删除，内网调用方一旦依赖了旧名字就只能再发一个新名字。
2. **`publish` 字段**改为 `publish = ["kellnr", "crates-io"]`：两个目标都放行，其他
   registry 仍然禁止（cargo 实测：列表里可以用保留名 `crates-io`）。
3. **Secrets**：`CARGO_REGISTRY_TOKEN`（crates.io 令牌，cargo 会自动读取）；若选 Docker
   Hub 还需要 `DOCKER_USER_NAME` / `DOCKER_KEY`；GHCR 用内置的 `GITHUB_TOKEN`。
4. **GitHub Environment** `release-public`，配置 required reviewers 作为发布闸门。
5. 公网镜像仓库的 namespace 与可见性；核对 LICENSE（Apache-2.0）与 NOTICE。
6. 发布机要能拿到 tag 对应的 commit（内网访问 GitHub 需要代理）。

### 1.4 方案要点

- **触发与流水线**：创建 `v*` tag → `validate` → `publish-crates` → `publish-images` →
  `github-release`。checkout 必须是 tag 对应的 commit，并校验该 commit 在 `main` 的历史里；
  非 semver 的 `v*` tag 直接拒绝。PR 与手动 `workflow_dispatch` 只做 dry-run。
- **crates**：先 `artifact-contract` 再 `cognivance-artifact-client`，`cargo publish --locked`
  （不带 `--registry`，即 crates.io 默认源）；目标版本已存在视为成功（幂等）。
  发布前核对两个 crate 版本一致，且 workspace 依赖表里 contract 的版本等于即将发布的版本
  （`scripts/release.sh` 已有同样的校验，抽成共用逻辑）。
- **镜像**：`docker buildx` 多平台（至少 `linux/amd64`，`arm64` 视部署需要），标签为
  `X.Y.Z` 与 `sha-<12位>`；附带 provenance 与 SBOM 证明。不推 `latest`——它修正了
  现有 `release.yml` 的已知问题（可变 `latest`）。镜像 tag 不带 `v`，与内网及平台约定一致。
- **防呆**：发布 job 绑定 `release-public` Environment；任何一步失败都不得把剩余目标
  报成成功；内网与公网的版本对应关系在发布报告里人工登记（CI 感知不到内网状态）。
- **发布报告**：列出各制品在公网的目标地址与摘要（crate 版本号、镜像 digest）。

### 1.5 开放裁决

| # | 问题 | 建议 |
|---|---|---|
| 1 | 公网镜像仓库用 GHCR 还是 Docker Hub | GHCR：零额外凭证，且 `release.yml` 已在用；只有下游明确需要 Docker Hub 才换 |
| 2 | 现有 `release.yml` 是停用、还是并入新 workflow | 并入：新 workflow 就是它的加严版（Environment 闸门、固定标签、加 crates） |
| 3 | crate 公开名 | 内网已定：`cognivance-artifact-client` / `artifact-contract`（见 1.3 #1）；`artifact-contract` 在 crates.io 是否可用，动工时再核 |
| 4 | 是否公开仓库本身 | SDK 文档链接与 JWKS 等内部地址目前写在公开文档里，需要先确认可公开的范围 |
| 5 | SDK 新名与已发布旧名的衔接 | 待裁决：kellnr 与调用方仍在 `artifact-client@0.1.0`。迁移调用方并发 `cognivance-artifact-client`（旧名成为孤儿），或把 SDK 改回 `artifact-client`（放弃该 crate 的品牌统一） |

### 1.6 验收标准

- 推送一个测试 tag 后，`validate` 通过、两个 crate 以正确顺序出现在 crates.io，
  镜像以固定标签出现在所选公网仓库，GitHub Release 自动生成且带摘要。
- 同一个 tag 重跑流水线：全部步骤幂等，不产生第二个版本或第二个 digest 不同的固定标签。
- 没有 required reviewer 批准时，发布 job 不执行。
- 临时仓库里验证过：`publish = ["kellnr", "crates-io"]` 之外的多余 registry 仍被 cargo 拒绝。

### 1.7 实施步骤（估计）

1. 改名与 `publish` 字段（含 `sdk_has_no_internal_aipm_dependencies` 等静态测试的更新）。
2. 新增 `.github/workflows/release-public.yml`，停用或收编 `release.yml`。
3. 配置 Environment 与 Secrets；用一个预发布版本（如 `0.0.1-rc.1`）走通全流程。
4. 更新 README 的发布章节与本文档的状态。
