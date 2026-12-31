use crate::error::{ApiError, ApiResult};
use serde_json::{Map, Value, json};

fn node_config<T: serde::de::DeserializeOwned>(
    object: &Map<String, Value>,
    id: &str,
    node_type: &str,
) -> ApiResult<T> {
    let value = object
        .get(node_type)
        .ok_or_else(|| ApiError::BadRequest(format!("{node_type} flow node `{id}` is missing config")))?;
    serde_json::from_value(value.clone())
        .map_err(|e| ApiError::BadRequest(format!("{node_type} flow node `{id}`: {e}")))
}

/// Compile a tenant's script + flow design JSON into the `app_params` object
/// consumed by RustPBX's existing `realtime` call app.
///
/// Credentials and endpoint URLs are configuration assets: they are never
/// accepted from tenant data.
pub fn compile(
    script_content_json: &str,
    flow_content_json: &str,
    vars: &Value,
) -> ApiResult<Value> {
    let script: Value = serde_json::from_str(script_content_json)
        .map_err(|e| ApiError::Internal(format!("invalid script version JSON: {e}")))?;
    let flow: Value = serde_json::from_str(flow_content_json)
        .map_err(|e| ApiError::Internal(format!("invalid flow version JSON: {e}")))?;

    // Only the realtime engine is implemented in v1. A missing or unsupported
    // engine is rejected explicitly instead of silently compiling it as
    // realtime.
    let engine = flow
        .get("engine")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::BadRequest("flow engine is missing".to_string()))?;
    if engine != "realtime" {
        return Err(ApiError::BadRequest(format!(
            "unsupported flow engine `{engine}`; only `realtime` is supported"
        )));
    }

    if !vars.is_object() {
        return Err(ApiError::BadRequest(
            "target vars must be an object".to_string(),
        ));
    }
    let variables = vars.as_object().expect("checked above");

    let sections = script.get("sections").cloned().unwrap_or_else(|| json!({}));
    let rendered_sections = render_value(&sections, variables)?;
    let section_lines = rendered_sections
        .as_object()
        .map(|map| flatten_sections(map))
        .unwrap_or_default();

    let template = flow
        .get("instructions_template")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let rendered_template = render_str(template, variables)?;
    let node_instructions = compile_nodes(&flow, variables)?;
    let mut parts: Vec<String> = Vec::new();
    if !rendered_template.trim().is_empty() {
        parts.push(rendered_template);
    }
    if !section_lines.trim().is_empty() {
        parts.push(section_lines);
    }
    if let Some(node_instructions) = node_instructions {
        parts.push(node_instructions);
    }
    let instructions = parts.join("\n");

    let preset = flow
        .get("preset")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::BadRequest("flow preset is missing".to_string()))?;
    if preset.trim().is_empty() {
        return Err(ApiError::BadRequest("flow preset is empty".to_string()));
    }

    let overrides = flow
        .get("overrides")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if overrides.contains_key("api_key") || overrides.contains_key("url") {
        return Err(ApiError::BadRequest(
            "flow overrides must not contain api_key or url".to_string(),
        ));
    }

    let mut params = Map::new();
    params.insert("preset".to_string(), Value::String(preset.to_string()));
    params.insert("instructions".to_string(), Value::String(instructions));
    for (key, value) in overrides {
        let value = match value {
            Value::String(_) => value,
            Value::Bool(flag) => Value::String(flag.to_string()),
            Value::Number(number) => Value::String(number.to_string()),
            _ => {
                return Err(ApiError::BadRequest(format!(
                    "flow override `{key}` must be a string, bool, or number"
                )));
            }
        };
        params.insert(key, value);
    }
    params
        .entry("hangup_on_disconnect".to_string())
        .or_insert_with(|| Value::String("true".to_string()));

    Ok(Value::Object(params))
}

