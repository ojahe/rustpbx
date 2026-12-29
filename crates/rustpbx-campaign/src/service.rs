use crate::{
    amd, billing, compile,
    error::{ApiError, ApiResult},
    models::{CallWindow, Campaign, CampaignTarget, now_ms},
    outbound, pacing, repository as repo,
    state::CampaignState,
    summary,
};
use serde_json::{Map, Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};
use uuid::Uuid;

#[derive(Default, Clone)]
struct DialOutcome {
    answered: bool,
    answered_at_ms: Option<i64>,
    ended_at_ms: Option<i64>,
    failure_reason: Option<String>,
    hangup_without_answer: bool,
}

fn parse_call_window(campaign: &Campaign) -> Option<CallWindow> {
    campaign
        .call_window_json
        .as_deref()
        .and_then(|raw| serde_json::from_str(raw).ok())
}

/// Deterministic A/B bucket (0..100) from campaign id + phone (FNV-1a), so a
/// target stays in the same arm across retries.
fn variant_bucket(campaign_id: &str, phone: &str) -> i64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in campaign_id
        .as_bytes()
        .iter()
        .chain(b":".iter())
        .chain(phone.as_bytes())
    {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (hash % 100) as i64
}

fn experiment_arm(campaign: &Campaign, phone: &str) -> &'static str {
    if campaign.variant_b_weight > 0
        && campaign.variant_b_script_version_id.is_some()
        && variant_bucket(&campaign.id, phone) < campaign.variant_b_weight
    {
        "b"
    } else {
        "a"
    }
}

struct RateWait {
    cancelled: bool,
    waited_ms: Option<u64>,
}

/// Wait until fewer than `limit` dials happened in the last 60 seconds, then
/// record a slot.
async fn wait_for_rate_slot(
    window: &mut VecDeque<i64>,
    limit: i64,
    cancel: &CancellationToken,
) -> RateWait {
    let started = std::time::Instant::now();
    loop {
        if cancel.is_cancelled() {
            return RateWait {
                cancelled: true,
                waited_ms: None,
            };
        }
        let now = now_ms();
        while window
            .front()
            .is_some_and(|ts| now.saturating_sub(*ts) >= 60_000)
        {
            window.pop_front();
        }
        if (window.len() as i64) < limit {
            window.push_back(now);
            let waited = started.elapsed().as_millis() as u64;
            return RateWait {
                cancelled: false,
                waited_ms: if waited > 0 { Some(waited) } else { None },
            };
        }
        let oldest = *window.front().unwrap_or(&now);
        let wait_ms = (oldest + 60_000 - now).max(1) as u64;
        tokio::select! {
            _ = cancel.cancelled() => return RateWait { cancelled: true, waited_ms: None },
            _ = tokio::time::sleep(Duration::from_millis(wait_ms)) => {}
        }
    }
}

