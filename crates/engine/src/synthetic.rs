//! Synthetic provider backed by the MH-P02 fixture CSV (include_str!).
//!
//! Used for tests and the desktop demo. Four fictitious accounts are offered:
//! A and B come straight from the CSV; C and D are derived from A and B rows
//! reusing the same remote ids (isolation by local account key). All four are
//! fictitious; no real mailbox exists behind them.
//!
//! A switchable script of faults and an optional delay per page let tests
//! inject quota, revocation, cursor expiry, interruptions and malformed
//! responses. Faults carry no text (SEC-02).

use crate::provider::{MailProvider, Metadata, Page, ProviderError};
use crate::report::parse_utc_ms;

const FIXTURE_CSV: &str = include_str!("../../../docs/01-product/inventario.csv");

/// Fixed reference cutoff of the fixture: 2026-03-01T00:00:00Z.
pub const SAMPLE_CUTOFF: i64 = 1_772_323_200_000;

fn rows_for(account: &str) -> Vec<Metadata> {
    let source: &str = match account {
        "A" | "C" => "A",
        "B" | "D" => "B",
        other => other,
    };
    let mut rows = Vec::new();
    for (i, line) in FIXTURE_CSV.lines().enumerate() {
        if i == 0 || line.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split(',').collect();
        if f.len() < 7 || f[0] != source {
            continue;
        }
        rows.push(Metadata {
            id: f[1].to_string(),
            thread: Some(f[2].to_string()),
            sender: Some(f[3].to_string()),
            received: parse_utc_ms(f[4]),
            unread: Some(f[5] == "1"),
            estimated_bytes: f[6].parse::<u64>().ok(),
        });
    }
    rows
}

/// When a scripted fault fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// Nth `list_page` call (1-based).
    ListCall(u32),
    /// Nth `get_metadata` call overall (1-based).
    GetCall(u32),
    /// Nth metadata read inside a page (1-based page, 1-based index).
    GetInPage { page: u32, index: u32 },
}

/// A fault to inject. Text-free by construction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    Quota { retry_after: Option<u64> },
    Revoked,
    CursorExpired,
    Interrupted,
    Malformed,
    NotFound,
}

impl From<Fault> for ProviderError {
    fn from(f: Fault) -> ProviderError {
        match f {
            Fault::Quota { retry_after } => ProviderError::Quota { retry_after },
            Fault::Revoked => ProviderError::Revoked,
            Fault::CursorExpired => ProviderError::CursorExpired,
            Fault::Interrupted => ProviderError::Interrupted,
            Fault::Malformed => ProviderError::Malformed,
            Fault::NotFound => ProviderError::NotFound,
        }
    }
}

/// Synthetic provider over fixture rows with offset cursors ("0", "6", ...).
/// An unparseable cursor is reported as `CursorExpired`.
pub struct SyntheticProvider {
    rows: Vec<Metadata>,
    page_size: usize,
    faults: Vec<(Trigger, Fault)>,
    delays_ms: Vec<(Trigger, u64)>,
    list_calls: u32,
    get_calls: u32,
    page_no: u32,
    gets_in_page: u32,
}

impl SyntheticProvider {
    /// Provider for one of the four fictitious accounts (A, B, C, D).
    /// Unknown accounts yield an empty mailbox.
    pub fn csv(account: &str) -> SyntheticProvider {
        SyntheticProvider::from_rows(rows_for(account), 6)
    }

    /// Provider over explicit rows; lets tests build empty mailboxes,
    /// post-cutoff messages or unknown read states.
    pub fn from_rows(rows: Vec<Metadata>, page_size: usize) -> SyntheticProvider {
        SyntheticProvider {
            rows,
            page_size: page_size.max(1),
            faults: Vec::new(),
            delays_ms: Vec::new(),
            list_calls: 0,
            get_calls: 0,
            page_no: 0,
            gets_in_page: 0,
        }
    }

    /// Append one fault to the script (fires once, in script order).
    pub fn with_fault(mut self, trigger: Trigger, fault: Fault) -> Self {
        self.faults.push((trigger, fault));
        self
    }

    /// Optional simulated delay (milliseconds) after a triggering call.
    pub fn with_delay(mut self, trigger: Trigger, delay_ms: u64) -> Self {
        self.delays_ms.push((trigger, delay_ms));
        self
    }

    pub fn list_call_count(&self) -> u32 {
        self.list_calls
    }

    pub fn get_call_count(&self) -> u32 {
        self.get_calls
    }

    fn take_fault(&mut self, trigger: Trigger) -> Option<Fault> {
        if let Some(pos) = self.faults.iter().position(|(t, _)| *t == trigger) {
            return Some(self.faults.remove(pos).1);
        }
        None
    }

    fn take_delay(&mut self, trigger: Trigger) -> Option<u64> {
        if let Some(pos) = self.delays_ms.iter().position(|(t, _)| *t == trigger) {
            return Some(self.delays_ms.remove(pos).1);
        }
        None
    }
}

impl MailProvider for SyntheticProvider {
    fn list_page(&mut self, cursor: Option<&str>, limit: usize) -> Result<Page, ProviderError> {
        self.list_calls += 1;
        if let Some(f) = self.take_fault(Trigger::ListCall(self.list_calls)) {
            return Err(f.into());
        }
        if let Some(ms) = self.take_delay(Trigger::ListCall(self.list_calls)) {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        let start: usize = match cursor {
            None => 0,
            Some(c) => c
                .parse::<usize>()
                .map_err(|_| ProviderError::CursorExpired)?,
        };
        if start > self.rows.len() {
            return Err(ProviderError::CursorExpired);
        }
        let limit = if limit == 0 {
            self.page_size
        } else {
            limit.min(self.page_size)
        };
        let end = (start + limit).min(self.rows.len());
        let ids = self.rows[start..end].iter().map(|r| r.id.clone()).collect();
        let next = if end >= self.rows.len() {
            None
        } else {
            Some(end.to_string())
        };
        self.page_no += 1;
        self.gets_in_page = 0;
        Ok(Page { ids, next })
    }

    fn get_metadata(&mut self, id: &str) -> Result<Metadata, ProviderError> {
        self.get_calls += 1;
        self.gets_in_page += 1;
        if let Some(f) = self.take_fault(Trigger::GetCall(self.get_calls)) {
            return Err(f.into());
        }
        if let Some(f) = self.take_fault(Trigger::GetInPage {
            page: self.page_no,
            index: self.gets_in_page,
        }) {
            return Err(f.into());
        }
        if let Some(ms) = self.take_delay(Trigger::GetCall(self.get_calls)) {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        self.rows
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .ok_or(ProviderError::Malformed)
    }
}
