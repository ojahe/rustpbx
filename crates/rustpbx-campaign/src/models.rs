use crate::error::{ApiError, ApiResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Script {
    pub tenant_id: i64,
    pub id: String,
    pub name: String,
    pub description: String,
    pub status: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ScriptVersion {
    pub tenant_id: i64,
    pub id: String,
    pub script_id: String,
    pub version: i64,
    pub source_tenant_id: Option<i64>,
    pub source_version_id: Option<String>,
    pub content_json: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Flow {
    pub tenant_id: i64,
    pub id: String,
    pub name: String,
    pub description: String,
    pub status: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct FlowVersion {
    pub tenant_id: i64,
    pub id: String,
    pub flow_id: String,
    pub version: i64,
    pub source_tenant_id: Option<i64>,
    pub source_version_id: Option<String>,
    pub content_json: String,
    pub created_at: i64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateScriptRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub content: Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateFlowRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub content: Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateVersionRequest {
    pub content: Value,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ForkSource {
    #[default]
    Tenant,
    Platform,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForkRequest {
    #[serde(default)]
    pub source: ForkSource,
    pub source_script_id: String,
    #[serde(default)]
    pub source_version: Option<i64>,
    pub name: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForkFlowRequest {
    #[serde(default)]
    pub source: ForkSource,
    pub source_flow_id: String,
    #[serde(default)]
    pub source_version: Option<i64>,
    pub name: String,
}

pub fn empty_flow_vars() -> Value {
    Value::Object(serde_json::Map::new())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimulateFlowRequest {
    /// Version to simulate; omitted = latest version of the flow.
    #[serde(default)]
    pub version: Option<i64>,
    #[serde(default = "empty_flow_vars")]
    pub vars: Value,
    #[serde(default)]
    pub intents: Vec<String>,
    /// Simulated Unix time in milliseconds used by `schedule` nodes; omitted =
    /// current server clock.
    #[serde(default)]
    pub simulated_now_ms: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RollbackFlowRequest {
    /// Version whose content becomes a new (immutable) latest version.
    pub to_version: i64,
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub fn require_name(name: &str) -> ApiResult<()> {
    if name.trim().is_empty() {
        return Err(ApiError::BadRequest("name must not be empty".to_string()));
    }
    Ok(())
}

pub fn validate_script_content(content: &Value) -> ApiResult<()> {
    let schema = content
        .get("schema")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::BadRequest("content.schema is required".to_string()))?;
    if schema != "script.v1" {
        return Err(ApiError::BadRequest(format!(
            "unsupported script schema: {schema}"
        )));
    }
    if !content
        .get("sections")
        .is_some_and(|value| value.is_object())
    {
        return Err(ApiError::BadRequest(
            "content.sections must be an object".to_string(),
        ));
    }
    Ok(())
}

pub fn validate_flow_content(content: &Value) -> ApiResult<()> {
    let schema = content
        .get("schema")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::BadRequest("content.schema is required".to_string()))?;
    if schema != "flow.v1" {
        return Err(ApiError::BadRequest(format!(
            "unsupported flow schema: {schema}"
        )));
    }
    let engine = content
        .get("engine")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::BadRequest("content.engine is required".to_string()))?;
    if engine != "realtime" {
        return Err(ApiError::BadRequest(format!(
            "unsupported flow engine: {engine}"
        )));
    }
    let preset = content
        .get("preset")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if preset.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "content.preset must not be empty".to_string(),
        ));
    }

    if let Some(global_exit) = content.get("global_exit")
        && !global_exit.is_null()
    {
        validate_global_exit(global_exit)?;
    }

    let Some(nodes_value) = content.get("nodes") else {
        return Ok(());
    };
    let nodes = nodes_value
        .as_array()
        .ok_or_else(|| ApiError::BadRequest("content.nodes must be an array".to_string()))?;
    if nodes.is_empty() {
        return Err(ApiError::BadRequest(
            "content.nodes must contain at least one node".to_string(),
        ));
    }
    let mut ids = std::collections::HashSet::new();
    for node in nodes {
        let object = node
            .as_object()
            .ok_or_else(|| ApiError::BadRequest("flow node must be an object".to_string()))?;
        let id = object
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| ApiError::BadRequest("flow node.id is required".to_string()))?;
        if !ids.insert(id.to_string()) {
            return Err(ApiError::BadRequest(format!(
                "duplicate flow node id: {id}"
            )));
        }
        let node_type = object
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("stage");
        match node_type {
            "stage" => {
                if flow_node_prompt(object).is_none() {
                    return Err(ApiError::BadRequest(format!(
                        "flow node `{id}` must define a non-empty prompt/instructions/text"
                    )));
                }
            }
            "handoff" => {
                let target = object
                    .get("target")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|target| !target.is_empty())
                    .ok_or_else(|| {
                        ApiError::BadRequest(format!(
                            "handoff flow node `{id}` must define a non-empty target"
                        ))
                    })?;
                if let Some(message) = object.get("message")
                    && !message.is_string()
                {
                    return Err(ApiError::BadRequest(format!(
                        "handoff flow node `{id}` message must be a string"
                    )));
                }
                let _ = target;
            }
            "schedule" => {
                let schedule_value = object.get("schedule").ok_or_else(|| {
                    ApiError::BadRequest(format!(
                        "schedule flow node `{id}` must define a `schedule` object"
                    ))
                })?;
                let schedule: FlowSchedule =
                    serde_json::from_value(schedule_value.clone()).map_err(|e| {
                        ApiError::BadRequest(format!("schedule flow node `{id}`: {e}"))
                    })?;
                schedule.validate()?;
                for key in ["open_next", "closed_next"] {
                    let target = object
                        .get(key)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|target| !target.is_empty())
                        .ok_or_else(|| {
                            ApiError::BadRequest(format!(
                                "schedule flow node `{id}` must define a non-empty `{key}`"
                            ))
                        })?;
                    let _ = target;
                }
                if let Some(message) = object.get("message")
                    && !message.is_string()
                {
                    return Err(ApiError::BadRequest(format!(
                        "schedule flow node `{id}` message must be a string"
                    )));
                }
            }
            "ivr_menu" => {
                let config: FlowIvrMenu = parse_node_config(object, id, "ivr_menu")?;
                config.validate(id)?;
            }
            "queue" => {
                let config: FlowQueue = parse_node_config(object, id, "queue")?;
                config.validate(id)?;
                require_node_next(object, id, "queue")?;
            }
            "ring_group" => {
                let config: FlowRingGroup = parse_node_config(object, id, "ring_group")?;
                config.validate(id)?;
                require_node_next(object, id, "ring_group")?;
            }
            "pickup" => {
                let config: FlowPickup = parse_node_config(object, id, "pickup")?;
                config.validate(id)?;
                require_node_next(object, id, "pickup")?;
            }
            "voicemail" => {
                let config: FlowVoicemail = parse_node_config(object, id, "voicemail")?;
                config.validate(id)?;
            }
            "park" => {
                let config: FlowPark = parse_node_config(object, id, "park")?;
                config.validate(id)?;
            }
            "record" => {
                let config: FlowRecord = parse_node_config(object, id, "record")?;
                config.validate(id)?;
            }
            "webhook" => {
                let config: FlowWebhook = parse_node_config(object, id, "webhook")?;
                config.validate(id)?;
            }
            "goto" => {
                let target = object
                    .get("target")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|target| !target.is_empty())
                    .ok_or_else(|| {
                        ApiError::BadRequest(format!(
                            "goto flow node `{id}` must define a non-empty target"
                        ))
                    })?;
                let _ = target;
            }
            other => {
                return Err(ApiError::BadRequest(format!(
                    "flow node `{id}` has unsupported type `{other}`"
                )));
            }
        }
        if let Some(next) = object.get("next")
            && !next.is_string()
        {
            return Err(ApiError::BadRequest(format!(
                "flow node `{id}` next must be a node id string"
            )));
        }
        if let Some(end) = object.get("end")
            && !end.is_boolean()
        {
            return Err(ApiError::BadRequest(format!(
                "flow node `{id}` end must be a boolean"
            )));
        }
        if let Some(transitions) = object.get("transitions")
            && !transitions
                .as_object()
                .is_some_and(|map| map.values().all(|target| target.is_string()))
        {
            return Err(ApiError::BadRequest(format!(
                "flow node `{id}` transitions must map intent to node id"
            )));
        }
    }
    for node in nodes {
        let object = node.as_object().expect("validated above");
        let id = object
            .get("id")
            .and_then(Value::as_str)
            .expect("validated above");
        for target in collect_node_references(object)? {
            if !ids.contains(&target) {
                return Err(ApiError::BadRequest(format!(
                    "flow node `{id}` references unknown node `{target}`"
                )));
            }
        }
    }
    validate_goto_cycles(nodes, &ids)?;
    if let Some(start) = content.get("start") {
        let start = start
            .as_str()
            .ok_or_else(|| ApiError::BadRequest("content.start must be a node id".to_string()))?;
        if !ids.contains(start) {
            return Err(ApiError::BadRequest(format!(
                "content.start references unknown node `{start}`"
            )));
        }
    }
    Ok(())
}

fn flow_node_prompt(object: &serde_json::Map<String, Value>) -> Option<&str> {
    ["prompt", "instructions", "text"]
        .into_iter()
        .find_map(|key| {
            object
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
        })
}

fn validate_global_exit(value: &Value) -> ApiResult<()> {
    match value {
        Value::String(text) if !text.trim().is_empty() => Ok(()),
        Value::Object(object) => {
            if flow_node_prompt(object).is_none() {
                return Err(ApiError::BadRequest(
                    "global_exit must define a non-empty prompt/instructions/text".to_string(),
                ));
            }
            if let Some(on_intent) = object.get("on_intent")
                && !on_intent
                    .as_object()
                    .is_some_and(|map| map.values().all(|value| value.is_string()))
            {
                return Err(ApiError::BadRequest(
                    "global_exit.on_intent must map intent to a message".to_string(),
                ));
            }
            Ok(())
        }
        _ => Err(ApiError::BadRequest(
            "global_exit must be a string or an object with prompt/instructions/text".to_string(),
        )),
    }
}

pub fn encode_json(value: &Value) -> ApiResult<String> {
    serde_json::to_string(value)
        .map_err(|e| ApiError::BadRequest(format!("invalid JSON content: {e}")))
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Campaign {
    pub tenant_id: i64,
    pub id: String,
    pub name: String,
    pub script_version_id: String,
    pub flow_version_id: Option<String>,
    pub status: String,
    pub caller_id: Option<String>,
    pub trunk: Option<String>,
    pub ring_timeout_secs: i64,
    pub max_concurrent: i64,
    pub max_attempts: i64,
    pub retry_delay_secs: i64,
    /// JSON-encoded `CallWindow`; `None` means dial at any time.
    pub call_window_json: Option<String>,
    /// Optional recording/consent disclosure that must be spoken at the start
    /// of the call; prepended to the compiled realtime instructions.
    pub consent_notice: Option<String>,
    /// Maximum dial launches per rolling minute; `None` means unlimited.
    pub max_calls_per_minute: Option<i64>,
    /// Tenant-wide frequency cap: do not dial the same phone within this many
    /// seconds, regardless of which campaign dialed it.
    pub contact_cooldown_secs: i64,
    /// A/B experiment arm B: when set and `variant_b_weight` (1..=99) selects
    /// the target, arm B uses this script version instead of the campaign's.
    pub variant_b_script_version_id: Option<String>,
    /// Optional flow version override for arm B.
    pub variant_b_flow_version_id: Option<String>,
    /// Percentage (0..=100) of targets routed to arm B; 0 disables the test.
    pub variant_b_weight: i64,
    /// Retain call rows/events for this many days; 0 disables cleanup.
    pub retention_days: i64,
    /// Dialing mode: `progressive` (fixed concurrency) or `predictive`
    /// (over-dial based on rolling answer rate with abandon-rate guard).
    pub dial_mode: String,
    /// Maximum over-dial factor used by predictive pacing (`1..=5`).
    pub predictive_max_factor: i64,
    /// Rolling window (seconds) used to estimate the answer rate.
    pub pacing_window_secs: i64,
    /// Rolling window (seconds) used for the abandon-rate guard.
    pub abandon_window_secs: i64,
    /// Maximum abandoned-call percentage (0..=100) before predictive pacing
    /// falls back to 1x concurrency.
    pub max_abandon_rate_pct: i64,
    /// Whether answer-machine detection is applied to this campaign.
    pub amd_enabled: i64,
    /// Optional voicemail-drop message recorded when AMD detects a machine.
    pub voicemail_drop: Option<String>,
    /// Whether a post-call summary/intent/quality record is generated.
    pub summary_enabled: i64,
    /// JSON-encoded [`QaRules`] used to constrain the post-call quality score
    /// (empty object / default rules = no constraint beyond 0..=100).
    pub qa_rules_json: String,
    /// Days to keep recording references; 0 keeps them until the campaign
    /// call/event retention cleanup removes the parent call.
    pub recording_retention_days: i64,
    pub start_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Daily dialing window expressed in the callee's local timezone as an offset
/// from UTC. `start_minute`/`end_minute` are minutes since local midnight; an
/// `end_minute <= start_minute` window wraps across midnight (e.g. 21:00-08:00).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallWindow {
    pub utc_offset_minutes: i32,
    pub start_minute: u32,
    pub end_minute: u32,
}

impl CallWindow {
    pub fn validate(&self) -> ApiResult<()> {
        if !(-720..=840).contains(&self.utc_offset_minutes) {
            return Err(ApiError::BadRequest(
                "call_window.utc_offset_minutes must be between -720 and 840".to_string(),
            ));
        }
        if self.start_minute >= 1440 || self.end_minute >= 1440 {
            return Err(ApiError::BadRequest(
                "call_window minutes must be between 0 and 1439".to_string(),
            ));
        }
        if self.start_minute == self.end_minute {
            return Err(ApiError::BadRequest(
                "call_window start_minute and end_minute must differ".to_string(),
            ));
        }
        Ok(())
    }

    fn minute_of_day(&self, now_ms: i64) -> i64 {
        let offset_ms = i64::from(self.utc_offset_minutes) * 60_000;
        let ms_into_day = (now_ms + offset_ms).rem_euclid(86_400_000);
        ms_into_day / 60_000
    }

    /// Whether `now_ms` falls inside the window.
    pub fn contains(&self, now_ms: i64) -> bool {
        let minute = self.minute_of_day(now_ms);
        let start = i64::from(self.start_minute);
        let end = i64::from(self.end_minute);
        if start < end {
            minute >= start && minute < end
        } else {
            minute >= start || minute < end
        }
    }

    /// Milliseconds until the window next opens; `None` when already inside.
    pub fn millis_until_open(&self, now_ms: i64) -> Option<i64> {
        if self.contains(now_ms) {
            return None;
        }
        let offset_ms = i64::from(self.utc_offset_minutes) * 60_000;
        let ms_into_day = (now_ms + offset_ms).rem_euclid(86_400_000);
        let start_ms = i64::from(self.start_minute) * 60_000;
        Some((start_ms - ms_into_day).rem_euclid(86_400_000))
    }
}

/// A single opening window for a `schedule` flow node. Times are minutes since
/// local midnight; `end_minute <= start_minute` wraps across midnight.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleWindow {
    pub start_minute: u32,
    pub end_minute: u32,
}

/// Business-hours / holiday routing rule for a `schedule` flow node.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowSchedule {
    pub utc_offset_minutes: i32,
    /// ISO weekdays to allow: 1=Monday .. 7=Sunday. Omitted = every day.
    #[serde(default)]
    pub days_of_week: Option<Vec<u8>>,
    pub open_windows: Vec<ScheduleWindow>,
    /// Holiday dates (`YYYY-MM-DD`) in local time.
    #[serde(default)]
    pub holidays: Vec<String>,
}

