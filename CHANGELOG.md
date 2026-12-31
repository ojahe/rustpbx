# Changelog

本文件记录 **RustPBX 增强发行版** 的版本沿革。版权、上游来源与再创作声明见 [NOTICE](NOTICE)，许可全文见 [LICENSE](LICENSE)。

## [1.0.0] - 2026-12-31

基于 RustPBX v0.5.2 深度二次开发的增强发行版正式版。

### 版本关系（重要）

| 项目 | 值 |
|---|---|
| 发行版版本 | `1.0.0`（独立版本线，由本发行版维护者自行发布） |
| 上游项目 | RustPBX（[GitHub](https://github.com/restsend/rustpbx) / [AtomGit](https://atomgit.com/restsend/rustpbx)） |
| fork 基点 | 上游 `v0.5.2`（commit `abbc835`） |
| 上游许可 | MIT，`Copyright (c) 2025 Restsend` |
| 本发行版许可 | MIT（保留上游版权与许可全文，新增内容版权归本发行版贡献者） |

> `1.0.0` 表示**本发行版**的正式发布与 API 稳定承诺，**不表示**与上游 RustPBX 的 1.0.0 兼容或同步。与上游的功能差异以本文件与 `manual/` 为准。
> `README.md` 中出现的 `docker.cnb.cool/miuda.ai/rustpbx:cc-0.5.2` 是**上游官方镜像 tag**，保留原值以保证命令可用；本发行版如自行构建镜像，应使用自己的镜像名与 tag。

### 相对上游 v0.5.2 的主要增量

- **代码与测试**：本地在两个功能提交（`44afa01` 生产加固 / 集群故障转移 / SIPREC / TLS 重载 / 演练套件，`efa3bf2` 状态同步与无用导入清理）之上，继续完成生产模式加固、STIR/SHAKEN 吊销检查（CRL/OCSP）、租户自助注册与审核、控制台租户管理页面与模型等改动；工作区累计约 `+21,136 / -10,837` 行（267 个已暂存文件，其中 Rust 约 `+20,098 / -10,609` 行，另有未暂存与新增文件）。
- **中文文档体系**：`manual/` 下 20 个文件、约 5,019 行，按「最终用户 / 搭建运维 / 开发（二开对接 + 平台内核）」分册，含 PBX/SIP 零基础入门、功能架构、常用功能、搭建配置、外呼 / AI 外呼 / 话术 / IVR / 呼叫中心 / 租户计费 / 预算 / 其他专题、二开对接、技术架构与源码开发、API 速查、上线验收清单、术语表与 FAQ；单卷底稿 `manual/RustPBX完整教程_zh.md` 一并保留。
- **实测截图**：`docs/screenshots/live-login.png` 等真实控制台界面引用，均已校验路径有效。

### 许可与合规

- `LICENSE` 原样保留上游 MIT 全文与版权行；新增 [NOTICE](NOTICE) 说明再创作归属，新增本文件说明版本沿革。
- 上游名称与商标归原权利人，本发行版不构成官方背书；对外分发须同时附带 `LICENSE` 与 `NOTICE`。
- 商业 addon（Commerce / Wholesale / Contact Center）不在本代码树内，属独立商业授权产品。

### 已知边界与发布前门禁

- 版本号已同步至根 crate 与 14 个 workspace crate、`Cargo.lock`、`docs/api/openapi.json`、`scripts/generate_openapi.py` 与 `manual/` 文档口径。
- 对外正式发布前，按 [manual/51-上线发布与验收清单.md](manual/51-上线发布与验收清单.md) 完成构建、回归、默认口令更换、公网暴露面收紧与备份演练。
- 上游历史文档（`docs/` 下的分析报告、历史测试报告与性能基线）保留原始 `0.5.2` 字样，作为当时测试记录，不改写历史事实。

[1.0.0]: https://github.com/restsend/rustpbx