/// Compile `nodes[]` + `global_exit` into a single stage-driven prompt. The
/// realtime model advances stages by following the explicit transition
/// instructions; `global_exit` rules apply from every stage.
fn compile_nodes(flow: &Value, vars: &Map<String, Value>) -> ApiResult<Option<String>> {
    let Some(nodes) = flow.get("nodes") else {
        return Ok(None);
    };
    let nodes = nodes
        .as_array()
        .filter(|nodes| !nodes.is_empty())
        .ok_or_else(|| ApiError::BadRequest("flow nodes must be a non-empty array".to_string()))?;
    let start = flow
        .get("start")
        .and_then(Value::as_str)
        .or_else(|| {
            nodes
                .first()
                .and_then(|node| node.get("id"))
                .and_then(Value::as_str)
        })
        .ok_or_else(|| ApiError::BadRequest("flow nodes require a start node".to_string()))?;

    let mut lines = vec![format!(
        "【节点式流程】从节点 `{start}` 开始，按以下节点依次推进："
    )];
    for node in nodes {
        let object = node
            .as_object()
            .ok_or_else(|| ApiError::BadRequest("flow node must be an object".to_string()))?;
        let id = object
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::BadRequest("flow node.id is required".to_string()))?;
        let node_type = object
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("stage");
        if node_type == "handoff" {
            let target = object
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let message = ["message", "prompt", "instructions", "text"]
                .into_iter()
                .find_map(|key| object.get(key).and_then(Value::as_str))
                .filter(|text| !text.trim().is_empty())
                .unwrap_or("正在为您转接人工坐席，请稍候。");
            lines.push(format!(
                "节点 `{id}`（转人工）：进入本节点时立即转接人工，目标 `{}`，播报：{}",
                render_str(target, vars)?,
                render_str(message, vars)?
            ));
        } else if node_type == "schedule" {
            let schedule: crate::models::FlowSchedule = serde_json::from_value(
                object.get("schedule").cloned().unwrap_or(Value::Null),
            )
            .map_err(|e| ApiError::BadRequest(format!("schedule flow node `{id}`: {e}")))?;
            let open_next = object
                .get("open_next")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let closed_next = object
                .get("closed_next")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if let Some(message) = object
                .get("message")
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
            {
                render_str(message, vars)?;
            }
            lines.push(format!(
                "节点 `{id}`（时间/节假日路由）：营业时段进入节点 `{open_next}`，非营业时段（含节假日/非营业日）进入节点 `{closed_next}`"
            ));
            if let Some(message) = object
                .get("message")
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
            {
                lines.push(format!("  - 播报：{}", render_str(message, vars)?));
            }
            // Keep the rendered summary parseable for operators: the rule
            // itself is evaluated at call time against the server clock.
            let days = schedule
                .days_of_week
                .as_ref()
                .map(|days| {
                    days.iter()
                        .map(u8::to_string)
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_else(|| "1,2,3,4,5,6,7".to_string());
            let windows = schedule
                .open_windows
                .iter()
                .map(|window| format!("{:02}:{:02}-{:02}:{:02}", window.start_minute / 60, window.start_minute % 60, window.end_minute / 60, window.end_minute % 60))
                .collect::<Vec<_>>()
                .join("; ");
            let holidays = if schedule.holidays.is_empty() {
                "无".to_string()
            } else {
                schedule.holidays.join(", ")
            };
            lines.push(format!(
                "  - 规则：UTC{:+.2} 时区，星期 {days}，营业时段 {windows}，节假日 {holidays}",
                f64::from(schedule.utc_offset_minutes) / 60.0
            ));
        } else if node_type == "ivr_menu" {
            let config: crate::models::FlowIvrMenu = node_config(object, id, "ivr_menu")?;
            lines.push(format!(
                "节点 `{id}`（IVR 按键菜单）：播报：{}；等待 {} 秒，最多重试 {} 次",
                render_str(&config.prompt, vars)?,
                config.timeout_secs(),
                config.max_retries()
            ));
            for (key, target) in &config.options {
                lines.push(format!("  - 按键 `{key}` 进入节点 `{target}`"));
            }
            if let Some(target) = &config.invalid_next {
                lines.push(format!("  - 无效按键进入节点 `{target}`"));
            }
            if let Some(target) = &config.timeout_next {
                lines.push(format!("  - 超时进入节点 `{target}`"));
            }
        } else if node_type == "queue" {
            let config: crate::models::FlowQueue = node_config(object, id, "queue")?;
            let next = object
                .get("next")
                .and_then(Value::as_str)
                .unwrap_or_default();
            lines.push(format!(
                "节点 `{id}`（排队）：进入队列 `{}`（优先级 {}，最长等待 {} 秒，保持音乐{}）；等待超时进入节点 `{next}`",
                render_str(&config.name, vars)?,
                config.priority(),
                config.max_wait_secs(),
                if config.music_on_hold() { "开启" } else { "关闭" }
            ));
        } else if node_type == "ring_group" {
            let config: crate::models::FlowRingGroup = node_config(object, id, "ring_group")?;
            let next = object
                .get("next")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let members = if config.members.is_empty() {
                String::new()
            } else {
                format!("，成员 {}", config.members.join("、"))
            };
            lines.push(format!(
                "节点 `{id}`（振铃组）：振铃组 `{}`（策略 {}，单次振铃 {} 秒{members}）；无人接听进入节点 `{next}`",
                render_str(&config.group, vars)?,
                config.strategy().as_str(),
                config.ring_timeout_secs()
            ));
        } else if node_type == "pickup" {
            let config: crate::models::FlowPickup = node_config(object, id, "pickup")?;
            let next = object
                .get("next")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let scope = match (&config.target, &config.group) {
                (Some(target), _) if !target.trim().is_empty() => {
                    format!("目标 `{}`", render_str(target, vars)?)
                }
                (_, Some(group)) => format!("组 `{}`", render_str(group, vars)?),
                _ => String::new(),
            };
            lines.push(format!(
                "节点 `{id}`（代接）：{scope}，超时 {} 秒；无可代接呼叫时进入节点 `{next}`",
                config.timeout_secs()
            ));
        } else if node_type == "voicemail" {
            let config: crate::models::FlowVoicemail = node_config(object, id, "voicemail")?;
            let greeting = match &config.greeting {
                Some(greeting) => format!("，问候语：{}", render_str(greeting, vars)?),
                None => String::new(),
            };
            lines.push(format!(
                "节点 `{id}`（语音信箱）：留言信箱 `{}`，最长 {} 秒，邮件通知{}{greeting}",
                render_str(&config.mailbox, vars)?,
                config.max_secs(),
                if config.email_notify() { "开启" } else { "关闭" }
            ));
        } else if node_type == "park" {
            let config: crate::models::FlowPark = node_config(object, id, "park")?;
            let slot = match &config.slot {
                Some(slot) => format!("`{}`", render_str(slot, vars)?),
                None => "自动分配".to_string(),
            };
            lines.push(format!(
                "节点 `{id}`（呼叫驻留）：驻留槽位 {slot}，超时 {} 秒，保持音乐{}；驻留后挂断当前腿",
                config.timeout_secs(),
                if config.music_on_hold() { "开启" } else { "关闭" }
            ));
        } else if node_type == "record" {
            let config: crate::models::FlowRecord = node_config(object, id, "record")?;
            lines.push(format!(
                "节点 `{id}`（录音）：开始录音，格式 {}，最长 {} 秒，提示音{}",
                config.format().as_str(),
                config.max_secs(),
                if config.beep() { "开启" } else { "关闭" }
            ));
        } else if node_type == "webhook" {
            let config: crate::models::FlowWebhook = node_config(object, id, "webhook")?;
            let next = object.get("next").and_then(Value::as_str);
            let success = config
                .on_success
                .as_deref()
                .or(next)
                .map(|target| format!("进入节点 `{target}`"))
                .unwrap_or_else(|| "继续后续节点".to_string());
            let failure = config
                .on_failure
                .as_deref()
                .map(|target| format!("进入节点 `{target}`"))
                .unwrap_or_else(|| "结束流程".to_string());
            let payload = match &config.payload_template {
                Some(template) => format!("，载荷模板：{}", render_str(template, vars)?),
                None => String::new(),
            };
            lines.push(format!(
                "节点 `{id}`（外部回调）：调用已配置集成 `{}`（{}，超时 {} 秒，携带转写{}）{payload}；成功{success}，失败{failure}",
                render_str(&config.integration, vars)?,
                config.method().as_str(),
                config.timeout_secs(),
                if config.include_transcript() { "开启" } else { "关闭" }
            ));
        } else if node_type == "goto" {
            let target = object
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or_default();
            lines.push(format!(
                "节点 `{id}`（跳转）：立即跳转到节点 `{}`",
                render_str(target, vars)?
            ));
        } else {
            let prompt = ["prompt", "instructions", "text"]
                .into_iter()
                .find_map(|key| object.get(key).and_then(Value::as_str))
                .unwrap_or_default();
            lines.push(format!("节点 `{id}`：{}", render_str(prompt, vars)?));
        }
        if node_type != "schedule" && node_type != "goto" {
            if let Some(transitions) = object.get("transitions").and_then(Value::as_object) {
                for (intent, target) in transitions {
                    let target = target.as_str().unwrap_or_default();
                    lines.push(format!("  - 识别到意图 `{intent}` 时进入节点 `{target}`"));
                }
            }
            if !matches!(node_type, "queue" | "ring_group" | "pickup" | "webhook")
                && let Some(next) = object.get("next").and_then(Value::as_str)
            {
                lines.push(format!("  - 本节点完成后进入节点 `{next}`"));
            }
            if object.get("end").and_then(Value::as_bool) == Some(true) {
                lines.push("  - 本节点结束后挂断通话".to_string());
            }
        }
    }
    if let Some(global_exit) = flow.get("global_exit").filter(|value| !value.is_null()) {
        let (prompt, intent_rules) = match global_exit {
            Value::String(text) => (text.as_str(), None),
            Value::Object(object) => {
                let prompt = ["prompt", "instructions", "text"]
                    .into_iter()
                    .find_map(|key| object.get(key).and_then(Value::as_str))
                    .unwrap_or_default();
                (prompt, object.get("on_intent").and_then(Value::as_object))
            }
            _ => ("", None),
        };
        lines.push(format!(
            "全局退出：{}（任意节点满足即立即结束通话）。",
            render_str(prompt, vars)?
        ));
        if let Some(rules) = intent_rules {
            for (intent, message) in rules {
                let message = message.as_str().unwrap_or_default();
                lines.push(format!(
                    "  - 若识别到 `{intent}`：{}",
                    render_str(message, vars)?
                ));
            }
        }
    }
    Ok(Some(lines.join("\n")))
}

/// Follow `goto` chains from `current`, appending each jumped-to node id to
/// `visited`. Returns the first non-`goto` node id.
fn follow_gotos(
    nodes: &[Value],
    variables: &Map<String, Value>,
    mut current: String,
    visited: &mut Vec<String>,
) -> ApiResult<String> {
    for _ in 0..=nodes.len() {
        let Some(node) = nodes
            .iter()
            .find(|node| node.get("id").and_then(Value::as_str) == Some(current.as_str()))
        else {
            return Ok(current);
        };
        if node.get("type").and_then(Value::as_str) != Some("goto") {
            return Ok(current);
        }
        let target = node
            .get("target")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ApiError::BadRequest(format!("goto node `{current}` is missing target"))
            })?;
        render_str(target, variables)?;
        current = target.to_string();
        visited.push(current.clone());
    }
    Err(ApiError::BadRequest(
        "flow goto cycle detected during simulation".to_string(),
    ))
}

/// Deterministically simulate node transitions for a flow version. Returns
/// the visited node ids in order; `"global_exit"` is appended when a global
/// exit intent fires.
pub fn simulate_flow(
    flow_content_json: &str,
    vars: &Value,
    intents: &[String],
) -> ApiResult<Vec<String>> {
    simulate_flow_at(flow_content_json, vars, intents, None)
}

