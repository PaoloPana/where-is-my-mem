//! Docker disk usage (images, containers, volumes and build cache), read
//! through the `docker` command-line client.
//!
//! Going through the CLI rather than the Engine API means that whatever the
//! user's `docker` already works with (contexts, rootless mode, Docker
//! Desktop, remote hosts) works here too, and errors read the same.
//!
//! Images and containers are read with `docker inspect`, which reports sizes
//! in bytes. Volumes and build cache are only measured by
//! `docker system df --verbose`, which prints rounded sizes such as `15MB`:
//! those are parsed back into bytes.

mod build_cache;
mod cleanup;
mod container;
mod image;
mod volume;

pub use build_cache::{CacheRecord, CacheStatus, prune_build_cache};
pub use cleanup::{CleanupOption, CleanupPlan, CleanupReport, Selection, run_cleanup};
pub use container::{Container, Mount, remove_container, state_label};
pub use image::{Image, ImageStatus, remove_image};
pub use volume::{Volume, VolumeStatus, is_anonymous_name, remove_volume};

use std::collections::{HashMap, HashSet};
use std::env;
use std::process::{Command, Stdio};

use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::i18n::tr;

/// IDs passed to a single `docker inspect`, to stay well below command-line
/// length limits (about 32k characters on Windows).
const INSPECT_BATCH: usize = 100;

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// Largest first.
    pub images: Vec<Image>,
    /// Largest writable layer first.
    pub containers: Vec<Container>,
    /// Largest first.
    pub volumes: Vec<Volume>,
    /// Largest first.
    pub build_cache: Vec<CacheRecord>,
    /// Docker's own totals, as far as `docker system df` worked.
    pub totals: Totals,
    /// Why volumes and build cache could not be read, if they could not.
    pub df_error: Option<String>,
}

/// The rows of `docker system df`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Totals {
    pub images: Option<Usage>,
    pub containers: Option<Usage>,
    pub volumes: Option<Usage>,
    pub build_cache: Option<Usage>,
}

/// One row of `docker system df`, kept as Docker formats it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    pub total: String,
    pub active: String,
    /// Space used, with layers shared between images counted once.
    pub size: String,
    /// Space that removing everything unused would free.
    pub reclaimable: String,
}

/// Whether a `docker` executable is on the `PATH`.
pub fn is_installed() -> bool {
    let Some(path) = env::var_os("PATH") else {
        return false;
    };
    let names: &[&str] = if cfg!(windows) {
        &["docker.exe", "docker.cmd", "docker.bat"]
    } else {
        &["docker"]
    };
    env::split_paths(&path).any(|dir| names.iter().any(|name| dir.join(name).is_file()))
}

/// Reads everything from Docker. Blocking: call it off the UI thread.
pub fn load() -> Result<Snapshot, String> {
    let mut images = image::list()?;
    let containers = container::list()?;
    image::attach_containers(&mut images, &containers);

    let (volumes, build_cache, df_error) = match read_df_verbose() {
        Ok(df) => (
            volume::from_rows(df.volumes.unwrap_or_default(), &containers),
            build_cache::from_rows(df.build_cache.unwrap_or_default()),
            None,
        ),
        Err(e) => (Vec::new(), Vec::new(), Some(e)),
    };
    // Optional: it only adds Docker's own totals to the header.
    let totals = run(&["system", "df", "--format", "{{json .}}"])
        .map(|out| parse_totals(&out))
        .unwrap_or_default();

    Ok(Snapshot {
        images,
        containers,
        volumes,
        build_cache,
        totals,
        df_error,
    })
}

/// A row of `docker system df --verbose --format '{{json .}}'`: every value
/// is a string there, but numbers are accepted too.
type Row = HashMap<String, serde_json::Value>;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct DfVerbose {
    volumes: Option<Vec<Row>>,
    build_cache: Option<Vec<Row>>,
}

fn read_df_verbose() -> Result<DfVerbose, String> {
    let output = run(&["system", "df", "--verbose", "--format", "{{json .}}"])?;
    serde_json::from_str(&output).map_err(|e| tr!("unexpected output from docker system df: {}", e))
}

