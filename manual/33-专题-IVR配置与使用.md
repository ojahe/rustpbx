# 33 · 专题：IVR 配置与使用（语音菜单 / 步模式）

> 阅读对象：运维、实施、二开对接人员；业务管理员可重点看 33.1 与 33.3。
> **零基础说明**：IVR（Interactive Voice Response）就是「请按 1 转销售，请按 2 转售后」的自动语音菜单。
> 当来电进入 IVR，RustPBX 播放提示音、收集按键（DTMF）或语音，再决定转接分机、进队列、留言或挂断。

---

## 33.1 RustPBX 里 IVR 的两种模式

| 模式 | 怎么配置 | 适合谁 |
|---|---|---|
| **树模式**（拖拽式菜单编辑） | IVR Editor 中拖节点配置菜单与播放文件 | 业务管理员，菜单固定、改动少 |
| **步模式（Step，外部 Provider）** | 配一个外部 HTTP 服务，RustPBX 每一步把通话事件 POST 给它，由它返回 `ActionNode` | 需要查 CRM、查订单、动态菜单、与业务系统联动 |

两种模式统一使用 TOML 配置文件；路由层 Target Type 选 **IVR**，指向对应项目即可。

---

## 33.2 步模式协议：4 个 HTTP 端点

```text
来电进入 IVR
   │
   ├─ POST {url}/start  → 会话通知（不等响应，仅告知新会话开始）
   ├─ POST {url}        → 每个步骤：带 ProviderContext，必须返回 ActionNode
   ├─ POST {url}/fail   → 节点失败恢复：返回兜底 ActionNode
   └─ POST {url}/end    → 会话清理（不等响应）
```

### 请求体 `ProviderContext` 示例

```json
{
  "session_id": "call_abc123",
  "caller": "1001",
  "callee": "2000",
  "direction": "inbound",
  "tenant_id": null,
  "ivr_id": "proj_42",
  "variables": { "user_phone": "13800138000" },
  "event": { "type": "dtmf", "digit": "1" }
}
```

**`event.type` 常见取值**：`session_start`（全流程严格只发一次）、`dtmf`、`dtmf_timeout`、`audio_complete`、`api_response`、`phone_collected`、`recording_complete`、`input_voice`、`error`、`resume`（`voip_bridge` 挂起后的续接）。

### 响应体 `ActionNode`（分终结与非终结两类）

**终结动作**（执行后退出 IVR）

| `type` | 用途 | 必填 | 可选 | 备注 |
|---|---|---|---|---|
| `transfer` | 盲转到 SIP URI、分机或另一个 IVR | `target: string` | `params`、`return_to_ivr` | `target="ivr:xxx"` 时 `params` 作为会话变量传入；`return_to_ivr` 指定 B 腿挂断后返回哪个 IVR |
| `queue` | 送主叫进 ACD 队列 | `target: string` | `return_to_ivr` | 设 `return_to_ivr` 后，无人接听或坐席挂断可返回该 IVR |
| `voicemail` | 转到语音信箱 | `target: string` | — | 通话离开 IVR |
| `hangup` | 终止通话 | — | `prompt` | 设 `prompt` 时先播再挂 |
| `play_and_hangup` | 播公告后按 SIP 码挂断 | — | `prompt`、`code` | `code` 如 486 忙、404 未找到 |
| `jump_ivr` | 跳到另一个命名 IVR 路由点 | `route_point: string` | `params` | 等价于 `target="ivr:{route_point}"` 的 `transfer` |
| `route_to_agent` | 按技能路由到人工坐席 | `target: string` | `skill_group_id`、`key_id`、`channel_code` | 使用呼叫中心路由引擎 |
| `voip_bridge` | 将音频以原始 PCM16 桥接到外部 WebSocket | `create_room_uri: string` | `headers`、`timeout_ms` | 返回后通过 `resume` 事件续接 |

**非终结动作**（执行后等下一事件，再调 Provider）