/// Like [`simulate_flow`], with an optional simulated Unix clock (milliseconds)
/// used by `schedule` nodes. `None` uses the current system clock.
pub fn simulate_flow_at(
    flow_content_json: &str,
    vars: &Value,
    intents: &[String],
    simulated_now_ms: Option<i64>,
) -> ApiResult<Vec<String>> {
    let flow: Value = serde_json::from_str(flow_content_json)
        .map_err(|e| ApiError::Internal(format!("invalid flow version JSON: {e}")))?;
    let variables = vars
        .as_object()
        .ok_or_else(|| ApiError::BadRequest("simulation vars must be an object".to_string()))?;
    let nodes = flow
        .get("nodes")
        .and_then(Value::as_array)
        .filter(|nodes| !nodes.is_empty())
        .ok_or_else(|| ApiError::BadRequest("flow has no nodes to simulate".to_string()))?;
    let start = flow
        .get("start")
        .and_then(Value::as_str)
        .or_else(|| {
            nodes
                .first()
                .and_then(|node| node.get("id"))
                .and_then(Value::as_str)
        })
        .ok_or_else(|| ApiError::BadRequest("flow nodes require a start node".to_string()))?;
    let global_intents = flow
        .get("global_exit")
        .and_then(|exit| exit.get("on_intent"))
        .and_then(Value::as_object);
    let now_ms = simulated_now_ms.unwrap_or_else(crate::models::now_ms);
    let mut visited = vec![start.to_string()];
    let mut current = follow_gotos(nodes, variables, start.to_string(), &mut visited)?;
    for intent in intents {
        if global_intents.is_some_and(|rules| rules.contains_key(intent)) {
            visited.push("global_exit".to_string());
            break;
        }
        current = follow_gotos(nodes, variables, current, &mut visited)?;
        let Some(node) = nodes
            .iter()
            .find(|node| node.get("id").and_then(Value::as_str) == Some(current.as_str()))
        else {
            break;
        };
        let object = node
            .as_object()
            .ok_or_else(|| ApiError::BadRequest("flow node must be an object".to_string()))?;
        let node_type = object
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("stage");
        match node_type {
            "schedule" => {
                let schedule: crate::models::FlowSchedule = node_config(object, &current, "schedule")?;
                for key in ["message", "prompt", "instructions", "text"] {
                    if let Some(text) = object.get(key).and_then(Value::as_str) {
                        render_str(text, variables)?;
                    }
                }
                let branch = if schedule.is_open(now_ms) {
                    "open_next"
                } else {
                    "closed_next"
                };
                let target = object
                    .get(branch)
                    .and_then(Value::as_str)
                    .filter(|target| !target.is_empty())
                    .ok_or_else(|| {
                        ApiError::BadRequest(format!(
                            "schedule node `{current}` is missing `{branch}`"
                        ))
                    })?;
                current = target.to_string();
                visited.push(current.clone());
                continue;
            }
            "ivr_menu" => {
                let config: crate::models::FlowIvrMenu = node_config(object, &current, "ivr_menu")?;
                render_str(&config.prompt, variables)?;
                let branch = config
                    .options
                    .get(intent)
                    .cloned()
                    .or_else(|| config.invalid_next.clone());
                if let Some(target) = branch {
                    current = target;
                    visited.push(current.clone());
                }
                continue;
            }
            "webhook" => {
                let config: crate::models::FlowWebhook = node_config(object, &current, "webhook")?;
                render_str(&config.integration, variables)?;
                if let Some(template) = &config.payload_template {
                    render_str(template, variables)?;
                }
                if let Some(target) = config.on_success.clone() {
                    current = target;
                    visited.push(current.clone());
                    continue;
                }
            }
            "voicemail" | "park" => {
                if node_type == "voicemail" {
                    let config: crate::models::FlowVoicemail =
                        node_config(object, &current, "voicemail")?;
                    render_str(&config.mailbox, variables)?;
                    if let Some(greeting) = &config.greeting {
                        render_str(greeting, variables)?;
                    }
                } else {
                    let config: crate::models::FlowPark = node_config(object, &current, "park")?;
                    if let Some(slot) = &config.slot {
                        render_str(slot, variables)?;
                    }
                }
                if let Some(next) = object.get("next").and_then(Value::as_str) {
                    current = next.to_string();
                    visited.push(current.clone());
                }
                break;
            }
            "queue" => {
                let config: crate::models::FlowQueue = node_config(object, &current, "queue")?;
                render_str(&config.name, variables)?;
            }
            "ring_group" => {
                let config: crate::models::FlowRingGroup =
                    node_config(object, &current, "ring_group")?;
                render_str(&config.group, variables)?;
                for member in &config.members {
                    render_str(member, variables)?;
                }
            }
            "pickup" => {
                let config: crate::models::FlowPickup = node_config(object, &current, "pickup")?;
                if let Some(target) = &config.target {
                    render_str(target, variables)?;
                }
                if let Some(group) = &config.group {
                    render_str(group, variables)?;
                }
            }
            "record" => {
                let _: crate::models::FlowRecord = node_config(object, &current, "record")?;
            }
            "goto" => continue,
            "handoff" => {
                let target = object
                    .get("target")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                render_str(target, variables)?;
                visited.push(format!("handoff:{target}"));
                if object.get("end").and_then(Value::as_bool) == Some(true) {
                    break;
                }
            }
            _ => {
                let prompt = ["prompt", "instructions", "text"]
                    .into_iter()
                    .find_map(|key| object.get(key).and_then(Value::as_str))
                    .unwrap_or_default();
                render_str(prompt, variables)?;
            }
        }
        if let Some(next) = object
            .get("transitions")
            .and_then(|transitions| transitions.get(intent))
            .and_then(Value::as_str)
        {
            current = next.to_string();
            visited.push(current.clone());
            continue;
        }
        if object.get("end").and_then(Value::as_bool) == Some(true) {
            break;
        }
        if let Some(next) = object.get("next").and_then(Value::as_str) {
            current = next.to_string();
            visited.push(current.clone());
        }
    }
    Ok(visited)
}

/// Runtime compiled from a flow version: the call app name and its params.
pub struct CompiledFlowRuntime {
    pub app_name: &'static str,
    pub app_params: Value,
}

/// Compile a flow version for call-time execution.
///
/// Flows whose nodes are purely prompt/stage based keep the `realtime` app
/// (LLM instructions). Flows that contain telephony call-control nodes
/// (`ivr_menu`, `queue`, `ring_group`, `voicemail`, `handoff`) and only nodes
/// the tree IVR runtime can execute are compiled into an inline `ivr`
/// definition (`app_params.definition`, consumed by the main crate's
/// `BuiltinAppFactory` `"ivr"` inline-definition branch). `schedule` and
/// `goto` nodes are resolved once at compile time (call setup) against
/// `now_ms`.
///
/// Flows mixing telephony nodes with nodes the tree runtime cannot execute
/// (`pickup`, `park`, `record`, `webhook`), intent transitions on `stage`
/// nodes, or `global_exit` stay on the `realtime` instructions path.
pub fn compile_runtime(
    script_content_json: &str,
    flow_content_json: &str,
    vars: &Value,
    now_ms: i64,
) -> ApiResult<CompiledFlowRuntime> {
    let flow: Value = serde_json::from_str(flow_content_json)
        .map_err(|e| ApiError::Internal(format!("invalid flow version JSON: {e}")))?;
    let engine = flow
        .get("engine")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::BadRequest("flow engine is missing".to_string()))?;
    if engine != "realtime" {
        return Err(ApiError::BadRequest(format!(
            "unsupported flow engine `{engine}`; only `realtime` is supported"
        )));
    }
    if let Some(definition) = compile_ivr_definition(&flow, vars, now_ms)? {
        return Ok(CompiledFlowRuntime {
            app_name: "ivr",
            app_params: json!({ "definition": definition }),
        });
    }
    let app_params = compile(script_content_json, flow_content_json, vars)?;
    Ok(CompiledFlowRuntime {
        app_name: "realtime",
        app_params,
    })
}