impl FlowSchedule {
    pub fn validate(&self) -> ApiResult<()> {
        if !(-720..=840).contains(&self.utc_offset_minutes) {
            return Err(ApiError::BadRequest(
                "schedule.utc_offset_minutes must be between -720 and 840".to_string(),
            ));
        }
        if self.open_windows.is_empty() {
            return Err(ApiError::BadRequest(
                "schedule.open_windows must contain at least one window".to_string(),
            ));
        }
        for window in &self.open_windows {
            if window.start_minute >= 1440 || window.end_minute >= 1440 {
                return Err(ApiError::BadRequest(
                    "schedule.open_windows minutes must be between 0 and 1439".to_string(),
                ));
            }
            if window.start_minute == window.end_minute {
                return Err(ApiError::BadRequest(
                    "schedule.open_windows start_minute and end_minute must differ".to_string(),
                ));
            }
        }
        if let Some(days) = &self.days_of_week {
            if days.is_empty() {
                return Err(ApiError::BadRequest(
                    "schedule.days_of_week must not be empty when provided".to_string(),
                ));
            }
            let mut seen = [false; 8];
            for day in days {
                if !(1..=7).contains(day) {
                    return Err(ApiError::BadRequest(
                        "schedule.days_of_week values must be between 1 and 7".to_string(),
                    ));
                }
                if seen[*day as usize] {
                    return Err(ApiError::BadRequest(
                        "schedule.days_of_week must not contain duplicates".to_string(),
                    ));
                }
                seen[*day as usize] = true;
            }
        }
        for holiday in &self.holidays {
            validate_ymd(holiday)?;
        }
        Ok(())
    }

