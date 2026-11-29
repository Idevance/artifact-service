# WP-AS-07 — Worker Attempt 全生命周期租约监督

> 状态：Merged to main（PR #19；merge commit `5b6581c0b3622c9dac1cce44f3d89214ed810465`）
> 实施基线：`main@718283c93b7946bb8f62b8abd33a9dc2fc3da94e`
> 目标：修复 WP-AS-FOUNDATION-01-R2 的 R2-P1-01。

## 1. 问题

WP-AS-06 的 `execute_job` 在 render future 完成后即 abort heartbeat task，而后续仍会执行：

1. file-service upload；
2. info + download + SHA-256 inspect；
3. finalize（当前 LMMS adapter 是 no-op）；
4. `commit_generation_output` 数据库单事务提交。

因此慢对象存储 I/O 可能耗尽 Attempt lease；提交函数会拒绝 stale Attempt，但有效工作可能失败并产生额外补偿/孤儿对象。取消和 deadline 信号也不再由 Worker heartbeat 及时观察。

## 2. 本次实现

- heartbeat 在 render 成功后保持运行，覆盖 upload、inspect、finalize 和 commit；
- 只有输出提交流程返回后才停止 heartbeat；
- render 确定性失败（Adapter error、非 UTF-8、SVG 安全拒绝）仍先停止 heartbeat，再走原有 fail/cancel 数据库裁决；
- DB commit 仍是成功/取消/失租的最终线性化点；不改变 Migration 或 Worker DB 权限。

## 3. 回归测试

新增 `e6_attempt_lease_is_renewed_during_slow_output_upload`：

- Attempt lease 配置为 3 秒；
- fake file-service upload 人为延迟 4 秒；
- 验证 upload 期间 heartbeat 仍续租；
- 断言 Job 最终 succeeded，且只存在一个 Output。

该测试针对原实现应暴露 render 后 heartbeat 被 abort 的失租问题。

## 4. 明确未解决的边界

- 当前取消请求在对象存储 I/O 期间会被 heartbeat 发现，但 Worker 需等当前 HTTP 请求返回后才能到达 commit/收尾路径；单次请求超时仍是取消响应上界。由于 upload 请求可能在客户端取消后已被服务端接收，不能盲目 drop future 而丢失 object_id；要做到可中断且无孤儿，需要 LMMS 支持幂等上传/临时对象 finalize 协议。
- ART-03B-03 的容器/OS 隔离、独立监督器与 DeathConfirmed 仍未实现。
- 不修改 Worker 并发策略、资源配额或 SVG sanitizer。

## 5. 验收结果

- CI run #222：fmt、clippy、workspace tests（PostgreSQL 16）、release API/Worker binary builds、migration hash guard、Docker images 与 Compose 全部成功；
- e6 在 PostgreSQL 16 + fake file-service 4 秒上传延迟下通过（lease 3 秒）；
- PR #19 已合并，main merge commit：`5b6581c0b3622c9dac1cce44f3d89214ed810465`；
- 本 WP 只修复租约监督范围，不构成 Worker 生产启用批准。