/// Build an inline tree IVR definition (`IvrDefinition` JSON shape) for a
/// telephony flow, or `Ok(None)` when the flow must stay on the realtime
/// instructions path.
fn compile_ivr_definition(flow: &Value, vars: &Value, now_ms: i64) -> ApiResult<Option<Value>> {
    let variables = vars
        .as_object()
        .ok_or_else(|| ApiError::BadRequest("target vars must be an object".to_string()))?;
    let Some(nodes_value) = flow.get("nodes") else {
        return Ok(None);
    };
    let Some(nodes) = nodes_value.as_array().filter(|nodes| !nodes.is_empty()) else {
        return Ok(None);
    };
    // Global exit rules are LLM intent rules; the tree IVR cannot evaluate them.
    if flow.get("global_exit").is_some_and(|value| !value.is_null()) {
        return Ok(None);
    }

    let mut has_call_control = false;
    for node in nodes {
        let object = node
            .as_object()
            .ok_or_else(|| ApiError::BadRequest("flow node must be an object".to_string()))?;
        let node_type = object
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("stage");
        match node_type {
            "ivr_menu" | "queue" | "ring_group" | "voicemail" | "handoff" => {
                has_call_control = true;
            }
            "stage" => {
                // Stage intent transitions are realtime LLM routing; not
                // representable as DTMF/telephony edges.
                if object
                    .get("transitions")
                    .and_then(Value::as_object)
                    .is_some_and(|transitions| !transitions.is_empty())
                {
                    return Ok(None);
                }
            }
            "schedule" | "goto" => {}
            _ => return Ok(None),
        }
    }
    if !has_call_control {
        return Ok(None);
    }

    let mut by_id: std::collections::HashMap<&str, &Value> = std::collections::HashMap::new();
    for node in nodes {
        let id = node
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::BadRequest("flow node.id is required".to_string()))?;
        by_id.insert(id, node);
    }
    let start_raw = flow
        .get("start")
        .and_then(Value::as_str)
        .or_else(|| {
            nodes
                .first()
                .and_then(|node| node.get("id"))
                .and_then(Value::as_str)
        })
        .ok_or_else(|| ApiError::BadRequest("flow nodes require a start node".to_string()))?;
    let start_id = resolve_ivr_target(&by_id, variables, now_ms, start_raw)?;
    // `root` is reserved by the tree IVR runtime for the start menu.
    if by_id.contains_key("root") && start_id != "root" {
        return Ok(None);
    }

    let mut canonical: std::collections::HashMap<&str, String> =
        std::collections::HashMap::new();
    for id in by_id.keys() {
        let resolved = resolve_ivr_target(&by_id, variables, now_ms, id)?;
        if resolved == "root" && resolved != start_id {
            return Ok(None);
        }
        canonical.insert(*id, resolved);
    }

    let jump_to = |target: &str| -> ApiResult<Value> {
        let canonical_target = canonical
            .get(target)
            .ok_or_else(|| ApiError::BadRequest(format!("unknown flow node `{target}`")))?;
        let key = if canonical_target == &start_id {
            "root"
        } else {
            canonical_target.as_str()
        };
        Ok(json!({ "type": "menu", "menu": key }))
    };

    let mut menus = Map::new();
    let mut root_menu: Option<Value> = None;
    for node in nodes {
        let object = node
            .as_object()
            .ok_or_else(|| ApiError::BadRequest("flow node must be an object".to_string()))?;
        let id = object
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::BadRequest("flow node.id is required".to_string()))?;
        let node_type = object
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("stage");
        if matches!(node_type, "goto" | "schedule") {
            continue;
        }
        let menu = match node_type {
            "ivr_menu" => {
                let config: crate::models::FlowIvrMenu =
                    node_config(object, id, "ivr_menu")?;
                let prompt = render_str(&config.prompt, variables)?;
                let mut entries = Vec::new();
                for (key, target) in &config.options {
                    entries.push(json!({
                        "key": key,
                        "action": jump_to(target)?,
                    }));
                }
                let timeout_action = match &config.timeout_next {
                    Some(target) => jump_to(target)?,
                    None => json!({ "type": "repeat" }),
                };
                let retry_target = config.invalid_next.as_ref().or(config.timeout_next.as_ref());
                let max_retries_action = match retry_target {
                    Some(target) => Some(jump_to(target)?),
                    None => None,
                };
                let mut menu = json!({
                    "greeting": "",
                    "greeting_text": prompt,
                    "timeout_ms": u64::from(config.timeout_secs()) * 1000,
                    "max_retries": u64::from(config.max_retries()),
                    "entries": entries,
                    "timeout_action": timeout_action,
                });
                if let Some(action) = max_retries_action {
                    menu["max_retries_action"] = action;
                }
                menu
            }
            "stage" => {
                let prompt = ["prompt", "instructions", "text"]
                    .into_iter()
                    .find_map(|key| object.get(key).and_then(Value::as_str))
                    .unwrap_or_default();
                let prompt = render_str(prompt, variables)?;
                let ended = object.get("end").and_then(Value::as_bool) == Some(true);
                let next_action = if ended {
                    json!({ "type": "hangup" })
                } else {
                    match object.get("next").and_then(Value::as_str) {
                        Some(target) => jump_to(target)?,
                        None => json!({ "type": "hangup" }),
                    }
                };
                let mut menu = json!({
                    "greeting": "",
                    "timeout_ms": 1,
                    "max_retries": 1,
                    "entries": [],
                    "timeout_action": next_action,
                    "max_retries_action": next_action,
                });
                if !prompt.is_empty() {
                    menu["greeting_text"] = Value::String(prompt);
                }
                menu
            }
            "handoff" => {
                let target = object
                    .get("target")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        ApiError::BadRequest(format!("handoff node `{id}` is missing target"))
                    })?;
                let target = render_str(target, variables)?;
                let message = ["message", "prompt", "instructions", "text"]
                    .into_iter()
                    .find_map(|key| object.get(key).and_then(Value::as_str))
                    .filter(|text| !text.trim().is_empty())
                    .unwrap_or("正在为您转接人工坐席，请稍候。");
                let message = render_str(message, variables)?;
                let action = if let Some(queue) = target.strip_prefix("queue:") {
                    json!({ "type": "queue", "target": queue, "params": {} })
                } else if let Some(extension) = target.strip_prefix("voicemail:") {
                    json!({ "type": "voicemail", "target": extension })
                } else {
                    json!({ "type": "transfer", "target": target })
                };
                json!({
                    "greeting": "",
                    "greeting_text": message,
                    "timeout_ms": 1,
                    "max_retries": 1,
                    "entries": [],
                    "timeout_action": action,
                    "max_retries_action": action,
                })
            }
            "queue" => {
                let config: crate::models::FlowQueue = node_config(object, id, "queue")?;
                let name = render_str(&config.name, variables)?;
                json!({
                    "greeting": "",
                    "timeout_ms": 0,
                    "max_retries": 0,
                    "entries": [],
                    "timeout_action": {
                        "type": "queue",
                        "target": name,
                        "params": {
                            "priority": config.priority().to_string(),
                            "max_wait_secs": config.max_wait_secs().to_string(),
                            "music_on_hold": config.music_on_hold().to_string(),
                        }
                    }
                })
            }
            "ring_group" => {
                let config: crate::models::FlowRingGroup =
                    node_config(object, id, "ring_group")?;
                let group = render_str(&config.group, variables)?;
                let mut members = Vec::with_capacity(config.members.len());
                for member in &config.members {
                    members.push(render_str(member, variables)?);
                }
                json!({
                    "greeting": "",
                    "timeout_ms": 0,
                    "max_retries": 0,
                    "entries": [],
                    "timeout_action": {
                        "type": "queue",
                        "target": group,
                        "params": {
                            "strategy": config.strategy().as_str(),
                            "ring_timeout_secs": config.ring_timeout_secs().to_string(),
                            "members": members.join(","),
                        }
                    }
                })
            }
            "voicemail" => {
                let config: crate::models::FlowVoicemail =
                    node_config(object, id, "voicemail")?;
                let mailbox = render_str(&config.mailbox, variables)?;
                let mut params = Map::new();
                params.insert("extension".to_string(), Value::String(mailbox));
                if let Some(greeting) = &config.greeting {
                    params.insert(
                        "greeting_path".to_string(),
                        Value::String(render_str(greeting, variables)?),
                    );
                }
                json!({
                    "greeting": "",
                    "timeout_ms": 0,
                    "max_retries": 0,
                    "entries": [],
                    "timeout_action": {
                        "type": "start_app",
                        "app": "voicemail",
                        "params": Value::Object(params),
                    }
                })
            }
            other => {
                return Err(ApiError::BadRequest(format!(
                    "flow node `{id}` type `{other}` is not supported by the telephony runtime"
                )));
            }
        };
        if id == start_id {
            root_menu = Some(menu);
        } else {
            menus.insert(id.to_string(), menu);
        }
    }
    let root_menu = root_menu.ok_or_else(|| {
        ApiError::BadRequest(format!("flow start node `{start_id}` has no executable menu"))
    })?;
    let name = flow
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("campaign_flow");
    Ok(Some(json!({
        "name": name,
        "root": root_menu,
        "menus": Value::Object(menus),
    })))
}