    /// Whether `now_ms` (Unix milliseconds, UTC) falls inside an open window on
    /// a non-holiday allowed weekday in the schedule's local timezone.
    pub fn is_open(&self, now_ms: i64) -> bool {
        let offset_ms = i64::from(self.utc_offset_minutes) * 60_000;
        let local_ms = now_ms.saturating_add(offset_ms);
        let days = local_ms.div_euclid(86_400_000);
        let minute = local_ms.rem_euclid(86_400_000) / 60_000;
        // 1970-01-01 was a Thursday (ISO 4).
        let weekday = ((days + 3).rem_euclid(7) + 1) as u8;
        if let Some(days) = &self.days_of_week
            && !days.contains(&weekday)
        {
            return false;
        }
        if !self.holidays.is_empty() {
            let (year, month, day) = civil_from_days(days);
            let date = format!("{year:04}-{month:02}-{day:02}");
            if self.holidays.iter().any(|holiday| holiday == &date) {
                return false;
            }
        }
        self.open_windows.iter().any(|window| {
            let start = i64::from(window.start_minute);
            let end = i64::from(window.end_minute);
            if start < end {
                minute >= start && minute < end
            } else {
                minute >= start || minute < end
            }
        })
    }
}

fn parse_node_config<T: serde::de::DeserializeOwned>(
    object: &serde_json::Map<String, Value>,
    node_id: &str,
    node_type: &str,
) -> ApiResult<T> {
    let value = object.get(node_type).ok_or_else(|| {
        ApiError::BadRequest(format!(
            "{node_type} flow node `{node_id}` must define a `{node_type}` object"
        ))
    })?;
    serde_json::from_value(value.clone())
        .map_err(|e| ApiError::BadRequest(format!("{node_type} flow node `{node_id}`: {e}")))
}