| `type` | 用途 | 必填 | 可选 | 下一事件 |
|---|---|---|---|---|
| `prompt` | 播音频或 TTS | — | `file`、`tts_text`、`tts_voice`、`interruptible`（默认 false）、`record_name_list` | `audio_complete` |
| `dtmf_menu` | 播欢迎语并等按键，可按 `entries` 本地解析 | — | `greeting`、`greeting_text`、`entries`、`timeout_ms`（5000）、`max_retries`（3）、`timeout_action`、`invalid_action` | `dtmf` / `dtmf_timeout` / 终结动作 |
| `collect_dtmf` | 收集固定位数数字 | — | `min_digits`（3）、`max_digits`（4）、`timeout_ms`（5000）、`terminator`（如 `#`）、`prompt` | `dtmf` / `dtmf_timeout`，结果存 `dtmf_input` |
| `input_phone` | 收集电话号码（默认 11 位） | — | `prompt`、`min_digits`、`max_digits` | `phone_collected`，结果存 `phone_number` |
| `input_voice` | ASR 语音输入 | `scene: string` | `timeout_ms`（5000） | `input_voice`；ASR 不可用时转为 `error` |
| `api` | 调外部 HTTP API | `url: string` | `method`（GET）、`headers`、`variables`、`timeout`（10 秒）、`get_dynamic_tree` | `api_response`，响应体在 `api_response.body` |
| `torecord` | 采集录音/语音留言 | — | `prompt`、`beep`（false）、`max_duration_secs` | `recording_complete`，存 `recordings/{session_id}/{timestamp}.wav` |
| `record_start` | 启动通话中录音片段（不等待） | — | `segment_type`/`type_id`（默认 `ivr`）、`id`、`beep`、`max_duration_secs` | 立即请求 Provider（`recording_started`），无需 `[recording].enabled` |
| `record_stop` | 停止录音片段 | — | `reason` | 立即请求 Provider（`recording_stopped`）；建议在 `transfer`/REFER 前调用 |

### `next` 串联：减少 HTTP 往返

```json
{
  "type": "prompt", "file": "hello.wav", "interruptible": true,
  "step_id": "welcome", "step_name": "欢迎语",
  "extra": { "tenantId": "didi", "callPath": "F_11,F" },
  "next": {
    "type": "dtmf_menu", "greeting": "menu.wav", "timeout_ms": 5000,
    "entries": {
      "1": { "type": "transfer", "target": "2001" },
      "2": { "type": "queue", "target": "support" }
    }
  }
}
```

### 在 IVR 之间传数据

`transfer`（`target="ivr:other_ivr"`）与 `jump_ivr` 都支持 `params`，经 URL 编码附加到目标 URI（如 `ivr:other_ivr?order_id=123`），目标 IVR 会合并进会话变量，可用于 `$var$` 替换并出现在 `ProviderContext.variables` 中。

### DTMF 本地解析与提前输入过滤

`dtmf_menu.entries` 非空时按键在 PBX 本地解析，不必每次都回调 Provider：

```text
按键 → 命中 entries? ──是──► 立即执行映射的 ActionNode
        │否
        ├─ 有 invalid_action? → 播放并重试；重试耗尽执行 invalid_action
        └─ 无 invalid_action? → 以 dtmf_menu_invalid 事件转给 Provider
```

**提前输入过滤**（防止播报期间乱按键打乱流程）：

| IVR 状态 | DTMF 行为 |
|---|---|
| 播放不可打断 `prompt` | 忽略，静默丢弃 |
| 播放可打断 `prompt` | 打断并转给 Provider |
| 播放 `dtmf_menu` 欢迎语 | 按 `entries` 本地解析（打断输入） |
| `dtmf_menu` 等待按键 | 本地解析或转给 Provider |
| `collect_dtmf` / `input_phone` | 由数字收集器消费 |
| 任意终结动作 | 忽略 |

> 想让 Provider 收到所有按键，前一步请用 `dtmf_menu` 或 `collect_dtmf`，不要用普通 `prompt`；推荐用 `next` 把 `prompt` 与 `collect_dtmf` 串联。

---

## 33.3 IVR Editor 操作步骤（树模式 / 步模式）

1. **创建项目**：IVR Editor → **New Project** → 填 `Name`（如 `support_ivr`）、`Mode` 选 `Step (external provider)` 或树模式 → **Create**。
2. **编辑 Provider**（步模式）：填写 `Provider URL`、`Headers`（如 `Authorization: Bearer ...`）、重试参数：

