//! Human-readable formatting helpers shared by CLI and TUI.

/// Formats a byte count with binary units.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else if value >= 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

/// Formats a byte-per-second rate.
pub fn format_rate(bytes_per_second: f64) -> String {
    if !bytes_per_second.is_finite() || bytes_per_second < 0.0 {
        return "0 B/s".to_string();
    }
    let rounded = bytes_per_second.round() as u64;
    if rounded < 1024 {
        return format!("{rounded} B/s");
    }
    format!("{}/s", format_bytes(rounded))
}

/// Formats an uptime or runtime in seconds as `3d 4h 5m` style text.
pub fn format_duration(seconds: u64) -> String {
    let days = seconds / 86_400;
    let hours = (seconds % 86_400) / 3_600;
    let minutes = (seconds % 3_600) / 60;
    let secs = seconds % 60;
    if days > 0 {
        format!("{days}d {hours}h {minutes}m")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m {secs}s")
    } else {
        format!("{secs}s")
    }
}

/// Formats a percentage with one decimal.
pub fn format_percent(value: f64) -> String {
    if !value.is_finite() {
        return "n/a".to_string();
    }
    format!("{value:.1}%")
}

/// Formats a metric value for generic tables.
pub fn format_value(value: f64) -> String {
    if !value.is_finite() {
        return "n/a".to_string();
    }
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{value:.0}")
    } else if value.abs() >= 1_000_000.0 {
        format!("{value:.2e}")
    } else {
        let formatted = format!("{value:.2}");
        formatted
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

/// Renders a compact text bar, e.g. `█████░░░░░`, using Unicode or ASCII.
pub fn format_bar(percent: f64, width: usize, unicode: bool) -> String {
    if width == 0 {
        return String::new();
    }
    let ratio = if percent.is_finite() {
        (percent / 100.0).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let filled = (ratio * width as f64).round() as usize;
    let (full, empty) = if unicode { ('█', '░') } else { ('#', '-') };
    let mut out = String::with_capacity(width);
    for i in 0..width {
        out.push(if i < filled { full } else { empty });
    }
    out
}

/// Maps a list of values to sparkline characters, auto-scaling to the max
/// value in the series.
pub fn format_sparkline(values: &[f64], unicode: bool) -> String {
    let max = values
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .fold(0.0f64, f64::max);
    format_sparkline_scaled(values, max, unicode)
}

/// Maps a list of values to sparkline characters against a fixed maximum, so
/// percentage series are not exaggerated when usage is low.
pub fn format_sparkline_scaled(values: &[f64], max_value: f64, unicode: bool) -> String {
    const BLOCKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    const ASCII: [char; 8] = ['_', '.', '-', '=', '+', '*', '#', '@'];
    let palette = if unicode { BLOCKS } else { ASCII };
    if values.is_empty() {
        return String::new();
    }
    let max = if max_value.is_finite() && max_value > 0.0 {
        max_value
    } else {
        1.0
    };
    values
        .iter()
        .map(|value| {
            if !value.is_finite() {
                return ' ';
            }
            let ratio = (value / max).clamp(0.0, 1.0);
            let index =
                ((ratio * (palette.len() - 1) as f64).round() as usize).min(palette.len() - 1);
            palette[index]
        })
        .collect()
}

/// Truncates text to `max` characters, appending an ellipsis when cut.
pub fn truncate(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    if max == 1 {
        return "…".to_string();
    }
    let mut out: String = text.chars().take(max - 1).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.00 KiB");
        assert_eq!(format_bytes(10 * 1024), "10.0 KiB");
        assert_eq!(format_bytes(150 * 1024 * 1024), "150 MiB");
        assert_eq!(format_bytes(2 * 1024u64.pow(4)), "2.00 TiB");
    }

    #[test]
    fn formats_rates() {
        assert_eq!(format_rate(0.0), "0 B/s");
        assert_eq!(format_rate(512.0), "512 B/s");
        assert_eq!(format_rate(2048.0), "2.00 KiB/s");
        assert_eq!(format_rate(f64::NAN), "0 B/s");
    }

    #[test]
    fn formats_durations() {
        assert_eq!(format_duration(59), "59s");
        assert_eq!(format_duration(125), "2m 5s");
        assert_eq!(format_duration(3661), "1h 1m");
        assert_eq!(format_duration(90_061), "1d 1h 1m");
    }

    #[test]
    fn formats_percent_and_values() {
        assert_eq!(format_percent(42.56), "42.6%");
        assert_eq!(format_percent(f64::NAN), "n/a");
        assert_eq!(format_value(42.0), "42");
        assert_eq!(format_value(1.50), "1.5");
        assert_eq!(format_value(f64::INFINITY), "n/a");
    }

    #[test]
    fn renders_bars_and_sparklines() {
        assert_eq!(format_bar(50.0, 4, true), "██░░");
        assert_eq!(format_bar(50.0, 4, false), "##--");
        assert_eq!(format_bar(100.0, 3, false), "###");
        assert_eq!(format_sparkline(&[], true), "");
        let line = format_sparkline(&[0.0, 50.0, 100.0], false);
        assert_eq!(line.chars().count(), 3);
        assert_eq!(line, "_+@");
        assert_eq!(format_sparkline_scaled(&[50.0], 100.0, false), "+");
        assert_eq!(format_sparkline_scaled(&[100.0], 100.0, true), "█");
    }

    #[test]
    fn truncates_text() {
        assert_eq!(truncate("hello", 10), "hello");
        assert_eq!(truncate("hello", 5), "hello");
        assert_eq!(truncate("hello", 4), "hel…");
        assert_eq!(truncate("hello", 1), "…");
    }
}