/// The value of `name` in `row` as text; empty when missing.
fn field(row: &Row, name: &str) -> String {
    match row.get(name) {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn parse_totals(output: &str) -> Totals {
    let mut totals = Totals::default();
    for line in output.lines() {
        let Ok(row) = serde_json::from_str::<Row>(line) else {
            continue;
        };
        let usage = Some(Usage {
            total: field(&row, "TotalCount"),
            active: field(&row, "Active"),
            size: field(&row, "Size"),
            reclaimable: field(&row, "Reclaimable"),
        });
        match field(&row, "Type").as_str() {
            "Images" => totals.images = usage,
            "Containers" => totals.containers = usage,
            "Local Volumes" => totals.volumes = usage,
            "Build Cache" => totals.build_cache = usage,
            _ => {}
        }
    }
    totals
}

fn run(args: &[&str]) -> Result<String, String> {
    let output = Command::new("docker")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| tr!("cannot run docker: {}", e))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(error_message(&output.stderr))
    }
}

/// Runs `docker <kind> inspect <flags>` on `ids`, in batches.
///
/// An object removed between listing and inspecting makes `docker inspect`
/// fail, but it still prints the others: those are kept.
fn inspect<T: DeserializeOwned>(
    kind: &str,
    flags: &[&str],
    ids: &[String],
) -> Result<Vec<T>, String> {
    let mut all = Vec::new();
    for batch in ids.chunks(INSPECT_BATCH) {
        let output = Command::new("docker")
            .args([kind, "inspect"])
            .args(flags)
            .args(batch)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| tr!("cannot run docker: {}", e))?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        if !output.status.success() && !stdout.trim_start().starts_with('[') {
            return Err(error_message(&output.stderr));
        }
        let parsed: Vec<T> = serde_json::from_str(&stdout)
            .map_err(|e| tr!("unexpected output from docker {} inspect: {}", kind, e))?;
        all.extend(parsed);
    }
    Ok(all)
}

fn error_message(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    // The prefix says nothing the context does not, and takes room in the footer.
    let text = text
        .trim()
        .trim_start_matches("Error response from daemon: ");
    if text.is_empty() {
        tr!("docker failed without an error message").to_owned()
    } else {
        text.to_owned()
    }
}

/// Non-empty lines, without duplicates, in order. An image with several tags
/// is listed once per tag.
fn unique_lines(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && seen.insert(*line))
        .map(str::to_owned)
        .collect()
}

/// "api (running), web (exited) and 2 more": the containers behind a
/// refusal, for a one-line message.
fn list_containers(containers: &[Container]) -> String {
    const SHOWN: usize = 3;
    let mut list = containers
        .iter()
        .take(SHOWN)
        .map(|c| format!("{} ({})", c.name, container::state_label(&c.state)))
        .collect::<Vec<_>>()
        .join(", ");
    let more = containers.len().saturating_sub(SHOWN);
    if more > 0 {
        list.push_str(&tr!(" and {} more", more));
    }
    list
}

/// The first 12 hex digits of an ID, as the Docker CLI shows them.
pub fn short_id(id: &str) -> &str {
    let hex = id.strip_prefix("sha256:").unwrap_or(id);
    hex.get(..12).unwrap_or(hex)
}

