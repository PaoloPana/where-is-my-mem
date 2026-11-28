//! Human-readable formatting helpers.

/// Formats a byte count with binary units (KiB, MiB, ...).
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Formats a byte count with decimal units (kB, MB, GB, ...), the way the
/// Docker CLI does, so numbers can be compared with `docker image ls`.
pub fn human_size_decimal(bytes: u64) -> String {
    const UNITS: [&str; 7] = ["B", "kB", "MB", "GB", "TB", "PB", "EB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Describes an age in seconds the way people say it: "3 weeks ago".
pub fn human_age(seconds: i64) -> String {
    if seconds < 60 {
        "just now".to_owned()
    } else {
        format!("{} ago", human_duration(seconds))
    }
}

/// Describes a duration in seconds roughly: "45 seconds", "3 weeks".
pub fn human_duration(seconds: i64) -> String {
    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    const WEEK: i64 = 7 * DAY;
    const MONTH: i64 = 30 * DAY;
    const YEAR: i64 = 365 * DAY;
    let (count, unit) = match seconds.max(0) {
        s if s < MINUTE => (s, "second"),
        s if s < HOUR => (s / MINUTE, "minute"),
        s if s < DAY => (s / HOUR, "hour"),
        s if s < 2 * WEEK => (s / DAY, "day"),
        s if s < 2 * MONTH => (s / WEEK, "week"),
        s if s < YEAR => (s / MONTH, "month"),
        s => (s / YEAR, "year"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

/// Formats an integer with thousands separators: `1234567` -> `1,234,567`.
pub fn human_count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Share of `part` in `total`, in percent. Returns 0 when `total` is 0.
pub fn percent(part: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        part as f64 * 100.0 / total as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1024), "1.0 KiB");
        assert_eq!(human_size(1536), "1.5 KiB");
        assert_eq!(human_size(5 * 1024 * 1024 * 1024), "5.0 GiB");
    }

    #[test]
    fn counts() {
        assert_eq!(human_count(0), "0");
        assert_eq!(human_count(999), "999");
        assert_eq!(human_count(1000), "1,000");
        assert_eq!(human_count(1234567), "1,234,567");
    }

    #[test]
    fn decimal_sizes() {
        assert_eq!(human_size_decimal(999), "999 B");
        assert_eq!(human_size_decimal(1000), "1.0 kB");
        assert_eq!(human_size_decimal(187_694_648), "187.7 MB");
        assert_eq!(human_size_decimal(2_700_000_000), "2.7 GB");
    }

    #[test]
    fn ages() {
        assert_eq!(human_age(-5), "just now");
        assert_eq!(human_age(59), "just now");
        assert_eq!(human_age(60), "1 minute ago");
        assert_eq!(human_age(2 * 3600 + 5), "2 hours ago");
        assert_eq!(human_age(86_400), "1 day ago");
        assert_eq!(human_age(13 * 86_400), "13 days ago");
        assert_eq!(human_age(21 * 86_400), "3 weeks ago");
        assert_eq!(human_age(90 * 86_400), "3 months ago");
        assert_eq!(human_age(800 * 86_400), "2 years ago");
    }

    #[test]
    fn durations() {
        assert_eq!(human_duration(-3), "0 seconds");
        assert_eq!(human_duration(1), "1 second");
        assert_eq!(human_duration(45), "45 seconds");
        assert_eq!(human_duration(2 * 3600 + 5), "2 hours");
        assert_eq!(human_duration(21 * 86_400), "3 weeks");
    }

    #[test]
    fn percentages() {
        assert_eq!(percent(1, 0), 0.0);
        assert_eq!(percent(1, 4), 25.0);
    }
}