fn require_node_next(
    object: &serde_json::Map<String, Value>,
    node_id: &str,
    node_type: &str,
) -> ApiResult<()> {
    match object.get("next").and_then(Value::as_str).map(str::trim) {
        Some(value) if !value.is_empty() => Ok(()),
        _ => Err(ApiError::BadRequest(format!(
            "{node_type} flow node `{node_id}` must define a non-empty `next`"
        ))),
    }
}

fn require_non_empty(value: &str, message: impl Into<String>) -> ApiResult<()> {
    if value.trim().is_empty() {
        return Err(ApiError::BadRequest(message.into()));
    }
    Ok(())
}

fn require_optional_non_empty(
    value: &Option<String>,
    message: impl Into<String>,
) -> ApiResult<()> {
    if let Some(value) = value {
        require_non_empty(value, message)?;
    }
    Ok(())
}

fn collect_node_references(
    object: &serde_json::Map<String, Value>,
) -> ApiResult<Vec<String>> {
    let mut refs = Vec::new();
    if let Some(next) = object.get("next").and_then(Value::as_str) {
        refs.push(next.to_string());
    }
    if let Some(transitions) = object.get("transitions").and_then(Value::as_object) {
        for target in transitions.values() {
            if let Some(target) = target.as_str() {
                refs.push(target.to_string());
            }
        }
    }
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let node_type = object
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("stage");
    match node_type {
        "schedule" => {
            for key in ["open_next", "closed_next"] {
                if let Some(target) = object.get(key).and_then(Value::as_str) {
                    refs.push(target.to_string());
                }
            }
        }
        "ivr_menu" => {
            let config: FlowIvrMenu = parse_node_config(object, id, "ivr_menu")?;
            if let Some(target) = &config.invalid_next {
                refs.push(target.clone());
            }
            if let Some(target) = &config.timeout_next {
                refs.push(target.clone());
            }
            for target in config.options.values() {
                refs.push(target.clone());
            }
        }
        "webhook" => {
            let config: FlowWebhook = parse_node_config(object, id, "webhook")?;
            if let Some(target) = &config.on_success {
                refs.push(target.clone());
            }
            if let Some(target) = &config.on_failure {
                refs.push(target.clone());
            }
        }
        "goto" => {
            if let Some(target) = object.get("target").and_then(Value::as_str) {
                refs.push(target.to_string());
            }
        }
        _ => {}
    }
    Ok(refs)
}

fn validate_goto_cycles(nodes: &[Value], ids: &std::collections::HashSet<String>) -> ApiResult<()> {
    let mut goto_targets: std::collections::HashMap<&str, &str> =
        std::collections::HashMap::new();
    for node in nodes {
        let object = node.as_object().expect("validated above");
        if object.get("type").and_then(Value::as_str) == Some("goto") {
            let id = object
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let target = object
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or_default();
            goto_targets.insert(id, target);
        }
    }
    for &start in goto_targets.keys() {
        let mut seen = std::collections::HashSet::new();
        let mut current = start;
        while let Some(&next) = goto_targets.get(current) {
            if !ids.contains(next) {
                break;
            }
            if !seen.insert(current) || next == start {
                return Err(ApiError::BadRequest(format!(
                    "goto flow node `{start}` participates in a goto cycle"
                )));
            }
            current = next;
        }
    }
    Ok(())
}

/// Campaign dialing mode. `progressive` and `predictive` are always available;
/// `preview`, `power` and `agentless` must be explicitly enabled through the
/// sidecar config `enabled_dial_modes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DialMode {
    /// Fixed `max_concurrent` automatic dialing.
    Progressive,
    /// Automatic dialing scaled by the rolling answer rate with an abandon
    /// guard that falls back to 1x concurrency.
    Predictive,
    /// Agent-paced manual dialing: the run loop never auto-dials; agents
    /// trigger individual targets via the preview dial endpoint.
    Preview,
    /// Agent-paced automatic dialing: one dial per available agent (bounded
    /// by `max_concurrent`).
    Power,
    /// Unattended automatic dialing with no agent requirement.
    Agentless,
}

impl DialMode {
    pub const ALL: [DialMode; 5] = [
        DialMode::Progressive,
        DialMode::Predictive,
        DialMode::Preview,
        DialMode::Power,
        DialMode::Agentless,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Progressive => "progressive",
            Self::Predictive => "predictive",
            Self::Preview => "preview",
            Self::Power => "power",
            Self::Agentless => "agentless",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == value)
    }

    /// Whether the run loop may claim and dial targets automatically.
    pub fn auto_dials(self) -> bool {
        !matches!(self, Self::Preview)
    }

    /// Whether pacing scales concurrency by the rolling answer rate.
    pub fn uses_predictive_pacing(self) -> bool {
        matches!(self, Self::Predictive)
    }
}

/// DTMF keypad menu node (`type: "ivr_menu"`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowIvrMenu {
    pub prompt: String,
    pub options: BTreeMap<String, String>,
    #[serde(default)]
    pub invalid_next: Option<String>,
    #[serde(default)]
    pub timeout_next: Option<String>,
    /// Consecutive invalid/timeout attempts before `timeout_next`/`invalid_next`
    /// is taken; default 3.
    #[serde(default)]
    pub max_retries: Option<u8>,
    /// Seconds to wait for a keypress; default 5.
    #[serde(default)]
    pub timeout_secs: Option<u32>,
}

impl FlowIvrMenu {
    pub const DEFAULT_TIMEOUT_SECS: u32 = 5;
    pub const DEFAULT_MAX_RETRIES: u8 = 3;

    pub fn timeout_secs(&self) -> u32 {
        self.timeout_secs.unwrap_or(Self::DEFAULT_TIMEOUT_SECS)
    }

    pub fn max_retries(&self) -> u8 {
        self.max_retries.unwrap_or(Self::DEFAULT_MAX_RETRIES)
    }

