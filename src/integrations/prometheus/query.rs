//! Query option parsing helpers shared by the CLI and dashboard panels.

use chrono::{DateTime, Utc};

use crate::config::HumanDuration;
use crate::integrations::IntegrationError;

/// Time instant accepted on the command line: RFC 3339, Unix seconds, `now`,
/// or a relative duration such as `-15m`, `15m ago` or `-1h`.
pub fn parse_time(raw: &str, now: DateTime<Utc>) -> Result<DateTime<Utc>, IntegrationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(IntegrationError::config("time value must not be empty"));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "now" {
        return Ok(now);
    }
    if let Some(seconds) = lower.strip_prefix("now-") {
        let duration = HumanDuration::parse(seconds).map_err(IntegrationError::config)?;
        return Ok(now - chrono::Duration::from_std(duration.as_duration()).unwrap_or_default());
    }
    if let Some(rest) = lower.strip_prefix('-')
        && let Ok(duration) = HumanDuration::parse(rest)
    {
        return Ok(now - chrono::Duration::from_std(duration.as_duration()).unwrap_or_default());
    }
    if let Some(rest) = lower.strip_suffix("ago") {
        let duration = HumanDuration::parse(rest.trim()).map_err(IntegrationError::config)?;
        return Ok(now - chrono::Duration::from_std(duration.as_duration()).unwrap_or_default());
    }
    if let Ok(number) = lower.parse::<f64>() {
        if !number.is_finite() || number < 0.0 {
            return Err(IntegrationError::config(format!("invalid time `{raw}`")));
        }
        let seconds = number.trunc() as i64;
        let nanos = ((number.fract()) * 1_000_000_000.0).round() as u32;
        return DateTime::<Utc>::from_timestamp(seconds, nanos.min(999_999_999))
            .ok_or_else(|| IntegrationError::config(format!("invalid time `{raw}`")));
    }
    DateTime::parse_from_rfc3339(trimmed)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|_| {
            IntegrationError::config(format!(
                "invalid time `{raw}` (use RFC 3339, Unix seconds, `now` or a relative duration like -15m)"
            ))
        })
}

/// Validates a range step: a human duration (`15s`, `1m`) or a number of
/// seconds. Returns the value sent to Prometheus.
pub fn parse_step(raw: &str) -> Result<String, IntegrationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(IntegrationError::config("step must not be empty"));
    }
    if let Ok(seconds) = trimmed.parse::<f64>() {
        if seconds.is_finite() && seconds > 0.0 {
            return Ok(trimmed.to_string());
        }
        return Err(IntegrationError::config(format!(
            "invalid step `{raw}` (must be positive)"
        )));
    }
    let duration = HumanDuration::parse(trimmed).map_err(IntegrationError::config)?;
    if duration.as_millis() == 0 {
        return Err(IntegrationError::config(format!(
            "invalid step `{raw}` (must be positive)"
        )));
    }
    Ok(duration.to_string())
}

/// A range window `[start, end]` with a step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeRange {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub step: String,
}

impl TimeRange {
    /// Builds a range ending now from a lookback and step (or the interval
    /// divided by 100 when the step is omitted).
    pub fn from_lookback(
        lookback: &str,
        step: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Self, IntegrationError> {
        let duration = HumanDuration::parse(lookback).map_err(IntegrationError::config)?;
        if duration.as_millis() < 1_000 {
            return Err(IntegrationError::config("time range must be at least 1s"));
        }
        let step = match step {
            Some(step) => parse_step(step)?,
            None => {
                let millis = duration.as_millis() / 100;
                let seconds = (millis / 1000).max(1);
                format!("{seconds}s")
            }
        };
        let span = chrono::Duration::from_std(duration.as_duration()).unwrap_or_default();
        Ok(Self {
            start: now - span,
            end: now,
            step,
        })
    }

    /// Builds a range from explicit start/end strings.
    pub fn from_bounds(
        start: &str,
        end: &str,
        step: &str,
        now: DateTime<Utc>,
    ) -> Result<Self, IntegrationError> {
        let start = parse_time(start, now)?;
        let end = parse_time(end, now)?;
        if end < start {
            return Err(IntegrationError::config("range end must be after start"));
        }
        Ok(Self {
            start,
            end,
            step: parse_step(step)?,
        })
    }

    /// Chooses a readable window from a Grafana `time` block (`from`, `to`)
    /// and an optional refresh interval.
    pub fn from_grafana(from: &str, to: &str, refresh: Option<&str>, now: DateTime<Utc>) -> Self {
        let end = parse_time(to, now).unwrap_or(now);
        let start = parse_time(from, now).unwrap_or(end - chrono::Duration::hours(1));
        let span = end.signed_duration_since(start);
        let step = grafanar_step(span);
        let _ = refresh;
        Self { start, end, step }
    }
}

fn grafanar_step(span: chrono::Duration) -> String {
    let seconds = span.num_seconds().max(60);
    let step = (seconds / 100).max(1);
    if step >= 3600 {
        format!("{}h", step / 3600)
    } else if step >= 60 {
        format!("{}m", step / 60)
    } else {
        format!("{step}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-01-01T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn parses_absolute_and_relative_times() {
        assert_eq!(parse_time("now", now()).unwrap(), now());
        assert_eq!(
            parse_time("-15m", now()).unwrap(),
            now() - chrono::Duration::minutes(15)
        );
        assert_eq!(
            parse_time("15m ago", now()).unwrap(),
            now() - chrono::Duration::minutes(15)
        );
        assert_eq!(
            parse_time("1700000000", now()).unwrap().timestamp(),
            1_700_000_000
        );
        assert_eq!(
            parse_time("2025-12-31T23:00:00Z", now())
                .unwrap()
                .timestamp(),
            now().timestamp() - 13 * 3600
        );
        assert!(parse_time("yesterday-ish", now()).is_err());
        assert!(parse_time("", now()).is_err());
    }

    #[test]
    fn parses_steps_and_ranges() {
        assert_eq!(parse_step("15s").unwrap(), "15s");
        assert_eq!(parse_step("30").unwrap(), "30");
        assert!(parse_step("0").is_err());
        assert!(parse_step("0s").is_err());
        assert!(parse_step("fast").is_err());

        let range = TimeRange::from_lookback("1h", None, now()).unwrap();
        assert_eq!(range.start, now() - chrono::Duration::hours(1));
        assert_eq!(range.end, now());
        assert_eq!(range.step, "36s");

        let range = TimeRange::from_bounds("-30m", "15m ago", "30s", now()).unwrap();
        assert_eq!(range.start, now() - chrono::Duration::minutes(30));
        assert_eq!(range.end, now() - chrono::Duration::minutes(15));
        assert!(TimeRange::from_bounds("now", "-5m", "15s", now()).is_err());
    }

    #[test]
    fn builds_range_from_grafana_time_block() {
        let range = TimeRange::from_grafana("now-6h", "now", Some("30s"), now());
        assert_eq!(range.start, now() - chrono::Duration::hours(6));
        assert_eq!(range.end, now());
        assert_eq!(range.step, "3m");
    }
}