/// Resolve `goto` and `schedule` nodes at compile (call-setup) time to the
/// first executable node id.
fn resolve_ivr_target(
    by_id: &std::collections::HashMap<&str, &Value>,
    variables: &Map<String, Value>,
    now_ms: i64,
    id: &str,
) -> ApiResult<String> {
    let mut current = id.to_string();
    let mut visited = std::collections::HashSet::new();
    loop {
        if !visited.insert(current.clone()) {
            return Err(ApiError::BadRequest(format!(
                "flow node `{id}` enters a goto/schedule cycle at `{current}`"
            )));
        }
        let Some(node) = by_id.get(current.as_str()) else {
            return Err(ApiError::BadRequest(format!(
                "flow node reference `{current}` does not exist"
            )));
        };
        let object = node
            .as_object()
            .ok_or_else(|| ApiError::BadRequest("flow node must be an object".to_string()))?;
        let node_type = object
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("stage");
        match node_type {
            "goto" => {
                let target = object
                    .get("target")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        ApiError::BadRequest(format!("goto node `{current}` is missing target"))
                    })?;
                render_str(target, variables)?;
                current = target.to_string();
            }
            "schedule" => {
                let schedule: crate::models::FlowSchedule =
                    node_config(object, &current, "schedule")?;
                let branch = if schedule.is_open(now_ms) {
                    "open_next"
                } else {
                    "closed_next"
                };
                let target = object
                    .get(branch)
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        ApiError::BadRequest(format!(
                            "schedule node `{current}` is missing `{branch}`"
                        ))
                    })?;
                current = target.to_string();
            }
            _ => return Ok(current),
        }
    }
}

fn flatten_sections(map: &Map<String, Value>) -> String {
    let mut lines = Vec::new();
    for value in map.values() {
        match value {
            Value::String(text) => lines.push(text.clone()),
            Value::Array(items) => {
                for item in items {
                    if let Some(text) = item.as_str() {
                        lines.push(text.to_string());
                    }
                }
            }
            _ => {}
        }
    }
    lines.join("\n")
}

fn render_value(value: &Value, vars: &Map<String, Value>) -> ApiResult<Value> {
    match value {
        Value::String(text) => Ok(Value::String(render_str(text, vars)?)),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(render_value(item, vars)?);
            }
            Ok(Value::Array(out))
        }
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, item) in map {
                out.insert(key.clone(), render_value(item, vars)?);
            }
            Ok(Value::Object(out))
        }
        other => Ok(other.clone()),
    }
}

fn render_str(input: &str, vars: &Map<String, Value>) -> ApiResult<String> {
    let mut out = input.to_string();
    loop {
        let Some(start) = out.find("{{") else {
            return Ok(out);
        };
        let Some(relative_end) = out[start + 2..].find("}}") else {
            return Err(ApiError::BadRequest(format!(
                "unterminated variable placeholder in: {input}"
            )));
        };
        let end = start + 2 + relative_end + 2;
        let name = out[start + 2..start + 2 + relative_end].trim();
        let value = vars
            .get(name)
            .ok_or_else(|| ApiError::BadRequest(format!("missing target variable: {name}")))?;
        let replacement = match value {
            Value::String(text) => text.clone(),
            Value::Null => {
                return Err(ApiError::BadRequest(format!(
                    "target variable {name} is null"
                )));
            }
            other => other.to_string(),
        };
        out.replace_range(start..end, &replacement);
    }
}

#[cfg(test)]
mod tests {
    trait Must<T> {
        fn must(self) -> T;
    }

    impl<T> Must<T> for Option<T> {
        fn must(self) -> T {
            match self {
                Some(value) => value,
                None => panic!("unexpected None"),
            }
        }
    }

    impl<T, E: std::fmt::Debug> Must<T> for Result<T, E> {
        fn must(self) -> T {
            match self {
                Ok(value) => value,
                Err(error) => panic!("unexpected error: {error:?}"),
            }
        }
    }


    use super::*;

    fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
        let year = if month <= 2 { year - 1 } else { year };
        let era = if year >= 0 { year } else { year - 399 } / 400;
        let yoe = (year - era * 400) as u64;
        let mp = if month > 2 { month - 3 } else { month + 9 } as u64;
        let doy = (153 * mp + 2) / 5 + u64::from(day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe as i64 - 719_468
    }

    fn utc_ms(year: i64, month: u32, day: u32, hour: i64, minute: i64) -> i64 {
        days_from_civil(year, month, day) * 86_400_000
            + hour * 3_600_000
            + minute * 60_000
    }

    fn schedule_flow() -> Value {
        json!({
            "schema": "flow.v1",
            "engine": "realtime",
            "preset": "sales_realtime",
            "start": "hours",
            "nodes": [
                {
                    "id": "hours",
                    "type": "schedule",
                    "schedule": {
                        "utc_offset_minutes": 480,
                        "days_of_week": [1, 2, 3, 4, 5],
                        "open_windows": [{ "start_minute": 540, "end_minute": 1080 }],
                        "holidays": ["2026-12-25"]
                    },
                    "open_next": "open_stage",
                    "closed_next": "closed_stage",
                    "message": "当前{{mode}}营业状态"
                },
                { "id": "open_stage", "prompt": "营业中", "end": true },
                { "id": "closed_stage", "prompt": "非营业时间", "end": true }
            ]
        })
    }