/// Bytes for a size as the Docker CLI prints it: `512B`, `12.3kB`, `1.234GB`.
/// Docker uses decimal units; binary ones are accepted too. `None` for
/// anything else, such as `N/A` for volumes Docker cannot measure.
pub fn parse_human_size(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let value: f64 = number.parse().ok()?;
    let multiplier: f64 = match unit.trim() {
        "" | "B" => 1.0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        "PB" => 1e15,
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        "TiB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((value * multiplier).round() as u64)
}

/// Docker reports `0001-01-01T00:00:00Z` for events that never happened,
/// such as the start of a container that was only created.
fn real_time(time: Option<String>) -> Option<String> {
    time.filter(|t| !t.is_empty() && !t.starts_with("0001-"))
}

/// Seconds since the Unix epoch for an RFC 3339 timestamp such as
/// `2024-02-14T18:50:55.123456789Z` or `2024-02-14T19:50:55+01:00`.
pub fn parse_rfc3339(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[13] != b':' {
        return None;
    }
    let num = |from: usize, to: usize| text.get(from..to)?.parse::<i64>().ok();
    let (year, month, day) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (hour, minute, second) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);

    let mut rest = &text[19..];
    if let Some(fraction) = rest.strip_prefix('.') {
        rest = fraction.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    let offset = match rest {
        "Z" | "z" => 0,
        _ => {
            let sign = match rest.as_bytes().first()? {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let hours: i64 = rest.get(1..3)?.parse().ok()?;
            let minutes: i64 = rest.get(4..6)?.parse().ok()?;
            sign * (hours * 3600 + minutes * 60)
        }
    };
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_system_df_totals() {
        let output = concat!(
            r#"{"Active":"2","Reclaimable":"1.234GB (45%)","Size":"2.7GB","TotalCount":"7","Type":"Images"}"#,
            "\n",
            r#"{"Active":"1","Reclaimable":"0B","Size":"12kB","TotalCount":"3","Type":"Containers"}"#,
            "\n",
            r#"{"Active":"2","Reclaimable":"3MB (16%)","Size":"18MB","TotalCount":"3","Type":"Local Volumes"}"#,
            "\n",
            r#"{"Active":"0","Reclaimable":"11MB","Size":"22MB","TotalCount":"5","Type":"Build Cache"}"#,
            "\n",
        );
        let totals = parse_totals(output);
        assert_eq!(
            totals.images,
            Some(Usage {
                total: "7".into(),
                active: "2".into(),
                size: "2.7GB".into(),
                reclaimable: "1.234GB (45%)".into(),
            })
        );
        assert_eq!(totals.containers.unwrap().size, "12kB");
        assert_eq!(totals.volumes.unwrap().reclaimable, "3MB (16%)");
        assert_eq!(totals.build_cache.unwrap().total, "5");
        assert_eq!(parse_totals("not json\n"), Totals::default());
    }

    #[test]
    fn parses_df_verbose_sections() {
        let df: DfVerbose = serde_json::from_str(
            r#"{"Images":[],"Containers":[],"Volumes":[{"Name":"v","Size":"1MB","Links":"1"}],"BuildCache":null}"#,
        )
        .unwrap();
        let volumes = df.volumes.unwrap();
        assert_eq!(field(&volumes[0], "Name"), "v");
        assert_eq!(field(&volumes[0], "Links"), "1");
        assert_eq!(field(&volumes[0], "Missing"), "");
        assert!(df.build_cache.is_none());

        let numeric: Row = serde_json::from_str(r#"{"Links": 2, "Labels": null}"#).unwrap();
        assert_eq!(field(&numeric, "Links"), "2");
        assert_eq!(field(&numeric, "Labels"), "");
    }

    #[test]
    fn human_sizes_as_docker_prints_them() {
        assert_eq!(parse_human_size("0B"), Some(0));
        assert_eq!(parse_human_size("63B"), Some(63));
        assert_eq!(parse_human_size("12.3kB"), Some(12_300));
        assert_eq!(parse_human_size("15MB"), Some(15_000_000));
        assert_eq!(parse_human_size("1.234GB"), Some(1_234_000_000));
        assert_eq!(parse_human_size(" 2MiB "), Some(2_097_152));
        assert_eq!(parse_human_size("42"), Some(42));
        assert_eq!(parse_human_size("N/A"), None);
        assert_eq!(parse_human_size(""), None);
        assert_eq!(parse_human_size("3 parsecs"), None);
    }

    #[test]
    fn error_messages_drop_the_daemon_prefix() {
        assert_eq!(
            error_message(b"Error response from daemon: conflict: unable to remove\n"),
            "conflict: unable to remove"
        );
        assert_eq!(error_message(b"permission denied\n"), "permission denied");
        assert_eq!(
            error_message(b"  \n"),
            "docker failed without an error message"
        );
    }

    #[test]
    fn unique_lines_drop_duplicates_and_blanks() {
        assert_eq!(unique_lines("a\nb\n\na\n c \n"), ["a", "b", "c"]);
    }

    #[test]
    fn short_ids_and_placeholder_times() {
        assert_eq!(short_id("sha256:4f67c83422ec747235357c04"), "4f67c83422ec");
        assert_eq!(short_id("abc"), "abc");
        assert_eq!(real_time(Some("0001-01-01T00:00:00Z".into())), None);
        assert_eq!(real_time(Some(String::new())), None);
        assert_eq!(
            real_time(Some("2024-10-02T17:55:35Z".into())).as_deref(),
            Some("2024-10-02T17:55:35Z")
        );
    }

    #[test]
    fn rfc3339_timestamps() {
        assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339("2000-03-01T00:00:00Z"), Some(951_868_800));
        assert_eq!(
            parse_rfc3339("2024-10-02T17:55:35.123456789Z"),
            Some(1_727_891_735)
        );
        assert_eq!(
            parse_rfc3339("2024-10-02T19:55:35+02:00"),
            parse_rfc3339("2024-10-02T17:55:35Z")
        );
        assert_eq!(parse_rfc3339("yesterday"), None);
        assert_eq!(parse_rfc3339("2024-10-02T17:55:35"), None);
    }
}