struct ActiveGuard(Arc<AtomicI64>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// How often the scheduler scans for scheduled campaigns whose start time has
/// arrived. Kept small so "start at" is responsive without hammering the DB.
const SCHEDULER_TICK: Duration = Duration::from_secs(1);

pub async fn start(state: &CampaignState, tenant_id: i64, campaign_id: &str) -> ApiResult<()> {
    state.ensure_migrated().await?;
    if !billing::quota_available(&state.pool, tenant_id).await? {
        return Err(ApiError::QuotaExceeded);
    }
    let campaign = repo::get_campaign(&state.pool, tenant_id, campaign_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if campaign.status == "running" {
        return Err(ApiError::Conflict(
            "campaign is already running".to_string(),
        ));
    }
    if campaign.max_concurrent <= 0 {
        return Err(ApiError::BadRequest(
            "campaign.max_concurrent must be greater than zero".to_string(),
        ));
    }
    validate_version_refs(state, tenant_id, &campaign).await?;

    let key = (tenant_id, campaign_id.to_string());
    let cancel = {
        let mut runs = state.runs.lock().expect("run registry lock");
        if runs.contains_key(&key) {
            return Err(ApiError::Conflict(
                "campaign is still winding down; retry shortly".to_string(),
            ));
        }
        let cancel = CancellationToken::new();
        runs.insert(key.clone(), cancel.clone());
        cancel
    };

    // Preserve start_at (the planned time); do not overwrite it with the
    // actual start time. ended_at is cleared in case this is a resume.
    if let Err(error) =
        repo::set_campaign_status(&state.pool, tenant_id, campaign_id, "running", None, None).await
    {
        state.runs.lock().expect("run registry lock").remove(&key);
        return Err(error);
    }

    let task_state = state.clone();
    let task_campaign_id = campaign_id.to_string();
    tokio::spawn(async move {
        run_loop(task_state, tenant_id, task_campaign_id, cancel).await;
    });
    Ok(())
}

/// Manually dial one pending target for a running `preview` campaign.
/// Claims the target, reserves quota, and launches the normal dial task in the
/// background; the caller receives the accepted target id immediately.
pub async fn dial_preview_target(
    state: &CampaignState,
    tenant_id: i64,
    campaign_id: &str,
    target_id: &str,
) -> ApiResult<Value> {
    state.ensure_migrated().await?;
    let campaign = repo::get_campaign(&state.pool, tenant_id, campaign_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if campaign.dial_mode != crate::models::DialMode::Preview.as_str() {
        return Err(ApiError::BadRequest(
            "preview dialing requires dial_mode=preview".to_string(),
        ));
    }
    if campaign.status != "running" {
        return Err(ApiError::BadRequest(
            "campaign must be running for preview dialing".to_string(),
        ));
    }
    let cancel = state
        .runs
        .lock()
        .expect("run registry lock")
        .get(&(tenant_id, campaign_id.to_string()))
        .cloned()
        .ok_or_else(|| ApiError::BadRequest("campaign has no active run".to_string()))?;
    let cooldown_ms = campaign.contact_cooldown_secs.max(0) * 1000;
    let target = repo::claim_target_by_id(
        &state.pool,
        tenant_id,
        campaign_id,
        target_id,
        cooldown_ms,
    )
    .await?
    .ok_or_else(|| {
        ApiError::BadRequest(
            "target is not dialable (not pending, on contact cooldown, or suppressed)"
                .to_string(),
        )
    })?;
    let trunk = campaign.trunk.as_deref().unwrap_or("default");
    let reservation_micros = billing::reservation_estimate(
        &state.pool,
        tenant_id,
        trunk,
        &target.phone,
        state.config.billing_reservation_secs,
    )
    .await?;
    if reservation_micros > 0
        && !billing::reserve_quota(&state.pool, tenant_id, reservation_micros).await?
    {
        repo::release_claimed_target(&state.pool, tenant_id, &target.id, "quota_reserved").await?;
        return Err(ApiError::BadRequest(
            "tenant billing quota exhausted".to_string(),
        ));
    }
    let task_state = state.clone();
    let task_campaign_id = campaign_id.to_string();
    let task_target_id = target.id.clone();
    let spawn_target_id = task_target_id.clone();
    tokio::spawn(async move {
        let result = process_target(
            &task_state,
            tenant_id,
            &task_campaign_id,
            &target,
            &cancel,
        )
        .await;
        if reservation_micros > 0
            && let Err(error) =
                billing::release_quota(&task_state.pool, tenant_id, reservation_micros).await
        {
            warn!(%error, "failed to release preview dial quota reservation");
        }
        if let Err(error) = result {
            let message = error.to_string();
            warn!(%message, target_id = %spawn_target_id, "preview campaign target failed");
            let _ = repo::set_target_status(
                &task_state.pool,
                tenant_id,
                &spawn_target_id,
                "failed",
                Some(&message),
            )
            .await;
        }
    });
    Ok(json!({
        "campaign_id": campaign_id,
        "target_id": task_target_id,
        "status": "dialing",
    }))
}

/// Background scheduler: periodically start campaigns whose `start_at` has
/// arrived. Runs inside the caller's tokio runtime; each due campaign goes
/// through `service::start`, so tenant scoping and validation are identical to
/// a manual start. Spawned once from `CampaignState::new` when enabled.
pub async fn run_scheduler(state: CampaignState) {
    let mut ticker = tokio::time::interval(SCHEDULER_TICK);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker.tick().await; // consume the immediate first tick
    let mut ticks: u64 = 0;
    loop {
        ticker.tick().await;
        // The scheduler can tick before any HTTP request initialized the
        // schema (migrations run lazily on first use); run them here so a
        // scheduled campaign is never missed on a fresh database.
        if let Err(error) = state.ensure_migrated().await {
            warn!(%error, "campaign scheduler migration failed");
            continue;
        }
        ticks += 1;
        // Retention cleanup once a minute (cheap query returning only
        // campaigns with retention_days > 0).
        if ticks % 60 == 0 {
            if let Err(error) = repo::purge_expired_calls(&state.pool, now_ms()).await {
                warn!(%error, "campaign retention cleanup failed");
            }
            if let Err(error) = repo::purge_expired_recordings(&state.pool, now_ms()).await {
                warn!(%error, "campaign recording retention cleanup failed");
            }
        }
        let due = match repo::list_due_scheduled(&state.pool, now_ms()).await {
            Ok(due) => due,
            Err(error) => {
                warn!(%error, "campaign scheduler failed to scan scheduled campaigns");
                continue;
            }
        };
        for (tenant_id, campaign_id) in due {
            // Conflicts (already running / winding down) are expected on races
            // with a manual start and are not an error worth logging loudly.
            if let Err(error) = start(&state, tenant_id, &campaign_id).await {
                debug!(%tenant_id, %campaign_id, %error, "scheduled campaign start skipped");
            }
        }
    }
}

pub async fn pause(state: &CampaignState, tenant_id: i64, campaign_id: &str) -> ApiResult<()> {
    let key = (tenant_id, campaign_id.to_string());
    if let Some(cancel) = state.runs.lock().expect("run registry lock").get(&key) {
        cancel.cancel();
    }
    repo::set_campaign_status(&state.pool, tenant_id, campaign_id, "paused", None, None).await
}

pub async fn cancel(state: &CampaignState, tenant_id: i64, campaign_id: &str) -> ApiResult<()> {
    let key = (tenant_id, campaign_id.to_string());
    if let Some(cancel) = state.runs.lock().expect("run registry lock").get(&key) {
        cancel.cancel();
    }
    repo::set_campaign_status(
        &state.pool,
        tenant_id,
        campaign_id,
        "cancelled",
        None,
        Some(now_ms()),
    )
    .await
}

async fn validate_version_refs(
    state: &CampaignState,
    tenant_id: i64,
    campaign: &Campaign,
) -> ApiResult<()> {
    repo::get_script_version_record(&state.pool, tenant_id, &campaign.script_version_id)
        .await?
        .ok_or_else(|| ApiError::BadRequest("script_version_id not found in tenant".to_string()))?;
    let flow_json = if let Some(flow_version_id) = &campaign.flow_version_id {
        let version = repo::get_flow_version_record(&state.pool, tenant_id, flow_version_id)
            .await?
            .ok_or_else(|| {
                ApiError::BadRequest("flow_version_id not found in tenant".to_string())
            })?;
        Some(version.content_json)
    } else {
        None
    };
    if let Some(script_version_id) = &campaign.variant_b_script_version_id {
        repo::get_script_version_record(&state.pool, tenant_id, script_version_id)
            .await?
            .ok_or_else(|| {
                ApiError::BadRequest("variant_b_script_version_id not found in tenant".to_string())
            })?;
    }
    if let Some(flow_version_id) = &campaign.variant_b_flow_version_id {
        repo::get_flow_version_record(&state.pool, tenant_id, flow_version_id)
            .await?
            .ok_or_else(|| {
                ApiError::BadRequest("variant_b_flow_version_id not found in tenant".to_string())
            })?;
    }
    validate_preset(&state.config.allowed_presets, flow_json.as_deref())?;
    Ok(())
}

/// The realtime preset is a server-side configuration asset. When the operator
/// configured an allow-list, a campaign must reference one of those presets;
/// otherwise `start` fails loudly instead of letting the call fail at answer.
fn validate_preset(allowed: &[String], flow_json: Option<&str>) -> ApiResult<()> {
    if allowed.is_empty() {
        return Ok(());
    }
    let preset = match flow_json {
        Some(json) => {
            let value: Value = serde_json::from_str(json)
                .map_err(|e| ApiError::BadRequest(format!("invalid flow version JSON: {e}")))?;
            value
                .get("preset")
                .and_then(Value::as_str)
                .unwrap_or("sales_realtime")
                .to_string()
        }
        None => "sales_realtime".to_string(), // default flow used when no explicit version
    };
    if !allowed.iter().any(|p| p == &preset) {
        return Err(ApiError::BadRequest(format!(
            "flow preset `{preset}` is not in the configured allowed_presets"
        )));
    }
    Ok(())
}

async fn run_loop(
    state: CampaignState,
    tenant_id: i64,
    campaign_id: String,
    cancel: CancellationToken,
) {
    let campaign = match repo::get_campaign(&state.pool, tenant_id, &campaign_id).await {
        Ok(Some(campaign)) => campaign,
        Ok(None) => return,
        Err(error) => {
            tracing::error!(%error, "campaign lookup failed in run loop");
            return;
        }
    };
    // Track in-flight targets so we never declare the campaign completed (or
    // drop the cancel token) while dials are still running. `active` counts
    // running dial tasks; the effective cap comes from the pacing decision.
    let mut in_flight: JoinSet<()> = JoinSet::new();
    let mut dial_window: VecDeque<i64> = VecDeque::new();
    let active = Arc::new(AtomicI64::new(0));
    let mut last_decision: Option<pacing::PacingDecision> = None;
    let mut last_refresh: i64 = 0;
    let mut quota_blocked = false;

    loop {
        if cancel.is_cancelled() {
            break;
        }
        // Compliance: only dial inside the campaign's callable window. If the
        // window is closed, sleep until it opens again (cancellation wakes us).
        if let Some(window) = parse_call_window(&campaign)
            && let Some(wait_ms) = window.millis_until_open(now_ms())
        {
            let wait = Duration::from_millis(wait_ms.max(1) as u64);
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(wait) => continue,
            }
        }
        while in_flight.try_join_next().is_some() {}

        // Refresh the pacing decision at most twice a second.
        let now = now_ms();
        if last_decision.is_none() || now.saturating_sub(last_refresh) >= 500 {
            let pacing_start = now - campaign.pacing_window_secs.max(1) * 1000;
            let abandon_start = now - campaign.abandon_window_secs.max(1) * 1000;
            let window =
                repo::campaign_window_stats(&state.pool, tenant_id, &campaign_id, pacing_start)
                    .await
                    .unwrap_or_default();
            let abandon_window = if campaign.abandon_window_secs == campaign.pacing_window_secs {
                window
            } else {
                repo::campaign_window_stats(&state.pool, tenant_id, &campaign_id, abandon_start)
                    .await
                    .unwrap_or_default()
            };
            let decision = pacing::decide(&campaign, &window, &abandon_window);
            let previous = last_decision.replace(decision.clone());
            if let Some(previous) = previous {
                if decision.guard_active && !previous.guard_active {
                    let _ = repo::record_pacing_event(
                        &state.pool,
                        tenant_id,
                        &campaign_id,
                        "abandon_guard",
                        &json!({
                            "abandon_rate": decision.abandon_rate,
                            "max_abandon_rate_pct": campaign.max_abandon_rate_pct,
                            "effective_concurrency": decision.effective_concurrency,
                        }),
                    )
                    .await;
                }
                if decision.effective_concurrency != previous.effective_concurrency {
                    let _ = repo::record_pacing_event(
                        &state.pool,
                        tenant_id,
                        &campaign_id,
                        "predictive_adjust",
                        &json!({
                            "previous": previous.effective_concurrency,
                            "effective_concurrency": decision.effective_concurrency,
                            "answer_rate": decision.answer_rate,
                        }),
                    )
                    .await;
                }
            } else if decision.guard_active {
                let _ = repo::record_pacing_event(
                    &state.pool,
                    tenant_id,
                    &campaign_id,
                    "abandon_guard",
                    &json!({
                        "abandon_rate": decision.abandon_rate,
                        "max_abandon_rate_pct": campaign.max_abandon_rate_pct,
                        "effective_concurrency": decision.effective_concurrency,
                    }),
                )
                .await;
            }
            last_refresh = now;
        }
        let decision = last_decision
            .clone()
            .expect("pacing decision initialized above");
        if !decision.auto_dial {
            // Preview mode: no automatic dialing. Stay alive while targets are
            // pending or being dialed manually through the preview endpoint.
            if active.load(Ordering::SeqCst) == 0 {
                match repo::count_unfinished_targets(&state.pool, tenant_id, &campaign_id).await {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(error) => {
                        tracing::error!(%error, "failed to count outstanding preview targets");
                        break;
                    }
                }
            }
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = in_flight.join_next() => {},
                _ = tokio::time::sleep(Duration::from_millis(500)) => {},
            }
            continue;
        }
        let cap = decision.effective_concurrency.max(1);
        if active.load(Ordering::SeqCst) >= cap {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = in_flight.join_next() => {},
                _ = tokio::time::sleep(Duration::from_millis(500)) => {},
            }
            continue;
        }
        // Billing gate: never launch a new dial after the tenant quota is
        // exhausted. In-flight dials finish and settle; the campaign pauses.
        match billing::quota_available(&state.pool, tenant_id).await {
            Ok(true) => {}
            Ok(false) => {
                quota_blocked = true;
                let _ = repo::record_pacing_event(
                    &state.pool,
                    tenant_id,
                    &campaign_id,
                    "quota_exhausted",
                    &json!({ "reason": "tenant billing quota exhausted" }),
                )
                .await;
                break;
            }
            Err(error) => {
                quota_blocked = true;
                warn!(%error, "campaign quota check failed; pausing dialing");
                break;
            }
        }
        // Pacing: cap dial launches per rolling minute when configured.
        if let Some(limit) = campaign.max_calls_per_minute.filter(|limit| *limit > 0) {
            let outcome = wait_for_rate_slot(&mut dial_window, limit, &cancel).await;
            if outcome.cancelled {
                break;
            }
            if let Some(waited_ms) = outcome.waited_ms
                && let Err(error) = repo::record_pacing_event(
                    &state.pool,
                    tenant_id,
                    &campaign_id,
                    "rate_limit",
                    &json!({ "wait_ms": waited_ms, "limit_per_minute": limit }),
                )
                .await
            {
                warn!(%error, "failed to record rate-limit pacing event");
            }
        }
        let cooldown_ms = campaign.contact_cooldown_secs.max(0) * 1000;
        let target = match repo::claim_next_target_with_cooldown(
            &state.pool,
            tenant_id,
            &campaign_id,
            cooldown_ms,
        )
        .await
        {
            Ok(Some(target)) => target,
            Ok(None) => break,
            Err(error) => {
                tracing::error!(%error, "failed to claim campaign target");
                break;
            }
        };

        // Reserve quota for the estimated call cost before launching the dial.
        // A failed reservation returns the target to the queue without
        // consuming an attempt and pauses the campaign.
        let trunk = campaign.trunk.as_deref().unwrap_or("default");
        let reservation_micros = match billing::reservation_estimate(
            &state.pool,
            tenant_id,
            trunk,
            &target.phone,
            state.config.billing_reservation_secs,
        )
        .await
        {
            Ok(amount) => amount,
            Err(error) => {
                let _ = repo::release_claimed_target(
                    &state.pool,
                    tenant_id,
                    &target.id,
                    "reservation_error",
                )
                .await;
                quota_blocked = true;
                warn!(%error, "campaign quota reservation estimate failed; pausing dialing");
                break;
            }
        };
        if reservation_micros > 0 {
            match billing::reserve_quota(&state.pool, tenant_id, reservation_micros).await {
                Ok(true) => {}
                Ok(false) => {
                    let _ = repo::release_claimed_target(
                        &state.pool,
                        tenant_id,
                        &target.id,
                        "quota_reserved",
                    )
                    .await;
                    quota_blocked = true;
                    let _ = repo::record_pacing_event(
                        &state.pool,
                        tenant_id,
                        &campaign_id,
                        "quota_exhausted",
                        &json!({
                            "reason": "insufficient quota for call reservation",
                            "reservation_micros": reservation_micros,
                        }),
                    )
                    .await;
                    break;
                }
                Err(error) => {
                    let _ = repo::release_claimed_target(
                        &state.pool,
                        tenant_id,
                        &target.id,
                        "reservation_error",
                    )
                    .await;
                    quota_blocked = true;
                    warn!(%error, "campaign quota reservation failed; pausing dialing");
                    break;
                }
            }
        }

        active.fetch_add(1, Ordering::SeqCst);
        let active_guard = ActiveGuard(Arc::clone(&active));
        let task_state = state.clone();
        let task_campaign_id = campaign_id.clone();
        let task_cancel = cancel.clone();
        in_flight.spawn(async move {
            let _guard = active_guard;
            let result = process_target(
                &task_state,
                tenant_id,
                &task_campaign_id,
                &target,
                &task_cancel,
            )
            .await;
            if reservation_micros > 0
                && let Err(error) =
                    billing::release_quota(&task_state.pool, tenant_id, reservation_micros).await
            {
                warn!(%error, "failed to release campaign quota reservation");
            }
            if let Err(error) = result {
                let message = error.to_string();
                warn!(%message, target_id = %target.id, "campaign target failed");
                // process_target writes the terminal call/target states itself;
                // this is a last-resort guard in case it bailed before that.
                let _ = repo::set_target_status(
                    &task_state.pool,
                    tenant_id,
                    &target.id,
                    "failed",
                    Some(&message),
                )
                .await;
            }
        });
    }

    // Wait for every in-flight dial to reach a terminal state before deciding
    // the campaign's final status. Cancellation is cooperative: in-flight
    // process_target tasks observe the token and settle on their own.
    while in_flight.join_next().await.is_some() {}

    if quota_blocked && !cancel.is_cancelled() {
        if let Err(error) =
            repo::set_campaign_status(&state.pool, tenant_id, &campaign_id, "paused", None, None)
                .await
        {
            tracing::error!(%error, "failed to pause campaign after quota exhaustion");
        }
    } else if !cancel.is_cancelled()
        && let Err(error) = repo::set_campaign_status(
            &state.pool,
            tenant_id,
            &campaign_id,
            "completed",
            None,
            Some(now_ms()),
        )
        .await
    {
        tracing::error!(%error, "failed to complete campaign");
    }
    // Only now is it safe to drop the token: pause/cancel look it up by key,
    // and removing it earlier made them ineffective against live dials.
    state
        .runs
        .lock()
        .expect("run registry lock")
        .remove(&(tenant_id, campaign_id));
}