    #[test]
    fn schedule_node_validates_compiles_and_routes_by_simulated_clock() {
        let flow = schedule_flow();
        crate::models::validate_flow_content(&flow).must();
        let script = json!({ "schema": "script.v1", "sections": {} });
        let vars = json!({ "mode": "正常" });
        let compiled = compile(&script.to_string(), &flow.to_string(), &vars).must();
        let instructions = compiled["instructions"].as_str().must();
        assert!(instructions.contains("节点 `hours`（时间/节假日路由）"));
        assert!(instructions.contains("`open_stage`"));
        assert!(instructions.contains("`closed_stage`"));
        assert!(instructions.contains("2026-12-25"));
        assert!(instructions.contains("播报：当前正常营业状态"));

        let intents = vec!["go".to_string()];
        // Thursday 2026-12-17 10:00 UTC+8 is inside 09:00-18:00.
        let open_ms = utc_ms(2026, 12, 17, 2, 0);
        assert_eq!(
            simulate_flow_at(&flow.to_string(), &vars, &intents, Some(open_ms)).must(),
            vec!["hours", "open_stage"]
        );
        // Same weekday at 20:00 local is closed.
        let closed_ms = utc_ms(2026, 12, 17, 12, 0);
        assert_eq!(
            simulate_flow_at(&flow.to_string(), &vars, &intents, Some(closed_ms)).must(),
            vec!["hours", "closed_stage"]
        );
        // Holiday (Friday 2026-12-25 10:00 local) is closed.
        let holiday_ms = utc_ms(2026, 12, 25, 2, 0);
        assert_eq!(
            simulate_flow_at(&flow.to_string(), &vars, &intents, Some(holiday_ms)).must(),
            vec!["hours", "closed_stage"]
        );
        // Weekend (Saturday 2026-12-19 10:00 local) is closed.
        let weekend_ms = utc_ms(2026, 12, 19, 2, 0);
        assert_eq!(
            simulate_flow_at(&flow.to_string(), &vars, &intents, Some(weekend_ms)).must(),
            vec!["hours", "closed_stage"]
        );
        // Missing template variable in the schedule message is rejected.
        assert!(
            simulate_flow_at(&flow.to_string(), &json!({}), &intents, Some(open_ms)).is_err()
        );

        // Invalid schedule configs are rejected.
        let mut bad = flow.clone();
        bad["nodes"][0]["schedule"]["open_windows"][0]["end_minute"] = json!(540);
        assert!(crate::models::validate_flow_content(&bad).is_err());
        let mut bad = flow.clone();
        bad["nodes"][0]["schedule"]["holidays"] = json!(["2026-02-30"]);
        assert!(crate::models::validate_flow_content(&bad).is_err());
        let mut bad = flow.clone();
        bad["nodes"][0]["schedule"]["extra"] = json!(true);
        assert!(crate::models::validate_flow_content(&bad).is_err());
        let mut bad = flow.clone();
        bad["nodes"][0]["closed_next"] = json!("missing");
        assert!(crate::models::validate_flow_content(&bad).is_err());
        let mut bad = flow.clone();
        bad["nodes"][0].as_object_mut().must().remove("open_next");
        assert!(crate::models::validate_flow_content(&bad).is_err());
    }

    fn telephony_flow() -> Value {
        json!({
            "schema": "flow.v1",
            "engine": "realtime",
            "preset": "sales_realtime",
            "start": "menu",
            "nodes": [
                {
                    "id": "menu",
                    "type": "ivr_menu",
                    "ivr_menu": {
                        "prompt": "欢迎{{name}}，按1销售，按2售后",
                        "options": { "1": "sales_queue", "2": "support", "*": "operator" },
                        "invalid_next": "menu",
                        "timeout_next": "operator",
                        "max_retries": 2,
                        "timeout_secs": 8
                    }
                },
                {
                    "id": "sales_queue",
                    "type": "queue",
                    "queue": {
                        "name": "sales",
                        "max_wait_secs": 120,
                        "priority": 3,
                        "music_on_hold": true
                    },
                    "next": "ring"
                },
                {
                    "id": "ring",
                    "type": "ring_group",
                    "ring_group": {
                        "group": "sales-team",
                        "strategy": "round_robin",
                        "ring_timeout_secs": 30,
                        "members": ["1001", "1002"]
                    },
                    "next": "pick"
                },
                {
                    "id": "pick",
                    "type": "pickup",
                    "pickup": { "group": "sales", "timeout_secs": 15 },
                    "next": "rec"
                },
                {
                    "id": "rec",
                    "type": "record",
                    "record": { "format": "mp3", "max_secs": 600, "beep": false },
                    "next": "hook"
                },
                {
                    "id": "hook",
                    "type": "webhook",
                    "webhook": {
                        "integration": "crm-sync",
                        "method": "PUT",
                        "timeout_secs": 10,
                        "on_success": "vm",
                        "on_failure": "park",
                        "payload_template": "{\"order\":\"{{order}}\"}"
                    }
                },
                {
                    "id": "vm",
                    "type": "voicemail",
                    "voicemail": {
                        "mailbox": "sales-1001",
                        "greeting": "请留言",
                        "email_notify": true,
                        "max_secs": 90
                    }
                },
                {
                    "id": "park",
                    "type": "park",
                    "park": { "slot": "lot1", "timeout_secs": 60, "music_on_hold": false }
                },
                { "id": "support", "type": "stage", "prompt": "售后", "next": "jump" },
                { "id": "jump", "type": "goto", "target": "vm" },
                { "id": "operator", "type": "stage", "prompt": "人工", "end": true }
            ]
        })
    }

    #[test]
    fn telephony_nodes_validate_compile_and_simulate() {
        let flow = telephony_flow();
        crate::models::validate_flow_content(&flow).must();

        let script = json!({ "schema": "script.v1", "sections": {} });
        let vars = json!({ "name": "张三", "order": "A-1" });
        let compiled = compile(&script.to_string(), &flow.to_string(), &vars).must();
        let instructions = compiled["instructions"].as_str().must();
        assert!(instructions.contains("节点 `menu`（IVR 按键菜单）"));
        assert!(instructions.contains("欢迎张三，按1销售，按2售后"));
        assert!(instructions.contains("按键 `1` 进入节点 `sales_queue`"));
        assert!(instructions.contains("超时进入节点 `operator`"));
        assert!(instructions.contains("节点 `sales_queue`（排队）"));
        assert!(instructions.contains("进入队列 `sales`（优先级 3，最长等待 120 秒，保持音乐开启）"));
        assert!(instructions.contains("等待超时进入节点 `ring`"));
        assert!(instructions.contains("节点 `ring`（振铃组）"));
        assert!(instructions.contains("策略 round_robin，单次振铃 30 秒，成员 1001、1002"));
        assert!(instructions.contains("节点 `pick`（代接）"));
        assert!(instructions.contains("组 `sales`，超时 15 秒"));
        assert!(instructions.contains("节点 `rec`（录音）：开始录音，格式 mp3，最长 600 秒，提示音关闭"));
        assert!(instructions.contains("节点 `hook`（外部回调）"));
        assert!(instructions.contains("调用已配置集成 `crm-sync`（PUT，超时 10 秒，携带转写关闭）"));
        assert!(instructions.contains("载荷模板：{\"order\":\"A-1\"}"));
        assert!(instructions.contains("成功进入节点 `vm`，失败进入节点 `park`"));
        assert!(instructions.contains("节点 `vm`（语音信箱）：留言信箱 `sales-1001`，最长 90 秒，邮件通知开启，问候语：请留言"));
        assert!(instructions.contains("节点 `park`（呼叫驻留）：驻留槽位 `lot1`，超时 60 秒，保持音乐关闭"));
        assert!(instructions.contains("节点 `jump`（跳转）：立即跳转到节点 `vm`"));

        // Missing template variable is rejected along the path.
        assert!(compile(&script.to_string(), &flow.to_string(), &json!({ "name": "张三" })).is_err());

        let intents: Vec<String> = ["1", "auto", "auto", "auto", "auto", "auto", "auto"]
            .into_iter()
            .map(str::to_string)
            .collect();
        assert_eq!(
            simulate_flow_at(&flow.to_string(), &vars, &intents, None).must(),
            vec!["menu", "sales_queue", "ring", "pick", "rec", "hook", "vm"]
        );

        // Invalid DTMF falls back to invalid_next; timeout/`*` routes to operator.
        let intents = vec!["9".to_string(), "*".to_string(), "bye".to_string()];
        assert_eq!(
            simulate_flow_at(&flow.to_string(), &vars, &intents, None).must(),
            vec!["menu", "menu", "operator"]
        );

        // goto is resolved immediately when entered and on the start node.
        let mut goto_start = flow.clone();
        goto_start["start"] = json!("support");
        crate::models::validate_flow_content(&goto_start).must();
        let intents = vec!["auto".to_string(), "auto".to_string()];
        assert_eq!(
            simulate_flow_at(&goto_start.to_string(), &vars, &intents, None).must(),
            vec!["support", "jump", "vm"]
        );
        let empty: Vec<String> = Vec::new();
        assert_eq!(
            simulate_flow_at(&flow.to_string(), &vars, &empty, None).must(),
            vec!["menu"]
        );
        let mut goto_first = flow.clone();
        goto_first["nodes"]
            .as_array_mut()
            .must()
            .insert(0, json!({ "id": "boot", "type": "goto", "target": "operator" }));
        goto_first["start"] = json!("boot");
        crate::models::validate_flow_content(&goto_first).must();
        let intents = vec!["go".to_string()];
        assert_eq!(
            simulate_flow_at(&goto_first.to_string(), &vars, &intents, None).must(),
            vec!["boot", "operator"]
        );
    }