    pub fn validate(&self, id: &str) -> ApiResult<()> {
        require_non_empty(
            &self.prompt,
            format!("ivr_menu flow node `{id}` must define a non-empty prompt"),
        )?;
        if self.options.is_empty() {
            return Err(ApiError::BadRequest(format!(
                "ivr_menu flow node `{id}` must define at least one option"
            )));
        }
        for (key, target) in &self.options {
            if key.is_empty()
                || key.len() > 8
                || !key
                    .chars()
                    .all(|ch| ch.is_ascii_digit() || ch == '*' || ch == '#')
            {
                return Err(ApiError::BadRequest(format!(
                    "ivr_menu flow node `{id}` option `{key}` must be 1-8 DTMF characters (0-9, *, #)"
                )));
            }
            if target.trim().is_empty() {
                return Err(ApiError::BadRequest(format!(
                    "ivr_menu flow node `{id}` option `{key}` must reference a non-empty node id"
                )));
            }
        }
        require_optional_non_empty(
            &self.invalid_next,
            format!("ivr_menu flow node `{id}` invalid_next must not be empty"),
        )?;
        require_optional_non_empty(
            &self.timeout_next,
            format!("ivr_menu flow node `{id}` timeout_next must not be empty"),
        )?;
        if let Some(retries) = self.max_retries
            && retries > 5
        {
            return Err(ApiError::BadRequest(format!(
                "ivr_menu flow node `{id}` max_retries must be between 0 and 5"
            )));
        }
        if let Some(secs) = self.timeout_secs
            && !(1..=60).contains(&secs)
        {
            return Err(ApiError::BadRequest(format!(
                "ivr_menu flow node `{id}` timeout_secs must be between 1 and 60"
            )));
        }
        Ok(())
    }
}

/// Call queue node (`type: "queue"`). `next` is the fallback node when no
/// agent answers within `max_wait_secs`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowQueue {
    pub name: String,
    #[serde(default)]
    pub max_wait_secs: Option<u32>,
    #[serde(default)]
    pub priority: Option<u8>,
    #[serde(default)]
    pub music_on_hold: Option<bool>,
}

impl FlowQueue {
    pub const DEFAULT_MAX_WAIT_SECS: u32 = 300;
    pub const DEFAULT_PRIORITY: u8 = 5;

    pub fn max_wait_secs(&self) -> u32 {
        self.max_wait_secs.unwrap_or(Self::DEFAULT_MAX_WAIT_SECS)
    }

    pub fn priority(&self) -> u8 {
        self.priority.unwrap_or(Self::DEFAULT_PRIORITY)
    }

    pub fn music_on_hold(&self) -> bool {
        self.music_on_hold.unwrap_or(true)
    }

    pub fn validate(&self, id: &str) -> ApiResult<()> {
        require_non_empty(
            &self.name,
            format!("queue flow node `{id}` must define a non-empty name"),
        )?;
        if let Some(secs) = self.max_wait_secs
            && !(1..=3600).contains(&secs)
        {
            return Err(ApiError::BadRequest(format!(
                "queue flow node `{id}` max_wait_secs must be between 1 and 3600"
            )));
        }
        if let Some(priority) = self.priority
            && !(1..=9).contains(&priority)
        {
            return Err(ApiError::BadRequest(format!(
                "queue flow node `{id}` priority must be between 1 and 9"
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RingStrategy {
    RingAll,
    RoundRobin,
    LongestIdle,
}

impl RingStrategy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RingAll => "ring_all",
            Self::RoundRobin => "round_robin",
            Self::LongestIdle => "longest_idle",
        }
    }
}

/// Ring group node (`type: "ring_group"`). `next` is taken when no member
/// answers within `ring_timeout_secs`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowRingGroup {
    pub group: String,
    #[serde(default)]
    pub strategy: Option<RingStrategy>,
    #[serde(default)]
    pub ring_timeout_secs: Option<u32>,
    #[serde(default)]
    pub members: Vec<String>,
}

impl FlowRingGroup {
    pub const DEFAULT_RING_TIMEOUT_SECS: u32 = 20;

    pub fn strategy(&self) -> RingStrategy {
        self.strategy.unwrap_or(RingStrategy::RingAll)
    }

    pub fn ring_timeout_secs(&self) -> u32 {
        self.ring_timeout_secs
            .unwrap_or(Self::DEFAULT_RING_TIMEOUT_SECS)
    }

    pub fn validate(&self, id: &str) -> ApiResult<()> {
        require_non_empty(
            &self.group,
            format!("ring_group flow node `{id}` must define a non-empty group"),
        )?;
        if let Some(secs) = self.ring_timeout_secs
            && !(5..=120).contains(&secs)
        {
            return Err(ApiError::BadRequest(format!(
                "ring_group flow node `{id}` ring_timeout_secs must be between 5 and 120"
            )));
        }
        let mut seen = std::collections::HashSet::new();
        for member in &self.members {
            if member.trim().is_empty() {
                return Err(ApiError::BadRequest(format!(
                    "ring_group flow node `{id}` members must be non-empty"
                )));
            }
            if !seen.insert(member.as_str()) {
                return Err(ApiError::BadRequest(format!(
                    "ring_group flow node `{id}` members must not contain duplicates"
                )));
            }
        }
        Ok(())
    }
}

/// Directed / group call pickup node (`type: "pickup"`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowPickup {
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u32>,
}

impl FlowPickup {
    pub const DEFAULT_TIMEOUT_SECS: u32 = 10;

    pub fn timeout_secs(&self) -> u32 {
        self.timeout_secs.unwrap_or(Self::DEFAULT_TIMEOUT_SECS)
    }

    pub fn validate(&self, id: &str) -> ApiResult<()> {
        let target = self.target.as_deref().map(str::trim).unwrap_or_default();
        let group = self.group.as_deref().map(str::trim).unwrap_or_default();
        if target.is_empty() && group.is_empty() {
            return Err(ApiError::BadRequest(format!(
                "pickup flow node `{id}` must define a non-empty target or group"
            )));
        }
        if let Some(secs) = self.timeout_secs
            && !(1..=60).contains(&secs)
        {
            return Err(ApiError::BadRequest(format!(
                "pickup flow node `{id}` timeout_secs must be between 1 and 60"
            )));
        }
        Ok(())
    }
}

/// Voicemail node (`type: "voicemail"`). Terminal unless `next` is set.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowVoicemail {
    pub mailbox: String,
    #[serde(default)]
    pub greeting: Option<String>,
    #[serde(default)]
    pub email_notify: Option<bool>,
    #[serde(default)]
    pub max_secs: Option<u32>,
}

impl FlowVoicemail {
    pub const DEFAULT_MAX_SECS: u32 = 120;

    pub fn email_notify(&self) -> bool {
        self.email_notify.unwrap_or(false)
    }

