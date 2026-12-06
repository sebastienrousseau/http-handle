// SPDX-License-Identifier: Apache-2.0 OR MIT
// Copyright (c) 2023 - 2026 HTTP Handle

//! TLS termination with a TLS 1.3 floor, optional mutual TLS, and
//! certificate reload without a restart.
//!
//! A [`TlsAcceptor`] loads a certificate chain and private key (and,
//! for mTLS, a bundle of client CA certificates) from PEM files and
//! serves through [`Server::start_tls`](crate::Server::start_tls):
//!
//! - **Encryption is required.** The listener speaks only TLS; a
//!   plaintext request fails the handshake and the connection is
//!   closed without an HTTP response.
//! - **TLS 1.3 by default.** [`TlsVersion::Tls13`] is the floor unless
//!   [`TlsConfig::with_min_version`] lowers it to TLS 1.2.
//! - **Mutual TLS.** With [`TlsConfig::with_client_ca`], every client
//!   must present a certificate that chains to one of those CAs; a
//!   missing or untrusted certificate fails the handshake.
//! - **Rotation.** [`TlsAcceptor::reload`] re-reads the files and
//!   swaps the configuration in place: new connections use the new
//!   certificate, connections already open keep theirs. A reload that
//!   fails leaves the previous certificate serving.
//!   [`TlsAcceptor::spawn_reloader`] checks the files periodically and
//!   reloads when they change.
//! - **Expiry warnings.** Every load and every periodic check logs a
//!   `warn` line once the certificate is within
//!   [`TlsConfig::expiry_warning_days`] of expiry, and an `error` line
//!   once it has expired. [`TlsAcceptor::certificate_status`] reports
//!   the same data for health checks.
//!
//! Handshake failures, reloads and reload failures are counted in
//! [`stats`].
//!
//! # Examples
//!
//! ```rust,no_run
//! use http_handle::tls::{TlsAcceptor, TlsConfig};
//! use http_handle::{Server, ShutdownSignal};
//! use std::sync::Arc;
//! use std::time::Duration;
//!
//! let config = TlsConfig::new("server.crt", "server.key")
//!     .with_client_ca("clients-ca.pem");
//! let acceptor = Arc::new(TlsAcceptor::new(config).expect("load certs"));
//! let shutdown = Arc::new(ShutdownSignal::default());
//! let _reloader = acceptor.clone().spawn_reloader(
//!     Duration::from_secs(60),
//!     shutdown.clone(),
//! );
//! let server = Server::new("0.0.0.0:8443", "./public");
//! server
//!     .start_tls(acceptor, shutdown, |addr| println!("https://{addr}"))
//!     .expect("serve");
//! ```

pub(crate) mod cert;
mod load;
mod serve;
mod status;

pub use status::{CertificateStatus, TlsStats, stats};

use crate::server::ShutdownSignal;
use load::{Loaded, fingerprint, load};
use rustls::ServerConfig;
use serde::{Deserialize, Serialize};
use status::{RELOAD_FAILURES, RELOADS};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};
use thiserror::Error;

/// The oldest protocol version a [`TlsAcceptor`] accepts.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
pub enum TlsVersion {
    /// Accept TLS 1.2 and TLS 1.3.
    Tls12,
    /// Accept TLS 1.3 only. The default.
    #[default]
    Tls13,
}

/// Where the certificates live and how strict the handshake is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlsConfig {
    /// PEM file with the server certificate first, then any
    /// intermediates.
    pub cert_chain_path: PathBuf,
    /// PEM file with the server's private key (PKCS#8, PKCS#1 or SEC1).
    pub private_key_path: PathBuf,
    /// PEM bundle of CA certificates that client certificates must
    /// chain to. `Some` turns on mutual TLS.
    #[serde(default)]
    pub client_ca_path: Option<PathBuf>,
    /// The oldest protocol version accepted.
    #[serde(default)]
    pub min_version: TlsVersion,
    /// Days before expiry from which a warning is logged.
    #[serde(default = "default_warning_days")]
    pub expiry_warning_days: u64,
}

