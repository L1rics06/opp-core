<!-- 请勿在描述、测试数据或截图中包含令牌（core.token）、密钥或其他个人数据。 -->

## 概述

## 变更类型

- [ ] 新功能
- [ ] Bug 修复
- [ ] 重构
- [ ] 文档
- [ ] 测试

## 关联 Issue

<!-- 如关联已有问题，请填写 Closes #123。 -->

## 兼容性

<!-- 请填写已测试、未测试或不适用，并说明模拟测试与实机验证的范围。 -->

| 环境 | Stable | lazer |
| --- | --- | --- |
| Windows | | |
| Linux | | |

## 验证

- [ ] 测试：新增/变更逻辑有测试覆盖，`cargo test --workspace --all-features` 通过
- [ ] 编译：`cargo test -p opp-core` 在不启用 `server` feature 时通过
- [ ] 静态检查：`cargo fmt --all -- --check` 与 `cargo clippy --workspace --all-targets --all-features -- -D warnings` 干净
- [ ] 双平台：CI 在 Windows 与 Linux 均绿色（平台条件代码两侧均有定义）

## 自检

- [ ] 业务逻辑在 service 层，handler 只是薄封装（约定见 docs/architecture.md）
- [ ] 未提交密钥、令牌或个人数据
- [ ] 文档与注释未承诺未实现的功能
