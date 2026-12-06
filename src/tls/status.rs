// SPDX-License-Identifier: Apache-2.0 OR MIT
// Copyright (c) 2023 - 2026 HTTP Handle

//! Certificate validity and the TLS counters.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Validity of the certificate being served.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CertificateStatus {
    /// End of the validity period, in seconds since the Unix epoch.
    pub not_after_unix_secs: u64,
    /// Time left; zero once expired.
    pub remaining: Duration,
    /// The certificate has expired.
    pub expired: bool,
    /// The certificate expires within the warning window.
    pub expiring_soon: bool,
}

impl CertificateStatus {
    /// Status at `now` for a certificate ending at `not_after_unix_secs`
    /// with a warning window of `warning_days`.
    pub fn at(
        not_after_unix_secs: u64,
        now: SystemTime,
        warning_days: u64,
    ) -> Self {
        let now = now
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        let remaining = not_after_unix_secs.saturating_sub(now);
        let expired = now >= not_after_unix_secs;
        Self {
            not_after_unix_secs,
            remaining: Duration::from_secs(remaining),
            expired,
            expiring_soon: !expired
                && remaining <= warning_days.saturating_mul(86_400),
        }
    }

    /// The operator-facing message, when there is something to act on.
    pub fn warning(&self, path: &Path) -> Option<String> {
        if self.expired {
            return Some(format!(
                "tls certificate {} has expired: replace it and reload",
                path.display()
            ));
        }
        self.expiring_soon.then(|| {
            format!(
                "tls certificate {} expires in {} days: renew it and reload",
                path.display(),
                self.remaining.as_secs() / 86_400
            )
        })
    }
}

pub(super) static HANDSHAKES: AtomicUsize = AtomicUsize::new(0);
pub(super) static HANDSHAKE_FAILURES: AtomicUsize = AtomicUsize::new(0);
pub(super) static RELOADS: AtomicUsize = AtomicUsize::new(0);
pub(super) static RELOAD_FAILURES: AtomicUsize = AtomicUsize::new(0);

/// TLS counters since the process started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TlsStats {
    /// Completed handshakes.
    pub handshakes: usize,
    /// Handshakes refused or failed: plaintext, an old protocol
    /// version, a missing or untrusted client certificate.
    pub handshake_failures: usize,
    /// Successful certificate reloads.
    pub reloads: usize,
    /// Reloads that failed and kept the previous certificate.
    pub reload_failures: usize,
}

/// Returns the TLS counters.
pub fn stats() -> TlsStats {
    TlsStats {
        handshakes: HANDSHAKES.load(Ordering::Relaxed),
        handshake_failures: HANDSHAKE_FAILURES.load(Ordering::Relaxed),
        reloads: RELOADS.load(Ordering::Relaxed),
        reload_failures: RELOAD_FAILURES.load(Ordering::Relaxed),
    }
}