fn default_warning_days() -> u64 {
    30
}

impl TlsConfig {
    /// TLS 1.3 only, no client certificates, warnings 30 days ahead.
    pub fn new(
        cert_chain_path: impl Into<PathBuf>,
        private_key_path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            cert_chain_path: cert_chain_path.into(),
            private_key_path: private_key_path.into(),
            client_ca_path: None,
            min_version: TlsVersion::default(),
            expiry_warning_days: default_warning_days(),
        }
    }

    /// Requires client certificates issued by a CA in `path`.
    pub fn with_client_ca(mut self, path: impl Into<PathBuf>) -> Self {
        self.client_ca_path = Some(path.into());
        self
    }

    /// Sets the oldest protocol version accepted.
    pub fn with_min_version(mut self, version: TlsVersion) -> Self {
        self.min_version = version;
        self
    }

    /// Sets how many days before expiry the warning starts.
    pub fn with_expiry_warning_days(mut self, days: u64) -> Self {
        self.expiry_warning_days = days;
        self
    }

    /// Builds a configuration from the enterprise
    /// [`TlsPolicy`](crate::enterprise::TlsPolicy). Returns `Ok(None)`
    /// when the policy leaves TLS disabled.
    ///
    /// # Errors
    ///
    /// Returns [`TlsError::MissingPath`] when TLS (or mTLS) is enabled
    /// without the path it needs.
    #[cfg(feature = "enterprise")]
    pub fn from_policy(
        policy: &crate::enterprise::TlsPolicy,
    ) -> Result<Option<Self>, TlsError> {
        if !policy.enabled {
            return Ok(None);
        }
        let required = |path: &Option<PathBuf>, name: &'static str| {
            path.clone().ok_or(TlsError::MissingPath(name))
        };
        let mut config = Self::new(
            required(&policy.cert_chain_path, "cert_chain_path")?,
            required(&policy.private_key_path, "private_key_path")?,
        );
        if policy.mtls_enabled {
            config = config.with_client_ca(required(
                &policy.client_ca_bundle_path,
                "client_ca_bundle_path",
            )?);
        }
        Ok(Some(config))
    }
}

/// Why certificates could not be loaded.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum TlsError {
    /// A file could not be read or is not valid PEM.
    #[error("cannot read {path}: {message}")]
    Read {
        /// The file.
        path: PathBuf,
        /// The underlying error.
        message: String,
    },
    /// The certificate file holds no certificate.
    #[error("{0} contains no certificate")]
    NoCertificate(PathBuf),
    /// The server certificate's validity could not be read.
    #[error("{0}: cannot read the certificate's expiry date")]
    UnreadableExpiry(PathBuf),
    /// TLS is enabled but a path it needs is not set.
    #[error("TLS is enabled but `{0}` is not set")]
    MissingPath(&'static str),
    /// rustls refused the key, certificates or client CA bundle.
    #[error("invalid TLS configuration: {0}")]
    Config(String),
}

/// Terminates TLS for [`Server::start_tls`](crate::Server::start_tls)
/// and owns the certificate lifecycle. Share it with an [`Arc`].
#[derive(Debug)]
pub struct TlsAcceptor {
    settings: TlsConfig,
    loaded: RwLock<Loaded>,
}

impl TlsAcceptor {
    /// Loads the certificates named by `config`.
    ///
    /// # Errors
    ///
    /// Returns a [`TlsError`] when a file is missing or unreadable, the
    /// key does not match, or the client CA bundle is empty or invalid.
    pub fn new(config: TlsConfig) -> Result<Self, TlsError> {
        let loaded = load(&config)?;
        let acceptor = Self {
            settings: config,
            loaded: RwLock::new(loaded),
        };
        let _ = acceptor.check_expiry();
        Ok(acceptor)
    }

    /// The configuration this acceptor loads from.
    pub fn config(&self) -> &TlsConfig {
        &self.settings
    }