    #[test]
    fn telephony_nodes_reject_invalid_configurations() {
        let flow = telephony_flow();
        let node = |id: &str| {
            flow["nodes"]
                .as_array()
                .must()
                .iter()
                .find(|node| node["id"] == id)
                .must()
                .clone()
        };
        let replace = |id: &str, value: Value| {
            let mut flow = flow.clone();
            let index = flow["nodes"]
                .as_array()
                .must()
                .iter()
                .position(|node| node["id"] == id)
                .must();
            flow["nodes"][index] = value;
            flow
        };
        let bad = |flow: &Value| crate::models::validate_flow_content(flow).is_err();

        // ivr_menu: bad key, empty options, retries/timeouts, unknown option target.
        let mut menu = node("menu");
        menu["ivr_menu"]["options"] = json!({ "12a": "operator" });
        assert!(bad(&replace("menu", menu)));
        let mut menu = node("menu");
        menu["ivr_menu"]["options"] = json!({});
        assert!(bad(&replace("menu", menu)));
        let mut menu = node("menu");
        menu["ivr_menu"]["max_retries"] = json!(6);
        assert!(bad(&replace("menu", menu)));
        let mut menu = node("menu");
        menu["ivr_menu"]["timeout_secs"] = json!(0);
        assert!(bad(&replace("menu", menu)));
        let mut menu = node("menu");
        menu["ivr_menu"]["options"]["1"] = json!("ghost");
        assert!(bad(&replace("menu", menu)));
        let mut menu = node("menu");
        menu["ivr_menu"]["prompt"] = json!("");
        assert!(bad(&replace("menu", menu)));
        let mut menu = node("menu");
        menu["ivr_menu"]["extra"] = json!(true);
        assert!(bad(&replace("menu", menu)));

        // queue: next required, priority/wait bounds, unknown next.
        let mut queue = node("sales_queue");
        queue.as_object_mut().must().remove("next");
        assert!(bad(&replace("sales_queue", queue)));
        let mut queue = node("sales_queue");
        queue["queue"]["priority"] = json!(0);
        assert!(bad(&replace("sales_queue", queue)));
        let mut queue = node("sales_queue");
        queue["queue"]["max_wait_secs"] = json!(3601);
        assert!(bad(&replace("sales_queue", queue)));
        let mut queue = node("sales_queue");
        queue["next"] = json!("ghost");
        assert!(bad(&replace("sales_queue", queue)));

        // ring_group: bounds, duplicate member, unknown strategy, unknown next.
        let mut ring = node("ring");
        ring["ring_group"]["ring_timeout_secs"] = json!(4);
        assert!(bad(&replace("ring", ring)));
        let mut ring = node("ring");
        ring["ring_group"]["members"] = json!(["1001", "1001"]);
        assert!(bad(&replace("ring", ring)));
        let mut ring = node("ring");
        ring["ring_group"]["strategy"] = json!("random");
        assert!(bad(&replace("ring", ring)));
        let mut ring = node("ring");
        ring["next"] = json!("ghost");
        assert!(bad(&replace("ring", ring)));

        // pickup: target or group required, timeout bounds.
        let mut pick = node("pick");
        pick["pickup"] = json!({ "timeout_secs": 15 });
        assert!(bad(&replace("pick", pick)));
        let mut pick = node("pick");
        pick["pickup"]["timeout_secs"] = json!(61);
        assert!(bad(&replace("pick", pick)));

        // voicemail: empty mailbox, greeting empty, max_secs bounds.
        let mut vm = node("vm");
        vm["voicemail"]["mailbox"] = json!(" ");
        assert!(bad(&replace("vm", vm)));
        let mut vm = node("vm");
        vm["voicemail"]["greeting"] = json!("");
        assert!(bad(&replace("vm", vm)));
        let mut vm = node("vm");
        vm["voicemail"]["max_secs"] = json!(601);
        assert!(bad(&replace("vm", vm)));

        // park: slot charset and timeout bounds.
        let mut park = node("park");
        park["park"]["slot"] = json!("bad slot");
        assert!(bad(&replace("park", park)));
        let mut park = node("park");
        park["park"]["timeout_secs"] = json!(9);
        assert!(bad(&replace("park", park)));

        // record: max_secs bounds and invalid format.
        let mut rec = node("rec");
        rec["record"]["max_secs"] = json!(0);
        assert!(bad(&replace("rec", rec)));
        let mut rec = node("rec");
        rec["record"]["format"] = json!("flac");
        assert!(bad(&replace("rec", rec)));

        // webhook: never accepts raw url/credentials, requires branch target,
        // rejects unknown branch and out-of-range timeout.
        let mut hook = node("hook");
        hook["webhook"]["url"] = json!("https://example.invalid/hook");
        assert!(bad(&replace("hook", hook)));
        let mut hook = node("hook");
        hook.as_object_mut().must().remove("webhook");
        hook["webhook"] = json!({ "integration": "crm-sync" });
        assert!(bad(&replace("hook", hook)));
        let mut hook = node("hook");
        hook["webhook"]["on_failure"] = json!("ghost");
        assert!(bad(&replace("hook", hook)));
        let mut hook = node("hook");
        hook["webhook"]["timeout_secs"] = json!(31);
        assert!(bad(&replace("hook", hook)));
        let mut hook = node("hook");
        hook["webhook"]["integration"] = json!("");
        assert!(bad(&replace("hook", hook)));
        let mut hook = node("hook");
        hook["webhook"]["payload_template"] = json!("x".repeat(4097));
        assert!(bad(&replace("hook", hook)));

        // goto: missing/unknown target and cycles (direct and transitive).
        let mut jump = node("jump");
        jump.as_object_mut().must().remove("target");
        assert!(bad(&replace("jump", jump)));
        let mut jump = node("jump");
        jump["target"] = json!("ghost");
        assert!(bad(&replace("jump", jump)));
        let mut jump = node("jump");
        jump["target"] = json!("jump");
        assert!(bad(&replace("jump", jump)));
        let mut cycle = replace("jump", json!({ "id": "jump", "type": "goto", "target": "cycle_b" }));
        cycle["nodes"].as_array_mut().must().push(json!({
            "id": "cycle_b", "type": "goto", "target": "support"
        }));
        // support -> jump -> cycle_b -> support would need a goto; make support a goto too.
        let index = cycle["nodes"]
            .as_array()
            .must()
            .iter()
            .position(|node| node["id"] == "support")
            .must();
        cycle["nodes"][index] = json!({ "id": "support", "type": "goto", "target": "jump" });
        assert!(bad(&cycle));
        // A goto chain without cycles is valid.
        let mut chain = replace("jump", json!({ "id": "jump", "type": "goto", "target": "chain_b" }));
        chain["nodes"].as_array_mut().must().push(json!({
            "id": "chain_b", "type": "goto", "target": "vm"
        }));
        assert!(!bad(&chain));
        // Unknown node type still rejected.
        let mut stage = node("support");
        stage["type"] = json!("dialer");
        assert!(bad(&replace("support", stage)));
    }