    pub fn max_secs(&self) -> u32 {
        self.max_secs.unwrap_or(Self::DEFAULT_MAX_SECS)
    }

    pub fn validate(&self, id: &str) -> ApiResult<()> {
        require_non_empty(
            &self.mailbox,
            format!("voicemail flow node `{id}` must define a non-empty mailbox"),
        )?;
        require_optional_non_empty(
            &self.greeting,
            format!("voicemail flow node `{id}` greeting must not be empty"),
        )?;
        if let Some(secs) = self.max_secs
            && !(5..=600).contains(&secs)
        {
            return Err(ApiError::BadRequest(format!(
                "voicemail flow node `{id}` max_secs must be between 5 and 600"
            )));
        }
        Ok(())
    }
}

/// Call park node (`type: "park"`). Terminal unless `next` is set.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowPark {
    #[serde(default)]
    pub slot: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u32>,
    #[serde(default)]
    pub music_on_hold: Option<bool>,
}

impl FlowPark {
    pub const DEFAULT_TIMEOUT_SECS: u32 = 120;

    pub fn timeout_secs(&self) -> u32 {
        self.timeout_secs.unwrap_or(Self::DEFAULT_TIMEOUT_SECS)
    }

    pub fn music_on_hold(&self) -> bool {
        self.music_on_hold.unwrap_or(true)
    }

