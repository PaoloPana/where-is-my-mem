//! BuildKit's build cache, read from `docker system df --verbose`.

use super::{Row, field, parse_human_size, run};
use crate::i18n::tr;

#[derive(Debug, Clone, Default)]
pub struct CacheRecord {
    pub id: String,
    /// `regular`, `source.local`, `exec.cachemount`, `frontend`, …
    pub kind: String,
    /// What produced it, e.g. `[2/5] RUN apt-get install -y curl`.
    pub description: String,
    /// Rounded by Docker to a few digits.
    pub size: Option<u64>,
    /// As Docker prints them: `2026-11-28 08:45:51.666861078 +0000 UTC`.
    pub created: String,
    pub last_used: String,
    /// Docker's own wording, e.g. `2 days ago`.
    pub last_used_since: String,
    pub usage_count: u64,
    /// Also part of an image.
    pub shared: bool,
    /// Used by a build that is running.
    pub in_use: bool,
}

/// Whether pruning the build cache would free the record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheStatus {
    InUse,
    Shared,
    Reclaimable,
}

impl CacheStatus {
    pub const ALL: [CacheStatus; 3] = [
        CacheStatus::InUse,
        CacheStatus::Shared,
        CacheStatus::Reclaimable,
    ];

    pub fn label(self) -> &'static str {
        match self {
            CacheStatus::InUse => tr!("in use"),
            CacheStatus::Shared => tr!("shared"),
            CacheStatus::Reclaimable => tr!("reclaimable"),
        }
    }

    pub fn explanation(self) -> &'static str {
        match self {
            CacheStatus::InUse => tr!("Used by a build that is running."),
            CacheStatus::Shared => {
                tr!("Also part of an image: pruning frees nothing while that image exists.")
            }
            CacheStatus::Reclaimable => {
                tr!("Only used for builds: `docker builder prune` would free it.")
            }
        }
    }
}

impl CacheRecord {
    /// Same rule as the "reclaimable" total of `docker system df`.
    pub fn status(&self) -> CacheStatus {
        if self.in_use {
            CacheStatus::InUse
        } else if self.shared {
            CacheStatus::Shared
        } else {
            CacheStatus::Reclaimable
        }
    }
}

/// Removes the build cache records that are neither in use nor shared with
/// an image: the ones marked reclaimable. Blocking: call it off the UI thread.
///
/// This is `docker builder prune` without `--all`: with it, Docker also
/// drops the records shared with images, which frees nothing while those
/// images exist and only slows down the next builds. Returns Docker's total
/// of the space reclaimed, such as `11MB`, when it prints one.
pub fn prune_build_cache() -> Result<Option<String>, String> {
    run(&["builder", "prune", "--force"]).map(|output| reclaimed_total(&output))
}

/// The total at the end of `docker builder prune`'s output.
fn reclaimed_total(output: &str) -> Option<String> {
    output
        .lines()
        .rev()
        .find_map(|line| {
            let line = line.trim();
            line.strip_prefix("Total reclaimed space:")
                .or_else(|| line.strip_prefix("Total:"))
        })
        .map(|total| total.trim().to_owned())
        .filter(|total| !total.is_empty())
}

/// Build cache records from `docker system df --verbose`, largest first.
pub(super) fn from_rows(rows: Vec<Row>) -> Vec<CacheRecord> {
    let flag = |row: &Row, name: &str| field(row, name) == "true";
    let mut records: Vec<CacheRecord> = rows
        .iter()
        .map(|row| CacheRecord {
            id: field(row, "ID"),
            kind: field(row, "CacheType"),
            description: field(row, "Description"),
            size: parse_human_size(&field(row, "Size")),
            created: field(row, "CreatedAt"),
            last_used: field(row, "LastUsedAt"),
            last_used_since: field(row, "LastUsedSince"),
            usage_count: field(row, "UsageCount").parse().unwrap_or(0),
            shared: flag(row, "Shared"),
            in_use: flag(row, "InUse"),
        })
        .collect();
    records.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.id.cmp(&b.id)));
    records
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build cache rows of `docker system df --verbose --format '{{json .}}'` (Docker 29).
    const ROWS: &str = r#"[
        {"CacheType": "source.local", "CreatedAt": "2026-11-28 08:45:51.666861078 +0000 UTC", "CreatedSince": "2 minutes ago", "Description": "local source for context", "ID": "d4rqw4513pbrztpa5a3o7n0om", "InUse": "false", "LastUsedAt": "2026-11-28 08:45:52.042184684 +0000 UTC", "LastUsedSince": "2 minutes ago", "Parent": "", "Shared": "false", "Size": "11MB", "UsageCount": "1"},
        {"CacheType": "regular", "CreatedAt": "2026-11-28 08:45:51.745988674 +0000 UTC", "CreatedSince": "2 minutes ago", "Description": "[1/2] COPY blob.bin /blob.bin", "ID": "l0cheq1ro22cng1j23e3zibmn", "InUse": "false", "LastUsedAt": "2026-11-28 08:45:52.042676949 +0000 UTC", "LastUsedSince": "2 minutes ago", "Parent": "", "Shared": "true", "Size": "9MB", "UsageCount": "3"},
        {"CacheType": "exec.cachemount", "Description": "cached mount /root/.cache", "ID": "k1", "InUse": "true", "Shared": "false", "Size": "250MB", "UsageCount": "7"}
    ]"#;

    #[test]
    fn reads_records_largest_first() {
        let records = from_rows(serde_json::from_str(ROWS).unwrap());
        let ids: Vec<_> = records.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "k1",
                "d4rqw4513pbrztpa5a3o7n0om",
                "l0cheq1ro22cng1j23e3zibmn"
            ]
        );

        let copy = &records[2];
        assert_eq!(copy.kind, "regular");
        assert_eq!(copy.description, "[1/2] COPY blob.bin /blob.bin");
        assert_eq!(copy.size, Some(9_000_000));
        assert_eq!(copy.usage_count, 3);
        assert_eq!(copy.last_used_since, "2 minutes ago");
        assert!(copy.shared);
    }

    #[test]
    fn reads_the_reclaimed_total() {
        // `docker builder prune --force` (Docker 29).
        let output = "ID\t\t\t\t\t\tRECLAIMABLE\tSIZE\t\tLAST ACCESSED\n\
                      7yl4kw2nrd4eyqdyrhwjoqfet*\ttrue\t0B\t33 minutes ago\n\
                      d4rqw4513pbrztpa5a3o7n0om*\ttrue\t11MB\t33 minutes ago\n\
                      Total:\t11MB\n";
        assert_eq!(reclaimed_total(output).as_deref(), Some("11MB"));
        assert_eq!(
            reclaimed_total("Deleted build cache objects:\nabc\n\nTotal reclaimed space: 1.2GB\n")
                .as_deref(),
            Some("1.2GB")
        );
        assert_eq!(reclaimed_total("Total:\t\n"), None);
        assert_eq!(reclaimed_total(""), None);
    }

    #[test]
    fn statuses_follow_docker_reclaimable_rule() {
        let records = from_rows(serde_json::from_str(ROWS).unwrap());
        assert_eq!(records[0].status(), CacheStatus::InUse);
        assert_eq!(records[1].status(), CacheStatus::Reclaimable);
        assert_eq!(records[2].status(), CacheStatus::Shared);
    }
}
