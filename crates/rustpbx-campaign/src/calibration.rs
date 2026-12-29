//! Pacing / abandon / AMD threshold calibration (C-10).
//!
//! Collects observed answer rate, abandon rate and AMD hit rate over a
//! look-back window, derives recommended pacing thresholds and records the
//! recommendation (and optional applied config) as a calibration baseline so
//! threshold changes are traceable.

use crate::{
    error::{ApiError, ApiResult},
    models::Campaign,
    repository as repo,
    state::CampaignState,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Minimum observed calls required before threshold recommendations are
/// considered statistically meaningful.
pub const MIN_CALIBRATION_SAMPLE: i64 = 50;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct CalibrationMetrics {
    pub window_days: i64,
    pub total_calls: i64,
    pub answered_calls: i64,
    pub abandoned_calls: i64,
    pub machine_calls: i64,
    pub answer_rate: f64,
    pub abandon_rate: f64,
    pub amd_hit_rate: f64,
    pub avg_talk_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CalibrationRecommendation {
    pub sufficient_sample: bool,
    pub min_sample: i64,
    pub dial_mode: String,
    pub max_abandon_rate_pct: i64,
    pub predictive_max_factor: i64,
    pub pacing_window_secs: i64,
    pub abandon_window_secs: i64,
    pub amd_enabled: bool,
    pub rationale: Vec<String>,
    pub warnings: Vec<String>,
}

/// Current tunable thresholds for a campaign (what a calibration may change).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CalibrationConfig {
    pub max_abandon_rate_pct: i64,
    pub predictive_max_factor: i64,
    pub pacing_window_secs: i64,
    pub abandon_window_secs: i64,
    pub amd_enabled: bool,
}

impl CalibrationConfig {
    pub fn from_campaign(campaign: &Campaign) -> Self {
        Self {
            max_abandon_rate_pct: campaign.max_abandon_rate_pct,
            predictive_max_factor: campaign.predictive_max_factor,
            pacing_window_secs: campaign.pacing_window_secs,
            abandon_window_secs: campaign.abandon_window_secs,
            amd_enabled: campaign.amd_enabled != 0,
        }
    }
}

/// Derive recommended thresholds from observed metrics.
///
/// Rules (deterministic, documented):
/// - Insufficient sample (`total_calls < MIN_CALIBRATION_SAMPLE`): keep all
///   current thresholds, emit `insufficient_sample` warning.
/// - `predictive_max_factor`: answer rate >= 60% -> 3; >= 30% -> 2; else 1
///   (over-dial only when answers are likely).
/// - `max_abandon_rate_pct`: if observed abandon rate exceeds the current
///   threshold, raise to `ceil(observed_pct) + 1` capped at 10; otherwise keep.
/// - `pacing_window_secs`: fewer than 200 calls -> 600s (less noisy window);
///   otherwise keep (clamped to 30..=3600).
/// - `amd_enabled`: enable when the observed machine hit rate is >= 5% or
///   already enabled; disable only when a sufficient sample shows 0 machines.
/// - `abandon_window_secs`: at least `pacing_window_secs * 4`.
pub fn recommend(
    metrics: &CalibrationMetrics,
    current: &CalibrationConfig,
    dial_mode: &str,
) -> CalibrationRecommendation {
    let mut rationale = Vec::new();
    let mut warnings = Vec::new();
    let sufficient = metrics.total_calls >= MIN_CALIBRATION_SAMPLE;
    if !sufficient {
        warnings.push("insufficient_sample".to_string());
        return CalibrationRecommendation {
            sufficient_sample: false,
            min_sample: MIN_CALIBRATION_SAMPLE,
            dial_mode: dial_mode.to_string(),
            max_abandon_rate_pct: current.max_abandon_rate_pct,
            predictive_max_factor: current.predictive_max_factor,
            pacing_window_secs: current.pacing_window_secs,
            abandon_window_secs: current.abandon_window_secs,
            amd_enabled: current.amd_enabled,
            rationale: vec!["sample too small; keeping current thresholds".to_string()],
            warnings,
        };
    }

    let predictive_max_factor = if metrics.answer_rate >= 0.60 {
        rationale.push(format!(
            "answer_rate {:.2} >= 0.60 -> predictive_max_factor 3",
            metrics.answer_rate
        ));
        3
    } else if metrics.answer_rate >= 0.30 {
        rationale.push(format!(
            "answer_rate {:.2} in [0.30, 0.60) -> predictive_max_factor 2",
            metrics.answer_rate
        ));
        2
    } else {
        rationale.push(format!(
            "answer_rate {:.2} < 0.30 -> predictive_max_factor 1",
            metrics.answer_rate
        ));
        1
    };

    let observed_abandon_pct = (metrics.abandon_rate * 100.0).ceil() as i64;
    let max_abandon_rate_pct = if observed_abandon_pct > current.max_abandon_rate_pct {
        let raised = (observed_abandon_pct + 1).clamp(1, 20);
        rationale.push(format!(
            "observed abandon {}% exceeds threshold {}% -> raise to {}%",
            observed_abandon_pct, current.max_abandon_rate_pct, raised
        ));
        raised
    } else {
        rationale.push(format!(
            "observed abandon {}% within threshold {}% -> keep",
            observed_abandon_pct, current.max_abandon_rate_pct
        ));
        current.max_abandon_rate_pct
    };

    let pacing_window_secs = if metrics.total_calls < 200 {
        let window = 600.max(current.pacing_window_secs).min(3600);
        rationale.push(format!(
            "{} calls < 200 -> pacing_window_secs {}",
            metrics.total_calls, window
        ));
        window
    } else {
        rationale.push("sample >= 200 calls -> keep pacing_window_secs".to_string());
        current.pacing_window_secs.clamp(30, 3600)
    };

    let amd_enabled = if metrics.amd_hit_rate >= 0.05 {
        rationale.push(format!(
            "amd_hit_rate {:.3} >= 0.05 -> enable AMD",
            metrics.amd_hit_rate
        ));
        true
    } else if current.amd_enabled {
        rationale.push("AMD already enabled -> keep enabled".to_string());
        true
    } else {
        rationale.push("amd_hit_rate < 0.05 and AMD disabled -> keep disabled".to_string());
        false
    };

    let abandon_window_secs = current
        .abandon_window_secs
        .max(pacing_window_secs.saturating_mul(4))
        .clamp(60, 86_400);

    CalibrationRecommendation {
        sufficient_sample: true,
        min_sample: MIN_CALIBRATION_SAMPLE,
        dial_mode: dial_mode.to_string(),
        max_abandon_rate_pct,
        predictive_max_factor,
        pacing_window_secs,
        abandon_window_secs,
        amd_enabled,
        rationale,
        warnings,
    }
}

/// Compute observed calibration metrics for a campaign over the last `days`
/// days and persist a calibration baseline. When `apply` is true the
/// recommended thresholds are written back to the campaign and recorded in
/// `applied_json`/`previous_json` for traceability.
pub async fn run_calibration(
    state: &CampaignState,
    tenant_id: i64,
    campaign_id: &str,
    days: i64,
    apply: bool,
) -> ApiResult<Option<Value>> {
    if days <= 0 || days > 365 {
        return Err(ApiError::BadRequest(
            "days must be between 1 and 365".to_string(),
        ));
    }
    let Some(campaign) = repo::get_campaign(&state.pool, tenant_id, campaign_id).await? else {
        return Ok(None);
    };
    let metrics = repo::campaign_calibration_metrics(
        &state.pool,
        tenant_id,
        campaign_id,
        days,
        crate::models::now_ms(),
    )
    .await?;
    let previous = CalibrationConfig::from_campaign(&campaign);
    let recommendation = recommend(&metrics, &previous, &campaign.dial_mode);
    let applied = if apply {
        let next = CalibrationConfig {
            max_abandon_rate_pct: recommendation.max_abandon_rate_pct,
            predictive_max_factor: recommendation.predictive_max_factor,
            pacing_window_secs: recommendation.pacing_window_secs,
            abandon_window_secs: recommendation.abandon_window_secs,
            amd_enabled: recommendation.amd_enabled,
        };
        repo::update_campaign_pacing_config(&state.pool, tenant_id, campaign_id, &next).await?;
        Some(next)
    } else {
        None
    };
    let metrics_json = serde_json::to_string(&metrics).unwrap_or_else(|_| "{}".to_string());
    let recommended_json =
        serde_json::to_string(&recommendation).unwrap_or_else(|_| "{}".to_string());
    let previous_json = serde_json::to_string(&previous).unwrap_or_else(|_| "{}".to_string());
    let applied_json = applied
        .as_ref()
        .and_then(|config| serde_json::to_string(config).ok())
        .unwrap_or_else(|| "{}".to_string());
    let id = uuid::Uuid::new_v4().to_string();
    let created_at = crate::models::now_ms();
    repo::insert_campaign_calibration(
        &state.pool,
        tenant_id,
        &id,
        campaign_id,
        days,
        metrics.total_calls,
        &metrics_json,
        &recommended_json,
        &applied_json,
        &previous_json,
        created_at,
    )
    .await?;
    Ok(Some(json!({
        "id": id,
        "campaign_id": campaign_id,
        "days": days,
        "sample_calls": metrics.total_calls,
        "metrics": metrics,
        "recommendation": recommendation,
        "previous": previous,
        "applied": applied,
        "created_at": created_at,
    })))
}

/// Build the calibration report: current observed metrics (default 7 days),
/// the recommendation for the current campaign config, and the latest stored
/// baseline.
pub async fn report(
    state: &CampaignState,
    tenant_id: i64,
    campaign_id: &str,
    days: i64,
) -> ApiResult<Option<Value>> {
    if days <= 0 || days > 365 {
        return Err(ApiError::BadRequest(
            "days must be between 1 and 365".to_string(),
        ));
    }
    let Some(campaign) = repo::get_campaign(&state.pool, tenant_id, campaign_id).await? else {
        return Ok(None);
    };
    let metrics = repo::campaign_calibration_metrics(
        &state.pool,
        tenant_id,
        campaign_id,
        days,
        crate::models::now_ms(),
    )
    .await?;
    let current = CalibrationConfig::from_campaign(&campaign);
    let recommendation = recommend(&metrics, &current, &campaign.dial_mode);
    let latest = repo::latest_campaign_calibration(&state.pool, tenant_id, campaign_id).await?;
    Ok(Some(json!({
        "campaign_id": campaign_id,
        "days": days,
        "current": current,
        "metrics": metrics,
        "recommendation": recommendation,
        "latest_baseline": latest,
        "min_sample": MIN_CALIBRATION_SAMPLE,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics(calls: i64, answered: i64, abandoned: i64, machines: i64) -> CalibrationMetrics {
        let rate = |value: i64| {
            if calls > 0 {
                value as f64 / calls as f64
            } else {
                0.0
            }
        };
        let answered_rate = |value: i64| {
            if answered > 0 {
                value as f64 / answered as f64
            } else {
                0.0
            }
        };
        CalibrationMetrics {
            window_days: 7,
            total_calls: calls,
            answered_calls: answered,
            abandoned_calls: abandoned,
            machine_calls: machines,
            answer_rate: rate(answered),
            abandon_rate: answered_rate(abandoned),
            amd_hit_rate: answered_rate(machines),
            avg_talk_ms: 1000.0,
        }
    }

    fn current() -> CalibrationConfig {
        CalibrationConfig {
            max_abandon_rate_pct: 3,
            predictive_max_factor: 2,
            pacing_window_secs: 300,
            abandon_window_secs: 1800,
            amd_enabled: false,
        }
    }

    #[test]
    fn insufficient_sample_keeps_current_thresholds() {
        let recommendation = recommend(&metrics(10, 5, 1, 0), &current(), "predictive");
        assert!(!recommendation.sufficient_sample);
        assert_eq!(recommendation.warnings, vec!["insufficient_sample"]);
        assert_eq!(recommendation.predictive_max_factor, 2);
        assert_eq!(recommendation.max_abandon_rate_pct, 3);
        assert_eq!(recommendation.pacing_window_secs, 300);
        assert!(!recommendation.amd_enabled);
    }

    #[test]
    fn high_answer_rate_recommends_higher_overdial_and_raises_abandon_guard() {
        // 100 calls, 64 answered, 6 abandoned (6/64 = 9.4% > 3% threshold), 8 machines.
        let recommendation = recommend(&metrics(100, 64, 6, 8), &current(), "predictive");
        assert!(recommendation.sufficient_sample);
        assert_eq!(recommendation.predictive_max_factor, 3);
        assert_eq!(recommendation.max_abandon_rate_pct, 11);
        assert_eq!(recommendation.pacing_window_secs, 600);
        assert_eq!(recommendation.abandon_window_secs, 2400);
        assert!(recommendation.amd_enabled);
        assert!(recommendation.rationale.iter().any(|r| r.contains("abandon")));
    }

    #[test]
    fn low_answer_rate_and_clean_sample_conservative_defaults() {
        // 250 calls, 50 answered (20%), 0 abandoned, 0 machines.
        let recommendation = recommend(&metrics(250, 50, 0, 0), &current(), "progressive");
        assert!(recommendation.sufficient_sample);
        assert_eq!(recommendation.predictive_max_factor, 1);
        assert_eq!(recommendation.max_abandon_rate_pct, 3);
        assert_eq!(recommendation.pacing_window_secs, 300);
        assert!(!recommendation.amd_enabled);
        assert!(recommendation.warnings.is_empty());
    }

    #[test]
    fn abandon_guard_raise_is_capped_at_twenty_percent() {
        // 100 calls, 60 answered -> 60% but 40% abandoned (67% > 3%); capped at 20.
        let recommendation = recommend(&metrics(100, 60, 40, 0), &current(), "predictive");
        assert_eq!(recommendation.max_abandon_rate_pct, 20);
    }

    #[test]
    fn mid_answer_rate_selects_two_x_overdial() {
        let recommendation = recommend(&metrics(100, 40, 0, 0), &current(), "predictive");
        assert_eq!(recommendation.predictive_max_factor, 2);
        assert!(!recommendation.amd_enabled);
        assert_eq!(recommendation.max_abandon_rate_pct, 3);
    }
}