    pub fn validate(&self, id: &str) -> ApiResult<()> {
        if let Some(slot) = &self.slot {
            if slot.is_empty()
                || slot.len() > 8
                || !slot.chars().all(|ch| ch.is_ascii_alphanumeric())
            {
                return Err(ApiError::BadRequest(format!(
                    "park flow node `{id}` slot must be 1-8 alphanumeric characters"
                )));
            }
        }
        if let Some(secs) = self.timeout_secs
            && !(10..=600).contains(&secs)
        {
            return Err(ApiError::BadRequest(format!(
                "park flow node `{id}` timeout_secs must be between 10 and 600"
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingFormat {
    Wav,
    Mp3,
    Ogg,
}

impl RecordingFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Wav => "wav",
            Self::Mp3 => "mp3",
            Self::Ogg => "ogg",
        }
    }
}

/// Call recording node (`type: "record"`).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct FlowRecord {
    #[serde(default)]
    pub format: Option<RecordingFormat>,
    #[serde(default)]
    pub max_secs: Option<u32>,
    #[serde(default)]
    pub beep: Option<bool>,
}

impl FlowRecord {
    pub const DEFAULT_MAX_SECS: u32 = 300;

    pub fn format(&self) -> RecordingFormat {
        self.format.unwrap_or(RecordingFormat::Wav)
    }

    pub fn max_secs(&self) -> u32 {
        self.max_secs.unwrap_or(Self::DEFAULT_MAX_SECS)
    }

    pub fn beep(&self) -> bool {
        self.beep.unwrap_or(true)
    }

    pub fn validate(&self, id: &str) -> ApiResult<()> {
        if let Some(secs) = self.max_secs
            && !(1..=3600).contains(&secs)
        {
            return Err(ApiError::BadRequest(format!(
                "record flow node `{id}` max_secs must be between 1 and 3600"
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum WebhookMethod {
    Post,
    Put,
}

impl WebhookMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Post => "POST",
            Self::Put => "PUT",
        }
    }
}

/// Webhook node (`type: "webhook"`). Refers to a configured `integration`
/// name; raw URLs and credentials are rejected (`deny_unknown_fields`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowWebhook {
    pub integration: String,
    #[serde(default)]
    pub method: Option<WebhookMethod>,
    #[serde(default)]
    pub timeout_secs: Option<u32>,
    #[serde(default)]
    pub on_success: Option<String>,
    #[serde(default)]
    pub on_failure: Option<String>,
    #[serde(default)]
    pub payload_template: Option<String>,
    #[serde(default)]
    pub include_transcript: Option<bool>,
}

impl FlowWebhook {
    pub const DEFAULT_TIMEOUT_SECS: u32 = 5;
    pub const MAX_PAYLOAD_TEMPLATE_LEN: usize = 4096;

    pub fn method(&self) -> WebhookMethod {
        self.method.unwrap_or(WebhookMethod::Post)
    }

    pub fn timeout_secs(&self) -> u32 {
        self.timeout_secs.unwrap_or(Self::DEFAULT_TIMEOUT_SECS)
    }

    pub fn include_transcript(&self) -> bool {
        self.include_transcript.unwrap_or(false)
    }

    pub fn validate(&self, id: &str) -> ApiResult<()> {
        require_non_empty(
            &self.integration,
            format!("webhook flow node `{id}` must define a non-empty integration"),
        )?;
        if let Some(secs) = self.timeout_secs
            && !(1..=30).contains(&secs)
        {
            return Err(ApiError::BadRequest(format!(
                "webhook flow node `{id}` timeout_secs must be between 1 and 30"
            )));
        }
        if self.on_success.is_none() && self.on_failure.is_none() {
            return Err(ApiError::BadRequest(format!(
                "webhook flow node `{id}` must define on_success or on_failure"
            )));
        }
        require_optional_non_empty(
            &self.on_success,
            format!("webhook flow node `{id}` on_success must not be empty"),
        )?;
        require_optional_non_empty(
            &self.on_failure,
            format!("webhook flow node `{id}` on_failure must not be empty"),
        )?;
        if let Some(template) = &self.payload_template
            && template.len() > Self::MAX_PAYLOAD_TEMPLATE_LEN
        {
            return Err(ApiError::BadRequest(format!(
                "webhook flow node `{id}` payload_template exceeds {} bytes",
                Self::MAX_PAYLOAD_TEMPLATE_LEN
            )));
        }
        Ok(())
    }
}

fn validate_ymd(date: &str) -> ApiResult<()> {
    let invalid = || {
        ApiError::BadRequest(format!(
            "schedule.holidays entry `{date}` must be a valid YYYY-MM-DD date"
        ))
    };
    let bytes = date.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(invalid());
    }
    let digits = [&bytes[0..4], &bytes[5..7], &bytes[8..10]];
    let mut parsed = [0i64; 3];
    for (index, part) in digits.iter().enumerate() {
        if !part.iter().all(u8::is_ascii_digit) {
            return Err(invalid());
        }
        let text = std::str::from_utf8(part).map_err(|_| invalid())?;
        parsed[index] = text.parse::<i64>().map_err(|_| invalid())?;
    }
    let (year, month, day) = (parsed[0], parsed[1], parsed[2]);
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || day < 1 {
        return Err(invalid());
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let max_day = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if day > max_day {
        return Err(invalid());
    }
    Ok(())
}

/// Convert days since 1970-01-01 to a civil (year, month, day) date.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// Tenant-wide Do Not Call entry. An expired entry no longer suppresses calls.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct DncEntry {
    pub tenant_id: i64,
    pub phone: String,
    pub reason: String,
    pub expires_at: Option<i64>,
    pub created_at: i64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddDncRequest {
    pub phone: String,
    #[serde(default)]
    pub reason: String,
    /// Unix milliseconds; `None` keeps the entry until explicitly removed.
    #[serde(default)]
    pub expires_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct CampaignTarget {
    pub tenant_id: i64,
    pub id: String,
    pub campaign_id: String,
    pub phone: String,
    pub display_name: String,
    pub vars_json: String,
    pub status: String,
    pub attempts: i64,
    pub next_attempt_at: Option<i64>,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct CampaignCall {
    pub tenant_id: i64,
    pub id: String,
    pub campaign_id: String,
    pub target_id: String,
    pub rustpbx_call_id: Option<String>,
    pub session_id: Option<String>,
    pub status: String,
    /// A/B experiment arm this call belongs to (`a` or `b`).
    pub arm: String,
    /// 1-based dial attempt number for the target.
    pub attempt_no: i64,
    /// Answer-machine detection result: `human`, `machine` or `unknown`.
    pub amd_result: Option<String>,
    /// 1 when the call was abandoned (cancelled after ringing/answer).
    pub abandoned: i64,
    pub caller_id: Option<String>,
    pub callee: Option<String>,
    pub answered_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub failure_reason: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct CampaignCallSummary {
    pub tenant_id: i64,
    pub campaign_call_id: String,
    pub campaign_id: String,
    pub transcript_json: String,
    pub transcript_text: String,
    pub summary: String,
    pub intent: String,
    pub quality_score: i64,
    pub engine: String,
    /// JSON array of QA rule violation/flag strings (`[]` when clean).
    pub qa_flags_json: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Configurable post-call quality-inspection rules. Stored per campaign as
/// JSON (`campaign.qa_rules_json`) and applied to the summary/score generated
/// by `summary::generate_and_store`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaRules {
    /// Phrases that must appear in the transcript (case-insensitive substring).
    #[serde(default)]
    pub required_phrases: Vec<String>,
    /// Phrases that must NOT appear in the transcript (case-insensitive).
    #[serde(default)]
    pub forbidden_phrases: Vec<String>,
    /// Score penalty for each forbidden phrase found (0..=100, default 25).
    #[serde(default = "default_forbidden_penalty")]
    pub forbidden_penalty: i64,
    /// Score penalty for each missing required phrase (0..=100, default 10).
    #[serde(default = "default_missing_required_penalty")]
    pub missing_required_penalty: i64,
    /// Lower clamp applied to the final score (0..=100, default 0).
    #[serde(default)]
    pub min_score: i64,
    /// Upper clamp applied to the final score (0..=100, default 100).
    #[serde(default = "default_max_score")]
    pub max_score: i64,
}

fn default_forbidden_penalty() -> i64 {
    25
}

fn default_missing_required_penalty() -> i64 {
    10
}

fn default_max_score() -> i64 {
    100
}

impl Default for QaRules {
    fn default() -> Self {
        Self {
            required_phrases: Vec::new(),
            forbidden_phrases: Vec::new(),
            forbidden_penalty: default_forbidden_penalty(),
            missing_required_penalty: default_missing_required_penalty(),
            min_score: 0,
            max_score: default_max_score(),
        }
    }
}

impl QaRules {
    /// Validate bounds and phrase hygiene; returns normalized rules (trimmed,
    /// deduplicated phrases, preserving order).
    pub fn normalize_and_validate(mut self) -> crate::error::ApiResult<Self> {
        let normalize_phrases = |label: &str, phrases: Vec<String>| -> crate::error::ApiResult<Vec<String>> {
            if phrases.len() > 100 {
                return Err(crate::error::ApiError::BadRequest(format!(
                    "{label} must contain at most 100 phrases"
                )));
            }
            let mut out: Vec<String> = Vec::with_capacity(phrases.len());
            for phrase in phrases {
                let trimmed = phrase.trim();
                if trimmed.is_empty() {
                    return Err(crate::error::ApiError::BadRequest(format!(
                        "{label} must not contain blank phrases"
                    )));
                }
                if trimmed.chars().count() > 200 {
                    return Err(crate::error::ApiError::BadRequest(format!(
                        "{label} phrases must be at most 200 characters"
                    )));
                }
                if trimmed.chars().any(|ch| ch.is_control()) {
                    return Err(crate::error::ApiError::BadRequest(format!(
                        "{label} must not contain control characters"
                    )));
                }
                if !out.iter().any(|existing| existing.eq_ignore_ascii_case(trimmed)) {
                    out.push(trimmed.to_string());
                }
            }
            Ok(out)
        };
        self.required_phrases = normalize_phrases("required_phrases", self.required_phrases)?;
        self.forbidden_phrases = normalize_phrases("forbidden_phrases", self.forbidden_phrases)?;
        if !(0..=100).contains(&self.forbidden_penalty) {
            return Err(crate::error::ApiError::BadRequest(
                "forbidden_penalty must be between 0 and 100".to_string(),
            ));
        }
        if !(0..=100).contains(&self.missing_required_penalty) {
            return Err(crate::error::ApiError::BadRequest(
                "missing_required_penalty must be between 0 and 100".to_string(),
            ));
        }
        if !(0..=100).contains(&self.min_score) || !(0..=100).contains(&self.max_score) {
            return Err(crate::error::ApiError::BadRequest(
                "min_score and max_score must be between 0 and 100".to_string(),
            ));
        }
        if self.min_score > self.max_score {
            return Err(crate::error::ApiError::BadRequest(
                "min_score must not exceed max_score".to_string(),
            ));
        }
        Ok(self)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn from_json(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Self::default();
        }
        serde_json::from_str::<Self>(trimmed).unwrap_or_default()
    }
}

/// Recording reference captured from RWI (`record_end` / `record_stopped`)
/// for retention tracking and compliance export. The media file itself lives
/// on the RustPBX recording store; this row is the campaign-side record.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct CampaignRecording {
    pub tenant_id: i64,
    pub id: String,
    pub campaign_id: String,
    pub campaign_call_id: String,
    pub url: String,
    pub duration_secs: Option<i64>,
    pub file_size: Option<i64>,
    pub created_at: i64,
}

/// Stored pacing calibration baseline / history row.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct CampaignCalibration {
    pub tenant_id: i64,
    pub id: String,
    pub campaign_id: String,
    pub days: i64,
    pub sample_calls: i64,
    pub metrics_json: String,
    pub recommended_json: String,
    pub applied_json: String,
    pub previous_json: String,
    pub created_at: i64,
}

/// Request body for `PUT /campaigns/{id}/qa-rules`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateQaRulesRequest {
    #[serde(default)]
    pub qa_rules: Option<QaRules>,
    #[serde(default)]
    pub recording_retention_days: Option<i64>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct CampaignEvent {
    pub tenant_id: i64,
    pub id: i64,
    pub campaign_call_id: String,
    pub seq: i64,
    pub event_type: String,
    pub payload_json: String,
    pub created_at: i64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCampaignRequest {
    pub name: String,
    pub script_version_id: String,
    #[serde(default)]
    pub flow_version_id: Option<String>,
    #[serde(default)]
    pub caller_id: Option<String>,
    #[serde(default)]
    pub trunk: Option<String>,
    #[serde(default)]
    pub ring_timeout_secs: Option<i64>,
    #[serde(default)]
    pub max_concurrent: Option<i64>,
    /// Maximum dial attempts per target. Defaults to 1 (no retry).
    #[serde(default)]
    pub max_attempts: Option<i64>,
    /// Delay before a failed target becomes eligible to dial again.
    #[serde(default)]
    pub retry_delay_secs: Option<i64>,
    /// Daily dialing window; omitted means dial at any time.
    #[serde(default)]
    pub call_window: Option<CallWindow>,
    /// Consent/recording disclosure spoken at the start of every call.
    #[serde(default)]
    pub consent_notice: Option<String>,
    /// Maximum dial launches per rolling minute (call pacing).
    #[serde(default)]
    pub max_calls_per_minute: Option<i64>,
    /// Tenant-wide frequency cap for the same phone number, in seconds.
    #[serde(default)]
    pub contact_cooldown_secs: Option<i64>,
    /// A/B experiment: route a percentage of targets to an alternate script.
    #[serde(default)]
    pub variant_b: Option<VariantBConfig>,
    /// Days to keep call records/events; 0 disables retention cleanup.
    #[serde(default)]
    pub retention_days: Option<i64>,
    /// Dialing mode: `progressive` (default) or `predictive`.
    #[serde(default)]
    pub dial_mode: Option<String>,
    /// Predictive over-dial cap factor (`1..=5`, default 2).
    #[serde(default)]
    pub predictive_max_factor: Option<i64>,
    /// Answer-rate rolling window in seconds (default 300).
    #[serde(default)]
    pub pacing_window_secs: Option<i64>,
    /// Abandon-rate rolling window in seconds (default 1800).
    #[serde(default)]
    pub abandon_window_secs: Option<i64>,
    /// Abandon-rate guard threshold in percent (default 3).
    #[serde(default)]
    pub max_abandon_rate_pct: Option<i64>,
    /// Enable AMD handling (default true).
    #[serde(default)]
    pub amd_enabled: Option<bool>,
    /// Voicemail-drop text recorded when AMD detects a machine.
    #[serde(default)]
    pub voicemail_drop: Option<String>,
    /// Enable post-call summary/intent/quality generation (default true).
    #[serde(default)]
    pub summary_enabled: Option<bool>,
    /// Optional QA rules enforced on the generated summary score.
    #[serde(default)]
    pub qa_rules: Option<QaRules>,
    /// Days to keep recording references; 0 keeps them with the call record.
    #[serde(default)]
    pub recording_retention_days: Option<i64>,
    /// Unix milliseconds. When set to a future time the campaign is created
    /// in `scheduled` state; `start` still launches it explicitly.
    #[serde(default)]
    pub start_at: Option<i64>,
}

/// Alternate arm of an A/B experiment. Targets are assigned deterministically
/// (by phone hash) so retries stay in the same arm.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VariantBConfig {
    pub script_version_id: String,
    #[serde(default)]
    pub flow_version_id: Option<String>,
    /// Percentage of targets routed to arm B (1..=99).
    pub weight: i64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetInput {
    pub phone: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub vars: Value,
}

/// FTP CSV import request. The server connects to the FTP URL, downloads the
/// CSV and imports it with the same rules as the HTTP CSV endpoint.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FtpImportRequest {
    pub url: String,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

/// External AMD report for one call.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AmdReportRequest {
    pub result: String,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Body of the internal failure callback. `tenant_id` is deliberately absent:
/// it is resolved server-side from `call_id`, never trusted from the caller.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FailureWebhookRequest {
    /// Campaign call id, RustPBX wire call id, or session id.
    pub call_id: String,
    pub event_type: String,
    /// Idempotency key supplied by the upstream system.
    pub external_id: String,
    #[serde(default)]
    pub payload: Value,
}

/// Normalize a phone number for dedupe/DNC matching: trims, keeps a leading
/// `+` and digits only (drops spaces, dashes, parentheses and dots).
pub fn normalize_phone(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut out = String::with_capacity(trimmed.len());
    for (index, ch) in trimmed.chars().enumerate() {
        match ch {
            '+' if index == 0 => out.push('+'),
            '0'..='9' => out.push(ch),
            _ => {}
        }
    }
    if out == "+" { String::new() } else { out }
}

/// Validate and normalize a phone number. E.164 allows at most 15 digits; a
/// bare `+` or fewer than 3 digits is rejected.
pub fn validate_phone(raw: &str) -> ApiResult<String> {
    let phone = normalize_phone(raw);
    let digits = phone.chars().filter(char::is_ascii_digit).count();
    if !(3..=15).contains(&digits) {
        return Err(ApiError::BadRequest(format!("invalid phone number: {raw}")));
    }
    Ok(phone)
}

pub fn validate_targets(targets: &[TargetInput]) -> ApiResult<()> {
    if targets.is_empty() {
        return Err(ApiError::BadRequest(
            "targets must contain at least one entry".to_string(),
        ));
    }
    for target in targets {
        validate_phone(&target.phone)?;
        if !target.vars.is_object() {
            return Err(ApiError::BadRequest(
                "target.vars must be an object".to_string(),
            ));
        }
    }
    Ok(())
}
