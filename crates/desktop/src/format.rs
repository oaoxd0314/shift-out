//! Text formatting shared by the views. Mirrors the CLI's wording and units.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use shift_out_core::app::Exclusion;
use shift_out_core::model::{
    CleanupStrategy, ItemOutcome, JunkCandidate, ManagedAction, Regenerability, RiskLevel,
};

/// The label of the Junk Inspector's opt-in switch, also named where it is the way out.
pub const INCLUDE_NOT_REGENERABLE: &str = "Include items that cannot be regenerated";

/// Decimal units, like Finder and the macOS storage settings.
pub fn human(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 999.95 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

pub fn tilde(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

pub fn utc(time: SystemTime) -> String {
    let secs = time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, rem) = (secs / 86400, secs % 86400);
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// How long before `now` something happened, in the largest whole unit.
pub fn ago(then: SystemTime, now: SystemTime) -> String {
    // A clock that went backwards reads as "just now".
    let secs = now.duration_since(then).map_or(0, |d| d.as_secs());
    let (count, unit) = match secs {
        0..60 => return "just now".to_string(),
        60..3600 => (secs / 60, "minute"),
        3600..86_400 => (secs / 3600, "hour"),
        _ => (secs / 86_400, "day"),
    };
    format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" })
}

pub fn elapsed(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

pub fn risk_label(risk: RiskLevel) -> &'static str {
    match risk {
        RiskLevel::Low => "Low",
        RiskLevel::Medium => "Medium",
        RiskLevel::High => "High",
        RiskLevel::Protected => "Protected",
    }
}

pub fn regenerability_text(regenerability: Regenerability) -> &'static str {
    match regenerability {
        Regenerability::Regenerable => "Regenerated automatically when needed",
        Regenerability::ConditionallyRegenerable => "Can be regenerated under some conditions",
        Regenerability::NotRegenerable => "Cannot be regenerated",
        Regenerability::Unknown => "Unknown",
    }
}

pub fn strategy_text(strategy: CleanupStrategy) -> String {
    match strategy {
        CleanupStrategy::MoveToTrash => "Move to Trash".to_string(),
        CleanupStrategy::InspectOnly => "Inspect only".to_string(),
        CleanupStrategy::PermanentDelete => {
            "Permanent delete (not run by this version)".to_string()
        }
        CleanupStrategy::ManagedOperation(action) => {
            let tool = match action {
                ManagedAction::DockerPrune => "docker system prune",
                ManagedAction::SimctlDeleteUnavailable => "xcrun simctl delete unavailable",
                ManagedAction::TmutilDeleteLocalSnapshots => "tmutil deletelocalsnapshots",
                ManagedAction::PnpmStorePrune => "pnpm store prune",
                ManagedAction::NpmCacheClean => "npm cache clean --force",
                ManagedAction::EmptyTrash => "emptying the Trash in Finder",
            };
            format!("Managed by {tool} (not run by this version)")
        }
    }
}

/// Why the core does not let `candidate` be selected, in the words of the detail panel.
pub fn exclusion_text(reason: Exclusion, candidate: &JunkCandidate) -> String {
    match reason {
        Exclusion::Protected => "Protected: this tool never cleans it.".to_string(),
        Exclusion::NotMovedToTrash => format!(
            "Only items that are moved to the Trash can be cleaned. This one: {}.",
            strategy_text(candidate.cleanup_strategy)
        ),
        Exclusion::NotRegenerable => format!(
            "It cannot be regenerated. Turn on \"{INCLUDE_NOT_REGENERABLE}\" above the list to make it selectable."
        ),
    }
}

/// Label and, where there is one, the reason.
pub fn outcome_parts(outcome: &ItemOutcome) -> (&'static str, Option<&str>) {
    match outcome {
        ItemOutcome::Trashed => ("Trashed", None),
        ItemOutcome::WouldTrash => ("Would trash", None),
        ItemOutcome::Skipped(reason) => ("Skipped", Some(reason)),
        ItemOutcome::Failed(reason) => ("Failed", Some(reason)),
        ItemOutcome::NotExecuted(reason) => ("Not executed", Some(reason)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn human_uses_decimal_units() {
        assert_eq!(human(999), "999 B");
        assert_eq!(human(1500), "1.5 KB");
        assert_eq!(human(398_000_000_000), "398.0 GB");
    }

    #[test]
    fn tilde_shortens_only_paths_under_home() {
        let home = Path::new("/Users/me");
        assert_eq!(tilde(Path::new("/Users/me"), home), "~");
        assert_eq!(
            tilde(Path::new("/Users/me/Library/Caches"), home),
            "~/Library/Caches"
        );
        assert_eq!(tilde(Path::new("/private/var/vm"), home), "/private/var/vm");
    }

    #[test]
    fn ago_uses_the_largest_whole_unit() {
        let then = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let after = |secs: u64| ago(then, then + Duration::from_secs(secs));
        assert_eq!(after(0), "just now");
        assert_eq!(after(59), "just now");
        assert_eq!(after(60), "1 minute ago");
        assert_eq!(after(3599), "59 minutes ago");
        assert_eq!(after(3600), "1 hour ago");
        assert_eq!(after(3 * 3600 + 20), "3 hours ago");
        assert_eq!(after(86_400), "1 day ago");
        assert_eq!(after(9 * 86_400), "9 days ago");
        assert_eq!(ago(then, then - Duration::from_secs(500)), "just now");
    }

    #[test]
    fn utc_formats_a_known_instant() {
        let time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert_eq!(utc(time), "2023-11-14 22:13:20");
    }
}