    fn runtime_telephony_flow() -> Value {
        json!({
            "schema": "flow.v1",
            "engine": "realtime",
            "preset": "sales_realtime",
            "name": "客服流程",
            "start": "hours",
            "nodes": [
                {
                    "id": "hours",
                    "type": "schedule",
                    "schedule": {
                        "utc_offset_minutes": 480,
                        "days_of_week": [1, 2, 3, 4, 5],
                        "open_windows": [{ "start_minute": 540, "end_minute": 1080 }],
                        "holidays": []
                    },
                    "open_next": "menu",
                    "closed_next": "closed"
                },
                {
                    "id": "menu",
                    "type": "ivr_menu",
                    "ivr_menu": {
                        "prompt": "欢迎{{name}}，按1销售，按2留言",
                        "options": { "1": "sales", "2": "vm" },
                        "invalid_next": "menu",
                        "timeout_next": "ops",
                        "max_retries": 2,
                        "timeout_secs": 6
                    }
                },
                {
                    "id": "sales",
                    "type": "queue",
                    "queue": {
                        "name": "sales-{{team}}",
                        "max_wait_secs": 90,
                        "priority": 3,
                        "music_on_hold": true
                    },
                    "next": "ops"
                },
                {
                    "id": "vm",
                    "type": "voicemail",
                    "voicemail": {
                        "mailbox": "sales-1001",
                        "greeting": "请留言",
                        "email_notify": true,
                        "max_secs": 90
                    }
                },
                {
                    "id": "ops",
                    "type": "handoff",
                    "target": "1001",
                    "message": "正在转接人工"
                },
                {
                    "id": "closed",
                    "type": "stage",
                    "prompt": "非营业时间，谢谢",
                    "end": true
                }
            ]
        })
    }

    #[test]
    fn runtime_compiles_telephony_flow_into_inline_ivr_definition() {
        let flow = runtime_telephony_flow();
        crate::models::validate_flow_content(&flow).must();
        let script = json!({ "schema": "script.v1", "sections": {} });
        let vars = json!({ "name": "张三", "team": "VIP" });

        // Thursday 2026-12-17 10:00 UTC+8 is inside business hours.
        let open_ms = utc_ms(2026, 12, 17, 2, 0);
        let runtime =
            compile_runtime(&script.to_string(), &flow.to_string(), &vars, open_ms).must();
        assert_eq!(runtime.app_name, "ivr");
        let definition = &runtime.app_params["definition"];
        assert_eq!(definition["name"], "客服流程");
        let root = &definition["root"];
        assert_eq!(root["greeting_text"], "欢迎张三，按1销售，按2留言");
        assert_eq!(root["timeout_ms"], 6000);
        assert_eq!(root["max_retries"], 2);
        let entries = root["entries"].as_array().must();
        assert_eq!(entries[0]["key"], "1");
        assert_eq!(entries[0]["action"], json!({ "type": "menu", "menu": "sales" }));
        assert_eq!(entries[1]["key"], "2");
        assert_eq!(entries[1]["action"], json!({ "type": "menu", "menu": "vm" }));
        assert_eq!(
            root["timeout_action"],
            json!({ "type": "menu", "menu": "ops" })
        );
        // invalid_next points back to the start menu → reserved `root` key.
        assert_eq!(
            root["max_retries_action"],
            json!({ "type": "menu", "menu": "root" })
        );
        let menus = definition["menus"].as_object().must();
        assert!(menus.contains_key("sales"));
        assert!(menus.contains_key("vm"));
        assert!(menus.contains_key("ops"));
        assert!(menus.contains_key("closed"));
        assert!(!menus.contains_key("hours"));
        let sales = &menus["sales"];
        assert_eq!(sales["timeout_ms"], 0);
        assert_eq!(
            sales["timeout_action"]["type"], "queue",
            "queue node must execute the queue backend"
        );
        assert_eq!(sales["timeout_action"]["target"], "sales-VIP");
        assert_eq!(sales["timeout_action"]["params"]["priority"], "3");
        assert_eq!(sales["timeout_action"]["params"]["max_wait_secs"], "90");
        assert_eq!(sales["timeout_action"]["params"]["music_on_hold"], "true");
        let vm = &menus["vm"];
        assert_eq!(vm["timeout_action"]["type"], "start_app");
        assert_eq!(vm["timeout_action"]["app"], "voicemail");
        assert_eq!(vm["timeout_action"]["params"]["extension"], "sales-1001");
        assert_eq!(vm["timeout_action"]["params"]["greeting_path"], "请留言");
        let ops = &menus["ops"];
        assert_eq!(ops["greeting_text"], "正在转接人工");
        assert_eq!(
            ops["timeout_action"],
            json!({ "type": "transfer", "target": "1001" })
        );

        // Saturday 2026-12-19 10:00 UTC+8 is outside business hours → root is
        // the closed stage announcement.
        let closed_ms = utc_ms(2026, 12, 19, 2, 0);
        let runtime =
            compile_runtime(&script.to_string(), &flow.to_string(), &vars, closed_ms).must();
        assert_eq!(runtime.app_name, "ivr");
        let root = &runtime.app_params["definition"]["root"];
        assert_eq!(root["greeting_text"], "非营业时间，谢谢");
        assert_eq!(root["timeout_action"], json!({ "type": "hangup" }));

        // Missing template variable is rejected during runtime compilation.
        assert!(
            compile_runtime(
                &script.to_string(),
                &flow.to_string(),
                &json!({ "name": "张三" }),
                open_ms
            )
            .is_err()
        );
    }

    #[test]
    fn runtime_keeps_realtime_for_non_telephony_or_unsupported_flows() {
        let script = json!({ "schema": "script.v1", "sections": {} });

        // Prompt-only stage flow (no call-control nodes) stays realtime.
        let schedule = schedule_flow();
        let vars = json!({ "mode": "正常" });
        let runtime =
            compile_runtime(&script.to_string(), &schedule.to_string(), &vars, 0).must();
        assert_eq!(runtime.app_name, "realtime");
        assert!(runtime.app_params["instructions"]
            .as_str()
            .must()
            .contains("节点 `hours`"));

        // Telephony flow containing nodes the tree runtime cannot execute
        // (`pickup`/`record`/`webhook`/`park`) stays on the instructions path.
        let telephony = telephony_flow();
        let vars = json!({ "name": "张三", "order": "A-1" });
        let runtime =
            compile_runtime(&script.to_string(), &telephony.to_string(), &vars, 0).must();
        assert_eq!(runtime.app_name, "realtime");
        assert!(runtime.app_params["instructions"]
            .as_str()
            .must()
            .contains("节点 `menu`（IVR 按键菜单）"));

        // A stage with LLM intent transitions mixed with telephony nodes is
        // not representable as DTMF routing → realtime.
        let mut mixed = runtime_telephony_flow();
        mixed["nodes"][5] = json!({
            "id": "closed",
            "type": "stage",
            "prompt": "非营业时间",
            "transitions": { "leave_message": "vm" }
        });
        crate::models::validate_flow_content(&mixed).must();
        let vars = json!({ "name": "张三", "team": "VIP" });
        let runtime =
            compile_runtime(&script.to_string(), &mixed.to_string(), &vars, 0).must();
        assert_eq!(runtime.app_name, "realtime");

        // A global_exit rule also forces the realtime path.
        let mut with_exit = runtime_telephony_flow();
        with_exit["global_exit"] = json!({ "prompt": "客户要求挂断", "on_intent": { "bye": "挂断" } });
        crate::models::validate_flow_content(&with_exit).must();
        let runtime =
            compile_runtime(&script.to_string(), &with_exit.to_string(), &vars, 0).must();
        assert_eq!(runtime.app_name, "realtime");
    }
}
