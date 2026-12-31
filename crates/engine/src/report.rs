//! Inventory report (MH-P08 contracts). camelCase for the desktop UI.
//! Reports carry no cursors, no message ids and no credentials.

use serde::Serialize;
use std::collections::BTreeMap;

/// Aggregate view of one run or one published revision.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub account: String,
    /// Reference cutoff in UTC milliseconds.
    pub cutoff: i64,
    /// pending | partial | waiting | paused | complete | failed | cancelled
    pub status: String,
    pub complete: bool,
    /// Unique processed messages.
    pub processed: u64,
    /// Messages after the cutoff: excluded and counted once each.
    pub excluded_after_cutoff: u64,
    pub threads: u64,
    pub unread: u64,
    pub read: u64,
    /// Unknown read state, never counted as read (S7).
    pub unknown_read: u64,
    /// Sender -> count; a missing sender is reported as "unknown".
    pub senders: BTreeMap<String, u64>,
    /// "YYYY-MM" -> count; a missing date is reported in the "unknown" period.
    pub periods: BTreeMap<String, u64>,
    /// Sum of known estimated sizes; missing sizes never contribute.
    pub estimated_bytes: u64,
    pub known: u64,
    pub missing: u64,
    /// Next retry instant in UTC milliseconds, when waiting.
    pub retry_at: Option<i64>,
    /// Public, categorical cause (no provider text).
    pub cause: Option<String>,
}

impl Report {
    pub(crate) fn empty(account: &str) -> Report {
        Report {
            account: account.to_string(),
            cutoff: 0,
            status: "pending".to_string(),
            complete: false,
            processed: 0,
            excluded_after_cutoff: 0,
            threads: 0,
            unread: 0,
            read: 0,
            unknown_read: 0,
            senders: BTreeMap::new(),
            periods: BTreeMap::new(),
            estimated_bytes: 0,
            known: 0,
            missing: 0,
            retry_at: None,
            cause: None,
        }
    }
}

/// Parses a fixed "YYYY-MM-DDTHH:MM:SSZ" UTC instant into milliseconds.
pub(crate) fn parse_utc_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() != 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[19] != b'Z' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        std::str::from_utf8(&b[r]).ok()?.parse::<i64>().ok()
    };
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 59 {
        return None;
    }
    Some((days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec) * 1000)
}

/// Howard Hinnant's civil-calendar algorithm (public domain).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fixture_instants() {
        assert_eq!(
            parse_utc_ms("2026-01-01T12:00:00Z"),
            Some(1_767_268_800_000)
        );
        assert_eq!(
            parse_utc_ms("2026-03-01T00:00:00Z"),
            Some(1_772_323_200_000)
        );
        assert_eq!(parse_utc_ms("2026-13-01T00:00:00Z"), None);
    }
}