async fn process_target(
    state: &CampaignState,
    tenant_id: i64,
    campaign_id: &str,
    target: &CampaignTarget,
    cancel: &CancellationToken,
) -> ApiResult<()> {
    let call_id = Uuid::new_v4().to_string();
    let rustpbx_call_id = format!("campaign-call-{call_id}");
    let session_id = format!("campaign-{call_id}");
    let now = now_ms();
    let campaign = repo::get_campaign(&state.pool, tenant_id, campaign_id)
        .await?
        .ok_or(ApiError::NotFound)?;

    let arm = experiment_arm(&campaign, &target.phone).to_string();
    let call = crate::models::CampaignCall {
        tenant_id,
        id: call_id.clone(),
        campaign_id: campaign_id.to_string(),
        target_id: target.id.clone(),
        rustpbx_call_id: Some(rustpbx_call_id.clone()),
        session_id: Some(session_id.clone()),
        status: "originating".to_string(),
        arm,
        attempt_no: target.attempts + 1,
        amd_result: None,
        abandoned: 0,
        caller_id: campaign.caller_id.clone(),
        callee: Some(target.phone.clone()),
        answered_at: None,
        ended_at: None,
        failure_reason: None,
        created_at: now,
        updated_at: now,
    };
    repo::insert_call(&state.pool, &call).await?;
    state.subscribe_rwi_call(&rustpbx_call_id);

    let result = run_dial(
        state,
        tenant_id,
        campaign,
        target,
        &call_id,
        &rustpbx_call_id,
        &session_id,
        now,
        cancel,
    )
    .await;
    if let Err(error) = &result {
        let _ = repo::set_call_result(
            &state.pool,
            tenant_id,
            &call_id,
            "failed",
            Some(&rustpbx_call_id),
            None,
            Some(now_ms()),
            Some(&error.to_string()),
        )
        .await;
    }
    result
}

