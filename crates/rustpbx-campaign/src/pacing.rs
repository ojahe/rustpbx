//! Predictive pacing and abandon-rate guard.
//!
//! Dial-mode state machine:
//! - `progressive`: fixed `max_concurrent` cap.
//! - `predictive`: concurrent dials scale by the inverse of the rolling answer
//!   rate (bounded by `predictive_max_factor`); when the rolling abandon rate
//!   exceeds `max_abandon_rate_pct` the cap automatically falls back to the
//!   fixed `max_concurrent` cap.
//! - `preview`: agent-paced; the run loop never auto-dials
//!   (`effective_concurrency = 0`, `auto_dial = false`) — agents dial targets
//!   individually through the preview dial endpoint.
//! - `power`: agent-paced automatic dialing with the fixed `max_concurrent`
//!   cap (one dial per available agent).
//! - `agentless`: unattended automatic dialing with the fixed `max_concurrent`
//!   cap (no agent requirement, no predictive scaling).

use crate::models::{Campaign, DialMode};

#[derive(Debug, Clone, Copy, Default)]
pub struct WindowStats {
    pub calls: i64,
    pub answered: i64,
    pub abandoned: i64,
}

impl WindowStats {
    pub fn answer_rate(&self) -> f64 {
        if self.calls > 0 {
            self.answered as f64 / self.calls as f64
        } else {
            0.0
        }
    }

    /// Abandoned calls divided by answered calls (industry convention:
    /// abandoned / connected).
    pub fn abandon_rate(&self) -> f64 {
        if self.answered > 0 {
            self.abandoned as f64 / self.answered as f64
        } else {
            0.0
        }
    }
}

#[derive(Debug, Clone)]
pub struct PacingDecision {
    pub effective_concurrency: i64,
    pub answer_rate: f64,
    pub abandon_rate: f64,
    pub guard_active: bool,
    /// Whether the run loop may claim and dial targets automatically.
    pub auto_dial: bool,
}

pub fn decide(
    campaign: &Campaign,
    window: &WindowStats,
    abandon_window: &WindowStats,
) -> PacingDecision {
    let max_concurrent = campaign.max_concurrent.max(1);
    let answer_rate = window.answer_rate();
    let abandon_rate = abandon_window.abandon_rate();
    let guard_active = abandon_window.abandoned > 0
        && abandon_rate * 100.0 > campaign.max_abandon_rate_pct.max(0) as f64;
    let mode = DialMode::parse(&campaign.dial_mode).unwrap_or(DialMode::Progressive);
    let auto_dial = mode.auto_dials();
    let effective_concurrency = if !auto_dial {
        0
    } else if !mode.uses_predictive_pacing() || guard_active || window.calls < 5 {
        max_concurrent
    } else {
        let factor_limit = campaign.predictive_max_factor.clamp(1, 5) as f64;
        let rate = answer_rate.clamp(0.2, 1.0);
        let factor = (1.0 / rate).clamp(1.0, factor_limit);
        let scaled = (max_concurrent as f64 * factor).ceil() as i64;
        scaled
            .min(max_concurrent * campaign.predictive_max_factor.clamp(1, 5))
            .max(max_concurrent)
    };
    PacingDecision {
        effective_concurrency,
        answer_rate,
        abandon_rate,
        guard_active,
        auto_dial,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn campaign(mode: &str) -> Campaign {
        Campaign {
            tenant_id: 2,
            id: "c".to_string(),
            name: "n".to_string(),
            script_version_id: "sv".to_string(),
            flow_version_id: None,
            status: "draft".to_string(),
            caller_id: None,
            trunk: None,
            ring_timeout_secs: 30,
            max_concurrent: 4,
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
            dial_mode: mode.to_string(),
            predictive_max_factor: 3,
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
        }
    }

    #[test]
    fn progressive_mode_keeps_fixed_concurrency() {
        let decision = decide(
            &campaign("progressive"),
            &WindowStats {
                calls: 10,
                answered: 2,
                abandoned: 0,
            },
            &WindowStats::default(),
        );
        assert_eq!(decision.effective_concurrency, 4);
        assert!(!decision.guard_active);
    }

    #[test]
    fn predictive_scales_with_answer_rate_and_caps_factor() {
        let decision = decide(
            &campaign("predictive"),
            &WindowStats {
                calls: 10,
                answered: 5,
                abandoned: 0,
            },
            &WindowStats::default(),
        );
        assert_eq!(decision.effective_concurrency, 8);

        let capped = decide(
            &campaign("predictive"),
            &WindowStats {
                calls: 10,
                answered: 1,
                abandoned: 0,
            },
            &WindowStats::default(),
        );
        // factor capped at predictive_max_factor=3 -> 4 * 3 = 12
        assert_eq!(capped.effective_concurrency, 12);
    }

    #[test]
    fn abandon_guard_falls_back_to_one_x() {
        let decision = decide(
            &campaign("predictive"),
            &WindowStats {
                calls: 10,
                answered: 5,
                abandoned: 0,
            },
            &WindowStats {
                calls: 10,
                answered: 5,
                abandoned: 1,
            },
        );
        assert!(decision.guard_active);
        assert_eq!(decision.effective_concurrency, 4);
        assert!((decision.abandon_rate - 0.2).abs() < 1e-9);
    }

    #[test]
    fn preview_mode_disables_auto_dialing() {
        let decision = decide(
            &campaign("preview"),
            &WindowStats {
                calls: 10,
                answered: 5,
                abandoned: 0,
            },
            &WindowStats::default(),
        );
        assert_eq!(decision.effective_concurrency, 0);
        assert!(!decision.auto_dial);
    }

    #[test]
    fn power_and_agentless_modes_use_fixed_concurrency_without_predictive_scaling() {
        let window = WindowStats {
            calls: 10,
            answered: 2,
            abandoned: 0,
        };
        for mode in ["power", "agentless", "progressive"] {
            let decision = decide(&campaign(mode), &window, &WindowStats::default());
            assert_eq!(
                decision.effective_concurrency, 4,
                "mode {mode} must keep the fixed max_concurrent cap"
            );
            assert!(decision.auto_dial, "mode {mode} must auto-dial");
        }
    }
}
