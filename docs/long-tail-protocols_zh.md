# 长尾协议路线图（G-21）：XCAP / Teams Direct Routing / IMS

本文件对应开源集成计划 G-21：`siphon` 边界能力中 **XCAP、Microsoft Teams Direct
Routing、IMS transfer/conference/queue** 目前零实现，优先级 P3，按业务需要分项实现。
本文记录已核实的现状、触发条件与实现边界，避免后续重复调研。

## 现状核对

- 代码库中 `xcap`、`direct routing`、`teams`、`ims transfer` 等关键字无实现；IMS 相关已有
  能力是认证/网络层：`TrunkConfig.auth_username`（独立 Digest 用户名，可带 IMS 私有标识与
  域名）、`network_profile`（为 IMS 单独指定 Contact/SDP 地址）、`register_extra_headers`
  与 `register_enabled` 注册任务，以及 `tests/proxy_e2e/test_cluster_*` 等正常路由路径。
- 转接/会议/队列已有通用能力：REFER 转接（含 transferee 角色、拒绝/恢复、transferor BYE）、
  IVR transfer、`ConferenceServer` 会议室混音、呼叫队列与 hold audio；缺的是 IMS 特定的
  承载控制/业务触发语义（例如 IMS 应用服务器触发的会话转移、集中式会议桥信令衔接）。
- 三项均不属于当前单机部署阻塞项；外部对端互通门禁（G-22）已有 SIP 互通向量与 scenario
  gates 保障，新增长尾协议时需要扩展对应门禁。

## 分项范围与实现触发条件

### XCAP（XML Configuration Access Protocol）

- **用途**：读写用户业务配置（资源列表、名片、个性化振铃、转接规则等），典型用于 IMS/NGN
  补充业务配置。
- **实现边界建议**：独立 HTTP/XCAP 模块（`src/xcap/`）+ 存储模型；认证复用 trunk/realm
  用户体系；文档格式按业务只实现需要的那几份 XSD（如 `resource-lists`、`rules`）。
- **触发条件**：有真实的 IMS/运营商对端要求或客户端需要修改补充业务配置时再实现；当前无需
  预留代码骨架。

### Microsoft Teams Direct Routing

- **用途**：企业 SIP 中继对接 Teams SBC（基于 SIP/TLS + sRTP，依赖证书域名、OPTIONS 保活
  与 Hosted Media 参数）。
- **已有可复用能力**：TLS 传输与证书、trunk 注册/OPTIONS 健康检查、SRTP/SDES 互通测试
  （`tests/proxy_flow/test_sdes_interop_e2e.rs`）、trunk 级 header passthrough 与 PAI 控制。
- **缺口**：Teams 特定的 503/SRTP 回落策略、证书 SAN/SNI 兼容、Teams 媒体旁路与 `m=` 协商
  细节、以及依赖站点/租户元数据的配置模型。
- **触发条件**：商务上确有 Teams 直连需求时实施；实现时优先作为 trunk 模板 + 参数/互操作
  测试向现有 SIP 栈补充，而非新增独立协议栈。

### IMS transfer / conference / queue

- **现状**：通用 transfer/conference/queue 已可用。IMS 差异主要在业务触发（3GPP
  ICS/MMTel 业务触发、会话转移语义）与 SDP/Contact 地址族选择。
- **已具备基础**：IMS profile 下的 Contact/SDP 地址选择与 Digest 私有标识（见
  `trunk_registrar.rs` 测试 `ims` 场景）、STIR/SHAKEN 与 SIPREC 元数据（G-14）。
- **触发条件**：对端明确按 3GPP 规范要求特定业务触发或增强转接/会议语义时，按单个业务流
  拆项实现并补对应 e2e。

## 结论

G-21 维持 `[待做]`（P3，按业务需要分项实现）；各项的实施步骤与验收方式见 `docs/remaining-todo-guide_zh.md` 第 9 项；本文作为调研与边界记录，不引入占位实现，
避免为未验证协议提前增加维护面与静态纪律负担。
