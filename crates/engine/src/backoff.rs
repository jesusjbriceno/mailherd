//! Worker retry backoff (S8).

use std::time::Duration;

/// Wait after `failures` consecutive failed rounds: 4 s doubling, capped at 5 min.
pub fn storage_retry_delay(failures: u32) -> Duration {
    const BASE_MS: u64 = 4_000;
    const CAP_MS: u64 = 5 * 60 * 1_000;
    let shift = failures.saturating_sub(1).min(63);
    let factor = 1u64 << shift;
    Duration::from_millis(BASE_MS.saturating_mul(factor).min(CAP_MS))
}