    /// Re-reads the files and serves new connections with them.
    /// Connections already open are not interrupted. On error the
    /// previous certificates stay in use.
    ///
    /// # Errors
    ///
    /// Returns the [`TlsError`] that stopped the new files loading.
    pub fn reload(&self) -> Result<CertificateStatus, TlsError> {
        match load(&self.settings) {
            Ok(fresh) => {
                *self
                    .loaded
                    .write()
                    .unwrap_or_else(PoisonError::into_inner) = fresh;
                let _ = RELOADS.fetch_add(1, Ordering::Relaxed);
                log::info!(
                    "tls certificates reloaded from {}",
                    self.settings.cert_chain_path.display()
                );
                Ok(self.check_expiry())
            }
            Err(error) => {
                let _ = RELOAD_FAILURES.fetch_add(1, Ordering::Relaxed);
                log::error!(
                    "tls reload failed, keeping the current certificate: {error}"
                );
                Err(error)
            }
        }
    }

    /// Reloads when any of the files changed since the last load.
    /// Returns whether a reload happened.
    ///
    /// # Errors
    ///
    /// Returns the [`TlsError`] from [`TlsAcceptor::reload`].
    pub fn reload_if_changed(&self) -> Result<bool, TlsError> {
        let current = self.read_loaded().fingerprint;
        if fingerprint(&self.settings) == current {
            return Ok(false);
        }
        self.reload().map(|_| true)
    }

    /// Validity of the certificate being served now.
    pub fn certificate_status(&self) -> CertificateStatus {
        CertificateStatus::at(
            self.read_loaded().not_after,
            SystemTime::now(),
            self.settings.expiry_warning_days,
        )
    }

    /// [`TlsAcceptor::certificate_status`], logging a warning when the
    /// certificate is close to expiry and an error once it has expired.
    pub fn check_expiry(&self) -> CertificateStatus {
        let status = self.certificate_status();
        if let Some(message) =
            status.warning(&self.settings.cert_chain_path)
        {
            if status.expired {
                log::error!("{message}");
            } else {
                log::warn!("{message}");
            }
        }
        status
    }

    /// Starts a thread that every `interval` reloads changed files and
    /// checks expiry, until `shutdown` is requested.
    pub fn spawn_reloader(
        self: Arc<Self>,
        interval: Duration,
        shutdown: Arc<ShutdownSignal>,
    ) -> JoinHandle<()> {
        thread::spawn(move || {
            while sleep_unless_shutdown(interval, &shutdown) {
                let _ = self.reload_if_changed();
                let _ = self.check_expiry();
            }
        })
    }

    /// The configuration new connections use.
    fn current(&self) -> Arc<ServerConfig> {
        Arc::clone(&self.read_loaded().config)
    }

    fn read_loaded(&self) -> std::sync::RwLockReadGuard<'_, Loaded> {
        self.loaded.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Completes the server side of the handshake on `tcp`.
    fn handshake(
        &self,
        mut tcp: TcpStream,
    ) -> std::io::Result<
        rustls::StreamOwned<rustls::ServerConnection, TcpStream>,
    > {
        let mut connection =
            rustls::ServerConnection::new(self.current())
                .map_err(std::io::Error::other)?;
        while connection.is_handshaking() {
            let _ = connection.complete_io(&mut tcp)?;
        }
        Ok(rustls::StreamOwned::new(connection, tcp))
    }
}

/// Sleeps for `interval` in short steps. Returns `false` once
/// `shutdown` is requested.
fn sleep_unless_shutdown(
    interval: Duration,
    shutdown: &ShutdownSignal,
) -> bool {
    let step = Duration::from_millis(50).min(interval);
    let mut slept = Duration::ZERO;
    while slept < interval {
        if shutdown.is_shutdown_requested() {
            return false;
        }
        thread::sleep(step);
        slept += step;
    }
    !shutdown.is_shutdown_requested()
}
