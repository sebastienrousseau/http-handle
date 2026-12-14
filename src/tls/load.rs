// SPDX-License-Identifier: Apache-2.0 OR MIT
// Copyright (c) 2023 - 2026 HTTP Handle

//! Reading PEM files into a rustls server configuration.

use super::{TlsConfig, TlsError, TlsVersion, cert};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::WebPkiClientVerifier;
use rustls::{RootCertStore, ServerConfig, SupportedProtocolVersion};
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;

/// A loaded configuration and what it was loaded from.
#[derive(Debug)]
pub(super) struct Loaded {
    pub(super) config: Arc<ServerConfig>,
    pub(super) fingerprint: u64,
    pub(super) not_after: u64,
}

// Retain the pure-Rust/ring provider intentionally rather than pulling in aws-lc-rs C/CMake build dependencies.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn read_error(path: &Path, error: impl std::fmt::Display) -> TlsError {
    TlsError::Read {
        path: path.to_path_buf(),
        message: error.to_string(),
    }
}

fn certificates(
    path: &Path,
) -> Result<Vec<CertificateDer<'static>>, TlsError> {
    let certs = CertificateDer::pem_file_iter(path)
        .map_err(|e| read_error(path, e))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| read_error(path, e))?;
    if certs.is_empty() {
        return Err(TlsError::NoCertificate(path.to_path_buf()));
    }
    Ok(certs)
}

const TLS13_ONLY: &[&SupportedProtocolVersion] =
    &[&rustls::version::TLS13];
const TLS12_AND_13: &[&SupportedProtocolVersion] =
    &[&rustls::version::TLS13, &rustls::version::TLS12];

fn versions(
    min: TlsVersion,
) -> &'static [&'static SupportedProtocolVersion] {
    match min {
        TlsVersion::Tls13 => TLS13_ONLY,
        TlsVersion::Tls12 => TLS12_AND_13,
    }
}

fn client_verifier(
    path: &Path,
) -> Result<Arc<dyn rustls::server::danger::ClientCertVerifier>, TlsError>
{
    let mut roots = RootCertStore::empty();
    for ca in certificates(path)? {
        roots.add(ca).map_err(|e| {
            TlsError::Config(format!("{}: {e}", path.display()))
        })?;
    }
    WebPkiClientVerifier::builder_with_provider(
        Arc::new(roots),
        provider(),
    )
    .build()
    .map_err(|e| TlsError::Config(e.to_string()))
}

pub(super) fn load(settings: &TlsConfig) -> Result<Loaded, TlsError> {
    let fingerprint = fingerprint(settings);
    let chain = certificates(&settings.cert_chain_path)?;
    let not_after = cert::not_after(&chain[0]).ok_or_else(|| {
        TlsError::UnreadableExpiry(settings.cert_chain_path.clone())
    })?;
    let key = PrivateKeyDer::from_pem_file(&settings.private_key_path)
        .map_err(|e| read_error(&settings.private_key_path, e))?;
    let config = server_config(settings, chain, key)?;
    Ok(Loaded {
        config: Arc::new(config),
        fingerprint,
        not_after,
    })
}

fn config_error(error: impl std::fmt::Display) -> TlsError {
    TlsError::Config(error.to_string())
}

/// The rustls configuration: protocol floor, client verification,
/// certificate and ALPN.
fn server_config(
    settings: &TlsConfig,
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> Result<ServerConfig, TlsError> {
    let builder = ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(versions(settings.min_version))
        .map_err(config_error)?;
    let builder = match &settings.client_ca_path {
        Some(path) => {
            builder.with_client_cert_verifier(client_verifier(path)?)
        }
        None => builder.with_no_client_auth(),
    };
    let mut config =
        builder.with_single_cert(chain, key).map_err(config_error)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// A hash of the files' contents, to notice rotation regardless of
/// timestamp resolution. Unreadable files hash as empty.
pub(super) fn fingerprint(settings: &TlsConfig) -> u64 {
    let mut hasher = DefaultHasher::new();
    let paths = [
        Some(&settings.cert_chain_path),
        Some(&settings.private_key_path),
        settings.client_ca_path.as_ref(),
    ];
    for path in paths.into_iter().flatten() {
        fs::read(path).unwrap_or_default().hash(&mut hasher);
    }
    hasher.finish()
}