| 参数 | 默认 | 说明 |
|---|---|---|
| `Max Retries` | 3 | Provider 失败最大重试次数 |
| `Delay (ms)` | 1000 | 重试间隔 |
| `Timeout (s)` | 10 | 单次请求超时 |

重试全部失败自动播 `sounds/error.wav` → 挂断。

3. **配置路由**：Routing → 新建/编辑规则 → **Target Type** 选 **IVR** → 选项目 → 保存。路由层自动创建 `StepIvrApp`，注入 `IvrTraceCollector`、`TtsService`、`RwiGateway`。
4. **发布**：点 **Publish**，生成 `config/ivr/{name}.toml`，更新 `published_data` 与版本号，并热更新路由：

```toml
[ivr]
name = "support_ivr"
mode = "step"

[ivr.provider]
url = "https://provider.example.com/ivr/step"
max_retries = 3
retry_delay_ms = 1000
timeout_secs = 10
# resume_event_mode = "resume"  # 或 "session_start"（兼容旧端点）

[ivr.provider.headers]
Authorization = "Bearer token123"
```

5. **调试**：IVR Editor 的 Debug 页面提供 DTMF Keypad、IVR 项目选择、Trace 条目与 RWI 实时推送；可逐条查看每步请求 `ProviderContext` 与返回 `ActionNode`。

---

## 33.4 无依赖示例：本地 Python Provider

```bash
python3 examples/unified_ivr_provider.py 8080

curl -X POST http://localhost:8080/ivr/step \
  -H 'Content-Type: application/json' \
  -d '{"session_id":"call_001","caller":"1001","callee":"2000","event":{"type":"session_start"}}'
```

在 IVR Editor 的 Provider URL 填 `http://127.0.0.1:8080/ivr/step`，发布后拨叫命中该 IVR 路由的号码即可体验「欢迎语 → 按键菜单 → 转接」。

---

## 33.5 变量替换、错误处理与回退

- **预定义变量**：`ProviderContext.variables` 中可含主叫、被叫、租户、以及 `transfer`/`jump_ivr` 传入的 `params`；播报文本支持 `$var$` 替换（详见 `docs/ivr_step_protocol_zh.md` §7）。
- **`/fail` 端点**：节点失败恢复，应返回可安全兜底的 `ActionNode`（如播放错误提示后 `transfer` 到人工或 `hangup`）。
- **会话级 IVR 回退**：`[proxy.ivr_fallback]` 可配规则，当外部 Provider 不可用时自动切换备用 IVR（`config.toml.example` 第 509 行附近）。
- **TTS 音频回退**：TTS 不可用时使用预录提示音。
- **resume 事件模式**：`voip_bridge` 返回且无缓冲按键时，默认发 `{"type":"resume",...}`；若旧端点不接受，会自动降级为 `session_start`，也可显式设 `resume_event_mode = "session_start"`。

---

## 33.6 IVR 故障排查

| 现象 | 排查方向 |
|---|---|
| 来电进 IVR 后直接挂断 | Provider URL 不可达或重试耗尽；查 `config/ivr/*.toml`、Provider 日志、Debug Trace |
| 欢迎语播完按键没反应 | 前一步是否为不可打断 `prompt`？改用 `dtmf_menu` 或 `collect_dtmf`，参见 33.2 的过滤表 |
| 按键 1 无效、总是重播 | `entries` 未包含 `"1"` 且未设 `invalid_action`，事件以 `dtmf_menu_invalid` 发给了 Provider |
| 转接后 B 腿挂断没有回到 IVR | 未在 `transfer`/`queue` 中设置 `return_to_ivr` |
| 两个 IVR 之间数据丢了 | `transfer`/`jump_ivr` 未传 `params`，或目标 IVR 未声明读取该变量 |
| TTS 播报无声 | 检查 TTS 配置与回退音频文件 `sounds/error.wav` 等是否存在 |
| 发布后未生效 | 确认已点 **Publish** 并触发路由热更新；必要时 `POST /ami/v1/reload/routes` |

> 与队列联动见 [34-专题-呼叫中心配置与使用.md](34-专题-呼叫中心配置与使用.md)；用 HTTP 接口动态返回 IVR 目标见 [40-二开对接指南.md](40-二开对接指南.md) 的 HTTP Router 章节。