#[allow(clippy::too_many_arguments)]
async fn run_dial(
    state: &CampaignState,
    tenant_id: i64,
    campaign: Campaign,
    target: &CampaignTarget,
    call_id: &str,
    rustpbx_call_id: &str,
    session_id: &str,
    started_at_ms: i64,
    cancel: &CancellationToken,
) -> ApiResult<()> {
    // A/B experiment: arm B may override the script and/or flow version. The
    // assignment is deterministic per phone so retries stay in the same arm.
    let arm = experiment_arm(&campaign, &target.phone);
    let script_version_id = if arm == "b" {
        campaign
            .variant_b_script_version_id
            .as_deref()
            .unwrap_or(&campaign.script_version_id)
    } else {
        &campaign.script_version_id
    };
    let flow_version_id: Option<&str> = if arm == "b" {
        campaign
            .variant_b_flow_version_id
            .as_deref()
            .or(campaign.flow_version_id.as_deref())
    } else {
        campaign.flow_version_id.as_deref()
    };
    let script_version = repo::get_script_version_record(&state.pool, tenant_id, script_version_id)
        .await?
        .ok_or_else(|| ApiError::BadRequest("script_version_id not found".to_string()))?;
    let flow_version = match flow_version_id {
        Some(id) => Some(
            repo::get_flow_version_record(&state.pool, tenant_id, id)
                .await?
                .ok_or_else(|| ApiError::BadRequest("flow_version_id not found".to_string()))?,
        ),
        None => None,
    };
    let flow_json = flow_version
        .map(|version| version.content_json)
        .unwrap_or_else(|| {
            json!({
                "schema": "flow.v1",
                "engine": "realtime",
                "preset": "sales_realtime",
                "overrides": {},
                "instructions_template": "按话术完成通话。"
            })
            .to_string()
        });
    let vars: Value = serde_json::from_str(&target.vars_json)
        .map_err(|e| ApiError::BadRequest(format!("invalid target vars JSON: {e}")))?;
    let runtime = compile::compile_runtime(
        &script_version.content_json,
        &flow_json,
        &vars,
        crate::models::now_ms(),
    )?;
    let app_name = runtime.app_name;
    let mut app_params = runtime.app_params;
    // Compliance: when the campaign requires a recording/consent disclosure,
    // make it the first instruction so the realtime agent speaks it before
    // anything else.
    if let Some(notice) = campaign
        .consent_notice
        .as_deref()
        .map(str::trim)
        .filter(|notice| !notice.is_empty())
    {
        let existing = app_params
            .get("instructions")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if let Some(map) = app_params.as_object_mut() {
            map.insert(
                "instructions".to_string(),
                Value::String(format!("开场必须先播报以下录音告知：{notice}\n{existing}")),
            );
        }
    }

    let caller = campaign
        .caller_id
        .clone()
        .or_else(|| state.config.default_caller_id.clone())
        .ok_or_else(|| ApiError::BadRequest("caller_id is not configured".to_string()))?;

    let mut payload = Map::new();
    payload.insert(
        "call_id".to_string(),
        Value::String(rustpbx_call_id.to_string()),
    );
    payload.insert(
        "session_id".to_string(),
        Value::String(session_id.to_string()),
    );
    payload.insert("caller_id".to_string(), Value::String(caller.clone()));
    payload.insert(
        "destination".to_string(),
        Value::String(target.phone.clone()),
    );
    if let Some(trunk) = &campaign.trunk {
        payload.insert("trunk".to_string(), Value::String(trunk.clone()));
    }
    payload.insert(
        "ring_timeout".to_string(),
        Value::Number(campaign.ring_timeout_secs.into()),
    );
    payload.insert(
        "on_answer".to_string(),
        json!({ "type": "app", "app_name": app_name, "app_params": app_params }),
    );
    let mut metadata = Map::new();
    metadata.insert(
        "campaign_call_id".to_string(),
        Value::String(call_id.to_string()),
    );
    metadata.insert(
        "tenant_id".to_string(),
        Value::String(tenant_id.to_string()),
    );
    metadata.insert(
        "script_version_id".to_string(),
        Value::String(script_version_id.to_string()),
    );
    if let Some(flow_version_id) = flow_version_id {
        metadata.insert(
            "flow_version_id".to_string(),
            Value::String(flow_version_id.to_string()),
        );
    }
    metadata.insert("experiment_arm".to_string(), Value::String(arm.to_string()));
    metadata.insert(
        "campaign_id".to_string(),
        Value::String(campaign.id.clone()),
    );
    payload.insert("metadata".to_string(), Value::Object(metadata));

    // Let pause/cancel abort an in-flight dial instead of only being checked
    // between targets. Events are persisted as they stream in, so a cancelled
    // dial keeps everything received so far.
    let dial_payload = Value::Object(payload);
    let outcome = Arc::new(Mutex::new(DialOutcome::default()));
    let seq_counter = Arc::new(AtomicI64::new(0));
    let closure_outcome = Arc::clone(&outcome);
    let dial_state = state.clone();
    let call_id_owned = call_id.to_string();
    let dial_url = state.config.outbound_url.clone();
    let dial_future = outbound::dial(
        &state.http_client,
        &dial_url,
        &dial_payload,
        move |event: outbound::SseEvent| {
            let state = dial_state.clone();
            let call_id = call_id_owned.clone();
            let outcome = closure_outcome.clone();
            let seq = seq_counter.fetch_add(1, Ordering::SeqCst) + 1;
            async move {
                let sse_payload: Value = serde_json::from_str(&event.data).unwrap_or(Value::Null);
                if let Some(result) = amd::explicit_amd_result(&event.event, &sse_payload) {
                    amd::apply_amd_result(&state, tenant_id, &call_id, &result).await?;
                }
                repo::insert_event(
                    &state.pool,
                    tenant_id,
                    &call_id,
                    seq,
                    &event.event,
                    &event.data,
                )
                .await?;
                // Update the outcome under the lock, then release it before
                // any await (std MutexGuard is not Send).
                let (answered_event, ringing_event) = {
                    let mut guard = outcome.lock().expect("dial outcome lock");
                    match event.event.as_str() {
                        "call_answered" => {
                            guard.answered = true;
                            if guard.answered_at_ms.is_none() {
                                guard.answered_at_ms = Some(now_ms());
                            }
                            (true, false)
                        }
                        "call_ringing" => (false, true),
                        "call_busy" | "call_no_answer" | "call_rejected" | "call_error" => {
                            guard.failure_reason = Some(event.event.clone());
                            (false, false)
                        }
                        "call_hangup" => {
                            // A hangup before answer is a failure; after answer
                            // it is the normal end of the call.
                            if !guard.answered {
                                guard.hangup_without_answer = true;
                            }
                            guard.ended_at_ms = Some(now_ms());
                            (false, false)
                        }
                        _ => (false, false),
                    }
                };
                if answered_event {
                    repo::set_call_status(&state.pool, tenant_id, &call_id, "answered").await?;
                } else if ringing_event {
                    repo::set_call_status(&state.pool, tenant_id, &call_id, "ringing").await?;
                }
                Ok(())
            }
        },
    );
    let dial_result = tokio::select! {
        result = dial_future => result,
        _ = cancel.cancelled() => {
            // A cancelled dial must not leave orphan rows stuck at
            // `originating` / `calling`: settle both to a terminal state.
            tracing::info!(%call_id, "campaign dial cancelled while in flight");
            let outcome = outcome.lock().expect("dial outcome lock").clone();
            settle_cancelled(state, tenant_id, call_id, &target.id).await?;
            if outcome.answered {
                let answered_at = outcome.answered_at_ms.unwrap_or(started_at_ms);
                let ended_at = outcome.ended_at_ms.unwrap_or_else(now_ms).max(answered_at);
                record_answered_cdr(
                    state,
                    tenant_id,
                    &campaign,
                    target,
                    call_id,
                    rustpbx_call_id,
                    started_at_ms,
                    answered_at,
                    ended_at,
                )
                .await;
            }
            return Ok(());
        }
    };
    dial_result?;

    let outcome = { outcome.lock().expect("dial outcome lock").clone() };
    if !outcome.answered && outcome.failure_reason.is_none() && outcome.hangup_without_answer {
        let mut outcome = outcome;
        outcome.failure_reason = Some("call_hangup".to_string());
        return finish_unanswered_dial(
            state,
            tenant_id,
            &campaign,
            target,
            call_id,
            rustpbx_call_id,
            outcome,
        )
        .await;
    }

    if outcome.answered {
        let answered_at = outcome.answered_at_ms.unwrap_or(started_at_ms);
        let ended_at = outcome.ended_at_ms.unwrap_or_else(now_ms).max(answered_at);
        repo::set_call_result(
            &state.pool,
            tenant_id,
            call_id,
            "answered",
            Some(rustpbx_call_id),
            Some(answered_at),
            Some(ended_at),
            None,
        )
        .await?;
        repo::set_target_status(&state.pool, tenant_id, &target.id, "answered", None).await?;
        record_answered_cdr(
            state,
            tenant_id,
            &campaign,
            target,
            call_id,
            rustpbx_call_id,
            started_at_ms,
            answered_at,
            ended_at,
        )
        .await;
    } else if outcome.failure_reason.is_some() {
        finish_unanswered_dial(
            state,
            tenant_id,
            &campaign,
            target,
            call_id,
            rustpbx_call_id,
            outcome.clone(),
        )
        .await?;
    } else {
        let ended_at = outcome.ended_at_ms.unwrap_or_else(now_ms);
        repo::set_call_result(
            &state.pool,
            tenant_id,
            call_id,
            "ended",
            Some(rustpbx_call_id),
            None,
            Some(ended_at),
            None,
        )
        .await?;
        repo::set_target_status(&state.pool, tenant_id, &target.id, "completed", None).await?;
    }
    if outcome.answered && campaign.summary_enabled != 0 {
        let summary_state = state.clone();
        let summary_call_id = call_id.to_string();
        tokio::spawn(async move {
            if let Err(error) =
                summary::generate_and_store(&summary_state, tenant_id, &summary_call_id).await
            {
                warn!(%error, "campaign call summary generation failed");
            }
        });
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn finish_unanswered_dial(
    state: &CampaignState,
    tenant_id: i64,
    campaign: &Campaign,
    target: &CampaignTarget,
    call_id: &str,
    rustpbx_call_id: &str,
    outcome: DialOutcome,
) -> ApiResult<()> {
    let Some(reason) = outcome.failure_reason.as_deref() else {
        return Ok(());
    };
    let ended_at = outcome.ended_at_ms.unwrap_or_else(now_ms);
    repo::set_call_result(
        &state.pool,
        tenant_id,
        call_id,
        "failed",
        Some(rustpbx_call_id),
        None,
        Some(ended_at),
        Some(reason),
    )
    .await?;
    // Retry policy: a failed target goes back to `pending` after the
    // campaign's backoff until `max_attempts` is exhausted. `target.attempts`
    // is the pre-claim snapshot, so the current attempt is +1.
    let attempts_used = target.attempts + 1;
    if attempts_used < campaign.max_attempts {
        let next_attempt_at = now_ms() + campaign.retry_delay_secs.max(1) * 1000;
        repo::set_target_retry(
            &state.pool,
            tenant_id,
            &target.id,
            Some(reason),
            next_attempt_at,
        )
        .await?;
        let _ = repo::record_pacing_event(
            &state.pool,
            tenant_id,
            &campaign.id,
            "backoff",
            &json!({ "reason": reason, "next_attempt_at": next_attempt_at }),
        )
        .await;
    } else {
        repo::set_target_status(&state.pool, tenant_id, &target.id, "failed", Some(reason)).await?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn record_answered_cdr(
    state: &CampaignState,
    tenant_id: i64,
    campaign: &Campaign,
    target: &CampaignTarget,
    call_id: &str,
    rustpbx_call_id: &str,
    started_at_ms: i64,
    answered_at_ms: i64,
    ended_at_ms: i64,
) {
    let duration_ms = (ended_at_ms - answered_at_ms).max(0) as u64;
    let duration_secs = ((duration_ms + 999) / 1000).max(1);
    let result = billing::settle_answered_call(
        state,
        billing::SettleCall {
            tenant_id,
            campaign_id: &campaign.id,
            campaign_call_id: call_id,
            rustpbx_call_id: Some(rustpbx_call_id),
            trunk: campaign.trunk.as_deref().unwrap_or("default"),
            called_number: &target.phone,
            started_at_ms,
            answered_at_ms,
            ended_at_ms,
            duration_secs,
        },
    )
    .await;
    if let Err(error) = result {
        tracing::error!(%error, %call_id, "failed to freeze billing CDR for answered call");
        let _ = repo::record_pacing_event(
            &state.pool,
            tenant_id,
            &campaign.id,
            "billing_settle_failed",
            &json!({ "campaign_call_id": call_id, "error": error.to_string() }),
        )
        .await;
    }
}

async fn settle_cancelled(
    state: &CampaignState,
    tenant_id: i64,
    call_id: &str,
    target_id: &str,
) -> ApiResult<()> {
    let reason = "cancelled";
    repo::mark_call_abandoned(&state.pool, tenant_id, call_id).await?;
    repo::set_call_result(
        &state.pool,
        tenant_id,
        call_id,
        "failed",
        None,
        None,
        Some(now_ms()),
        Some(reason),
    )
    .await?;
    repo::set_target_status(&state.pool, tenant_id, target_id, "failed", Some(reason)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_allow_list_is_enforced() {
        let allowed = vec!["sales_realtime".to_string()];
        let flow = json!({"preset": "sales_realtime"}).to_string();
        assert!(validate_preset(&allowed, Some(&flow)).is_ok());

        let bad = json!({"preset": "rogue_preset"}).to_string();
        assert!(validate_preset(&allowed, Some(&bad)).is_err());

        // Empty allow-list disables the check.
        assert!(validate_preset(&[], Some(&bad)).is_ok());
        // No explicit flow => default preset is checked too.
        assert!(validate_preset(&allowed, None).is_ok());
        // Flow without a preset key falls back to the default preset.
        let flow_no_preset = json!({"engine": "realtime"}).to_string();
        assert!(validate_preset(&allowed, Some(&flow_no_preset)).is_ok());
    }

    #[test]
    fn ab_arm_bucket_is_deterministic_and_weighted() {
        // Same campaign+phone always maps to the same bucket.
        let first = variant_bucket("camp-1", "13800000000");
        assert_eq!(first, variant_bucket("camp-1", "13800000000"));
        assert!((0..100).contains(&first));
        // Different phones spread across buckets.
        let buckets: std::collections::HashSet<i64> = (0..200)
            .map(|i| variant_bucket("camp-1", &format!("1380000{i:04}")))
            .collect();
        assert!(buckets.len() > 50, "bucket function should spread phones");

        let mut campaign = Campaign {
            tenant_id: 2,
            id: "camp-1".to_string(),
            name: "n".to_string(),
            script_version_id: "sv-a".to_string(),
            flow_version_id: None,
            status: "draft".to_string(),
            caller_id: None,
            trunk: None,
            ring_timeout_secs: 30,
            max_concurrent: 1,
            max_attempts: 1,
            retry_delay_secs: 300,
            call_window_json: None,
            consent_notice: None,
            max_calls_per_minute: None,
            contact_cooldown_secs: 0,
            variant_b_script_version_id: None,
            variant_b_flow_version_id: None,
            variant_b_weight: 0,
            retention_days: 0,
            dial_mode: "progressive".to_string(),
            predictive_max_factor: 2,
            pacing_window_secs: 300,
            abandon_window_secs: 1800,
            max_abandon_rate_pct: 3,
            amd_enabled: 1,
            voicemail_drop: None,
            summary_enabled: 1,
            qa_rules_json: "{}".to_string(),
            recording_retention_days: 0,
            start_at: None,
            ended_at: None,
            created_at: 0,
            updated_at: 0,
        };
        // weight 0 disables arm B regardless of script.
        campaign.variant_b_script_version_id = Some("sv-b".to_string());
        assert_eq!(experiment_arm(&campaign, "13800000000"), "a");
        campaign.variant_b_weight = 100;
        assert_eq!(experiment_arm(&campaign, "13800000000"), "b");
    }
}
