#![forbid(unsafe_code)]
//! Deterministic CDR rating and quota primitives.
//!
//! Monetary values are integer micro-units (1 currency unit = 1_000_000) so
//! rating and quota accounting never depend on binary floating point rounding.

use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

pub const MICROS_PER_UNIT: i64 = 1_000_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cdr {
    pub id: String,
    pub tenant_id: i64,
    pub call_id: String,
    pub trunk: String,
    pub called_number: String,
    pub started_at_ms: i64,
    pub answered_at_ms: i64,
    pub ended_at_ms: i64,
    pub duration_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeWindow {
    /// Start minute of day (0..1440), inclusive.
    pub start_minute: u16,
    /// End minute of day (0..1440), exclusive. `start_minute > end_minute`
    /// wraps across midnight.
    pub end_minute: u16,
    /// Rate for a full minute during this window, in micro-units.
    #[serde(default)]
    pub rate_per_minute_micros: i64,
    /// Connection fee for a call answered during this window.
    #[serde(default)]
    pub connection_fee_micros: i64,
}

impl TimeWindow {
    pub fn matches(&self, minute_of_day: u16) -> bool {
        if self.start_minute < self.end_minute {
            minute_of_day >= self.start_minute && minute_of_day < self.end_minute
        } else {
            minute_of_day >= self.start_minute || minute_of_day < self.end_minute
        }
    }

    fn validate(&self) -> Result<(), String> {
        if self.start_minute >= 1440 || self.end_minute >= 1440 {
            return Err("time window minutes must be between 0 and 1439".to_string());
        }
        if self.start_minute == self.end_minute {
            return Err("time window start_minute and end_minute must differ".to_string());
        }
        if self.rate_per_minute_micros < 0 || self.connection_fee_micros < 0 {
            return Err("time window rates must not be negative".to_string());
        }
        Ok(())
    }
}

/// A volume tier: `from_secs` is the inclusive start of the tier within one
/// call's billable duration; the tier's rate applies until the next tier's
/// `from_secs` (or the end of the call for the last tier). The first tier
/// must start at 0 and starts must be strictly increasing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateTier {
    pub from_secs: u64,
    pub rate_per_minute_micros: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateRule {
    pub trunk: String,
    pub called_prefix: String,
    /// Price for a full minute, in micro-units of `currency`.
    pub rate_per_minute_micros: i64,
    /// Fixed connection fee per answered call, in micro-units.
    pub connection_fee_micros: i64,
    /// Round billable duration up to a multiple of this many seconds.
    pub billing_increment_secs: u32,
    /// Minimum billable duration for an answered call.
    pub min_billable_secs: u32,
    pub currency: String,
    /// UTC offset (minutes) used to evaluate `time_windows`; defaults to UTC.
    #[serde(default)]
    pub timezone_offset_minutes: i32,
    /// Optional time-of-day rate overrides. The first matching window applies
    /// based on the call's answered time; no match falls back to the base rate.
    #[serde(default)]
    pub time_windows: Vec<TimeWindow>,
    /// Optional per-call volume tiers. Empty uses the single base rate.
    #[serde(default)]
    pub tiers: Vec<RateTier>,
}

impl RateRule {
    pub fn validate(&self) -> Result<(), String> {
        if self.trunk.trim().is_empty() {
            return Err("rate rule trunk must not be empty".to_string());
        }
        if self.called_prefix.trim().is_empty() {
            return Err("rate rule called_prefix must not be empty".to_string());
        }
        if self.rate_per_minute_micros < 0 {
            return Err("rate_per_minute_micros must not be negative".to_string());
        }
        if self.connection_fee_micros < 0 {
            return Err("connection_fee_micros must not be negative".to_string());
        }
        if self.billing_increment_secs == 0 || self.billing_increment_secs > 3600 {
            return Err("billing_increment_secs must be between 1 and 3600".to_string());
        }
        if self.min_billable_secs > 86_400 {
            return Err("min_billable_secs must not exceed 86400".to_string());
        }
        if self.currency.trim().is_empty() || self.currency.len() > 8 {
            return Err("rate rule currency must be 1..=8 characters".to_string());
        }
        if !(-840..=840).contains(&self.timezone_offset_minutes) {
            return Err("timezone_offset_minutes must be between -840 and 840".to_string());
        }
        for window in &self.time_windows {
            window.validate()?;
        }
        if !self.tiers.is_empty() {
            let mut previous: Option<u64> = None;
            for tier in &self.tiers {
                if tier.rate_per_minute_micros < 0 {
                    return Err("tier rate_per_minute_micros must not be negative".to_string());
                }
                if let Some(previous) = previous {
                    if tier.from_secs <= previous {
                        return Err("tiers must have strictly increasing from_secs".to_string());
                    }
                } else if tier.from_secs != 0 {
                    return Err("the first tier must start at from_secs = 0".to_string());
                }
                previous = Some(tier.from_secs);
            }
        }
        Ok(())
    }

    fn effective_rates(&self, answered_at_ms: i64) -> (i64, i64) {
        if self.time_windows.is_empty() {
            return (self.rate_per_minute_micros, self.connection_fee_micros);
        }
        let local_ms =
            answered_at_ms.saturating_add(i64::from(self.timezone_offset_minutes) * 60_000);
        let minute_of_day = local_ms.div_euclid(60_000).rem_euclid(1440) as u16;
        match self
            .time_windows
            .iter()
            .find(|window| window.matches(minute_of_day))
        {
            Some(window) => (
                window.rate_per_minute_micros,
                window.connection_fee_micros,
            ),
            None => (self.rate_per_minute_micros, self.connection_fee_micros),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RatedCdr {
    pub cdr_id: String,
    pub tenant_id: i64,
    pub amount_micros: i64,
    pub billable_secs: u64,
    pub currency: String,
    pub matched_rule: Option<String>,
}

/// Billable seconds for an answered call: minimum duration, then round up to
/// the configured increment. Returns `None` when the duration/increment would
/// overflow.
fn billable_seconds(duration_secs: u64, rule: &RateRule) -> Option<u64> {
    let increment = u64::from(rule.billing_increment_secs);
    if increment == 0 {
        return None;
    }
    let base = duration_secs.max(u64::from(rule.min_billable_secs));
    base.checked_add(increment - 1)
        .map(|v| v / increment * increment)
}

/// Select the longest matching `(trunk, called_prefix)` rule and rate a CDR.
///
/// Unanswered CDRs (zero duration) are never charged, even if a rule matches.
/// For answered calls the amount is `connection_fee + rate * billable_secs / 60`
/// rounded half-up to the nearest micro-unit.
pub fn rate(cdr: &Cdr, rules: &[RateRule]) -> RatedCdr {
    let matched = rules
        .iter()
        .filter(|rule| {
            rule.validate().is_ok()
                && rule.trunk == cdr.trunk
                && cdr.called_number.starts_with(&rule.called_prefix)
        })
        .max_by_key(|rule| rule.called_prefix.len());

    let Some(rule) = matched else {
        return RatedCdr {
            cdr_id: cdr.id.clone(),
            tenant_id: cdr.tenant_id,
            amount_micros: 0,
            billable_secs: 0,
            currency: "CNY".to_string(),
            matched_rule: None,
        };
    };

    let matched_rule = Some(format!("{}:{}", rule.trunk, rule.called_prefix));
    if cdr.duration_secs == 0 {
        return RatedCdr {
            cdr_id: cdr.id.clone(),
            tenant_id: cdr.tenant_id,
            amount_micros: 0,
            billable_secs: 0,
            currency: rule.currency.clone(),
            matched_rule,
        };
    }

    let Some(billable) = billable_seconds(cdr.duration_secs, rule) else {
        return RatedCdr {
            cdr_id: cdr.id.clone(),
            tenant_id: cdr.tenant_id,
            amount_micros: 0,
            billable_secs: 0,
            currency: rule.currency.clone(),
            matched_rule,
        };
    };

    let answered_at_ms = if cdr.answered_at_ms > 0 {
        cdr.answered_at_ms
    } else {
        cdr.started_at_ms
    };
    let (rate_per_minute_micros, connection_fee_micros) =
        rule.effective_rates(answered_at_ms);
    let rate_component = if rule.tiers.is_empty() {
        (i128::from(rate_per_minute_micros) * i128::from(billable) + 30) / 60
    } else {
        let mut total = 0i128;
        for (index, tier) in rule.tiers.iter().enumerate() {
            if billable <= tier.from_secs {
                break;
            }
            let segment_end = rule
                .tiers
                .get(index + 1)
                .map(|next| next.from_secs.min(billable))
                .unwrap_or(billable);
            let segment_secs = segment_end.saturating_sub(tier.from_secs);
            if segment_secs > 0 {
                total +=
                    (i128::from(tier.rate_per_minute_micros) * i128::from(segment_secs) + 30)
                        / 60;
            }
        }
        total
    };
    let amount = i128::from(connection_fee_micros) + rate_component;
    let amount_micros = i64::try_from(amount).unwrap_or(i64::MAX);

    RatedCdr {
        cdr_id: cdr.id.clone(),
        tenant_id: cdr.tenant_id,
        amount_micros,
        billable_secs: billable,
        currency: rule.currency.clone(),
        matched_rule,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quota {
    pub tenant_id: i64,
    pub limit_micros: i64,
    pub used_micros: i64,
}

impl Quota {
    pub fn remaining_micros(&self) -> i64 {
        self.limit_micros.saturating_sub(self.used_micros)
    }

    pub fn exhausted(&self) -> bool {
        self.used_micros >= self.limit_micros
    }
}

/// Whether `amount_micros` still fits in the tenant quota. A negative amount
/// is rejected instead of crediting the quota by accident.
pub fn within_quota(quota: &Quota, amount_micros: i64) -> bool {
    if amount_micros < 0 {
        return false;
    }
    i128::from(quota.used_micros) + i128::from(amount_micros) <= i128::from(quota.limit_micros)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedEnvelope {
    pub payload: String,
    pub signature: String,
}

pub fn sign_payload(payload: &str, secret: &str) -> String {
    let mut mac = match HmacSha256::new_from_slice(secret.as_bytes()) {
        Ok(mac) => mac,
        // HMAC accepts keys of any length; this branch is unreachable.
        Err(_) => panic!("HMAC accepts any key size"),
    };
    mac.update(payload.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

impl SignedEnvelope {
    pub fn sign(payload: &str, secret: &str) -> Self {
        Self {
            payload: payload.to_string(),
            signature: sign_payload(payload, secret),
        }
    }

    pub fn verify<T: serde::de::DeserializeOwned>(&self, secret: &str) -> Result<T, String> {
        let signature = hex::decode(&self.signature)
            .map_err(|_| "invalid webhook signature encoding".to_string())?;
        let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
            .map_err(|_| "invalid webhook secret".to_string())?;
        mac.update(self.payload.as_bytes());
        mac.verify_slice(&signature)
            .map_err(|_| "invalid webhook signature".to_string())?;
        serde_json::from_str(&self.payload).map_err(|e| format!("invalid payload: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    trait Must<T> {
        fn must(self) -> T;
    }

    impl<T, E: std::fmt::Debug> Must<T> for Result<T, E> {
        fn must(self) -> T {
            match self {
                Ok(value) => value,
                Err(error) => panic!("unexpected error: {error:?}"),
            }
        }
    }

    impl<T> Must<T> for Option<T> {
        fn must(self) -> T {
            match self {
                Some(value) => value,
                None => panic!("unexpected None"),
            }
        }
    }
    use serde_json::json;

    fn cdr(duration_secs: u64) -> Cdr {
        Cdr {
            id: "cdr-1".to_string(),
            tenant_id: 2,
            call_id: "call-1".to_string(),
            trunk: "carrier-a".to_string(),
            called_number: "13800138000".to_string(),
            started_at_ms: 1_000,
            answered_at_ms: 2_000,
            ended_at_ms: 63_000,
            duration_secs,
        }
    }

    fn rule(prefix: &str, rate: i64, fee: i64, increment: u32, min: u32) -> RateRule {
        RateRule {
            trunk: "carrier-a".to_string(),
            called_prefix: prefix.to_string(),
            rate_per_minute_micros: rate,
            connection_fee_micros: fee,
            billing_increment_secs: increment,
            min_billable_secs: min,
            currency: "CNY".to_string(),
            timezone_offset_minutes: 0,
            time_windows: Vec::new(),
            tiers: Vec::new(),
        }
    }

    #[test]
    fn rates_longest_matching_prefix_in_integer_micros() {
        let rules = vec![
            rule("13", 100_000, 0, 60, 0),
            rule("1380", 200_000, 300_000, 60, 0),
        ];
        let rated = rate(&cdr(61), &rules);
        assert_eq!(rated.matched_rule.as_deref(), Some("carrier-a:1380"));
        assert_eq!(rated.billable_secs, 120);
        assert_eq!(rated.amount_micros, 700_000);
    }

    #[test]
    fn applies_minimum_duration_and_billing_increment() {
        let rules = vec![rule("138", 1_000_000, 0, 30, 15)];
        let short = rate(&cdr(5), &rules);
        assert_eq!(short.billable_secs, 30);
        assert_eq!(short.amount_micros, 500_000);

        let partial = rate(&cdr(31), &rules);
        assert_eq!(partial.billable_secs, 60);
        assert_eq!(partial.amount_micros, 1_000_000);
    }

    #[test]
    fn unanswered_cdr_is_never_charged() {
        let rules = vec![rule("138", 1_000_000, 300_000, 60, 30)];
        let rated = rate(&cdr(0), &rules);
        assert_eq!(rated.amount_micros, 0);
        assert_eq!(rated.billable_secs, 0);
        assert_eq!(rated.matched_rule.as_deref(), Some("carrier-a:138"));
    }

    #[test]
    fn invalid_rules_are_ignored() {
        let mut bad = rule("138", 1_000_000, 0, 0, 0);
        bad.called_prefix = "138".to_string();
        let rules = vec![bad, rule("1", 500_000, 0, 60, 0)];
        let rated = rate(&cdr(60), &rules);
        assert_eq!(rated.matched_rule.as_deref(), Some("carrier-a:1"));
        assert_eq!(rated.amount_micros, 500_000);
    }

    #[test]
    fn signed_webhook_verifies_payload_and_rejects_tampering() {
        let payload = json!({"cdr_id":"cdr-1","tenant_id":2}).to_string();
        let envelope = SignedEnvelope::sign(&payload, "secret");
        let parsed: serde_json::Value = envelope.verify("secret").must();
        assert_eq!(parsed["cdr_id"], "cdr-1");

        let mut bad = envelope.clone();
        bad.signature = "00".to_string();
        assert!(bad.verify::<serde_json::Value>("secret").is_err());
        assert!(envelope.verify::<serde_json::Value>("wrong").is_err());

        let tampered = SignedEnvelope {
            payload: json!({"cdr_id":"cdr-2"}).to_string(),
            signature: envelope.signature,
        };
        assert!(tampered.verify::<serde_json::Value>("secret").is_err());
    }

    #[test]
    fn time_of_day_windows_select_rate_and_support_midnight_wrap() {
        let mut peak = rule("138", 500_000, 0, 60, 0);
        peak.timezone_offset_minutes = 480;
        peak.time_windows = vec![
            TimeWindow {
                start_minute: 9 * 60,
                end_minute: 21 * 60,
                rate_per_minute_micros: 2_000_000,
                connection_fee_micros: 100_000,
            },
            TimeWindow {
                start_minute: 21 * 60,
                end_minute: 9 * 60,
                rate_per_minute_micros: 500_000,
                connection_fee_micros: 0,
            },
        ];
        let rules = vec![peak];

        // 1970-01-01T10:30Z + 8h = 18:30 local -> peak window.
        let mut peak_cdr = cdr(60);
        peak_cdr.answered_at_ms = 37_800_000;
        let rated = rate(&peak_cdr, &rules);
        assert_eq!(rated.amount_micros, 2_100_000);

        // 1970-01-01T14:00Z + 8h = 22:00 local -> wrapping off-peak window.
        let mut off_peak = cdr(60);
        off_peak.answered_at_ms = 50_400_000;
        assert_eq!(rate(&off_peak, &rules).amount_micros, 500_000);

        // 1970-01-01T18:00Z + 8h = 02:00 local -> still inside wrapped window.
        let mut late = cdr(60);
        late.answered_at_ms = 64_800_000;
        assert_eq!(rate(&late, &rules).amount_micros, 500_000);

        assert!(TimeWindow {
            start_minute: 10,
            end_minute: 10,
            rate_per_minute_micros: 0,
            connection_fee_micros: 0,
        }
        .validate()
        .is_err());
    }

    #[test]
    fn volume_tiers_price_each_duration_segment() {
        let mut tiered = rule("138", 1_000_000, 100_000, 60, 0);
        tiered.tiers = vec![
            RateTier {
                from_secs: 0,
                rate_per_minute_micros: 1_000_000,
            },
            RateTier {
                from_secs: 30,
                rate_per_minute_micros: 500_000,
            },
        ];
        let rules = vec![tiered];
        // 30s at 1.0/min + 30s at 0.5/min + 100k connection fee.
        let rated = rate(&cdr(60), &rules);
        assert_eq!(rated.billable_secs, 60);
        assert_eq!(rated.amount_micros, 850_000);

        let mut bad_first = rule("138", 1_000_000, 0, 60, 0);
        bad_first.tiers = vec![RateTier {
            from_secs: 10,
            rate_per_minute_micros: 1_000_000,
        }];
        assert!(bad_first.validate().is_err());

        let mut bad_order = rule("138", 1_000_000, 0, 60, 0);
        bad_order.tiers = vec![
            RateTier {
                from_secs: 0,
                rate_per_minute_micros: 1_000_000,
            },
            RateTier {
                from_secs: 0,
                rate_per_minute_micros: 500_000,
            },
        ];
        assert!(bad_order.validate().is_err());
    }

    #[test]
    fn quota_checks_are_integer_and_overflow_safe() {
        let quota = Quota {
            tenant_id: 2,
            limit_micros: 10_000_000,
            used_micros: 9_000_000,
        };
        assert!(within_quota(&quota, 1_000_000));
        assert!(!within_quota(&quota, 1_000_001));
        assert!(!within_quota(&quota, -1));
        assert_eq!(quota.remaining_micros(), 1_000_000);
        assert!(!quota.exhausted());
    }
}
