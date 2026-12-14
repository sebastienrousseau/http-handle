// SPDX-License-Identifier: Apache-2.0 OR MIT
// Copyright (c) 2023 - 2026 HTTP Handle

//! Test PKI, a TLS server on loopback, and a rustls client.

use crate::server::{Server, ShutdownSignal};
use crate::tests::{path_str, site};
use crate::tls::{TlsAcceptor, TlsConfig, TlsVersion};
use rcgen::{
    BasicConstraints, CertificateParams, DnType,
    ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, date_time_ymd,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, StreamOwned,
};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;
use tempfile::TempDir;

/// A certificate authority that issues server and client certificates.
pub(crate) struct Authority {
    pub(crate) issuer: Issuer<'static, KeyPair>,
    pub(crate) pem: String,
}

impl Authority {
    pub(crate) fn new(name: &str) -> Self {
        let mut params = CertificateParams::new(Vec::<String>::new())
            .expect("params");
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.distinguished_name.push(DnType::CommonName, name);
        let key = KeyPair::generate().expect("key");
        let pem = params.self_signed(&key).expect("ca").pem();
        Self {
            issuer: Issuer::new(params, key),
            pem,
        }
    }

    /// `(certificate PEM, key PEM)` for `name`, valid for `usage`.
    pub(crate) fn issue(
        &self,
        name: &str,
        usage: ExtendedKeyUsagePurpose,
        not_after: Option<(i32, u8, u8)>,
    ) -> (String, String) {
        let mut params = CertificateParams::new(vec![name.to_string()])
            .expect("params");
        params.distinguished_name.push(DnType::CommonName, name);
        params.extended_key_usages = vec![usage];
        if let Some((y, m, d)) = not_after {
            params.not_after = date_time_ymd(y, m, d);
        }
        let key = KeyPair::generate().expect("key");
        let cert = params.signed_by(&key, &self.issuer).expect("sign");
        (cert.pem(), key.serialize_pem())
    }
}

/// A served site plus the PEM files the server loads.
pub(crate) struct Pki {
    pub(crate) dir: TempDir,
    pub(crate) ca: Authority,
}

impl Pki {
    pub(crate) fn new() -> Self {
        let pki = Self {
            dir: TempDir::new().expect("tempdir"),
            ca: Authority::new("test ca"),
        };
        pki.write_server_cert("localhost", None);
        fs::write(pki.path("ca.pem"), &pki.ca.pem).expect("ca");
        pki
    }

    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    pub(crate) fn write_server_cert(
        &self,
        name: &str,
        not_after: Option<(i32, u8, u8)>,
    ) {
        let (cert, key) = self.ca.issue(
            name,
            ExtendedKeyUsagePurpose::ServerAuth,
            not_after,
        );
        fs::write(self.path("server.crt"), cert).expect("cert");
        fs::write(self.path("server.key"), key).expect("key");
    }

    pub(crate) fn config(&self) -> TlsConfig {
        TlsConfig::new(self.path("server.crt"), self.path("server.key"))
    }

    pub(crate) fn client(&self, versions: TlsVersion) -> ClientBuilder {
        ClientBuilder {
            ca_pem: self.ca.pem.clone(),
            versions,
            identity: None,
        }
    }
}

pub(crate) struct ClientBuilder {
    ca_pem: String,
    versions: TlsVersion,
    identity: Option<(String, String)>,
}

impl ClientBuilder {
    pub(crate) fn identity(
        mut self,
        identity: (String, String),
    ) -> Self {
        self.identity = Some(identity);
        self
    }

    pub(crate) fn build(self) -> Arc<ClientConfig> {
        let mut roots = RootCertStore::empty();
        roots
            .add(
                CertificateDer::from_pem_slice(self.ca_pem.as_bytes())
                    .expect("ca"),
            )
            .expect("root");
        #[allow(deprecated)]
        let provider =
            Arc::new(rustls::crypto::ring::default_provider());
        let versions: &[&rustls::SupportedProtocolVersion] =
            match self.versions {
                TlsVersion::Tls12 => &[&rustls::version::TLS12],
                TlsVersion::Tls13 => &[&rustls::version::TLS13],
            };
        let builder = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(versions)
            .expect("versions")
            .with_root_certificates(roots);
        let config = match self.identity {
            Some((cert, key)) => builder
                .with_client_auth_cert(
                    vec![
                        CertificateDer::from_pem_slice(cert.as_bytes())
                            .expect("cert"),
                    ],
                    PrivateKeyDer::from_pem_slice(key.as_bytes())
                        .expect("key"),
                )
                .expect("client auth"),
            None => builder.with_no_client_auth(),
        };
        Arc::new(config)
    }
}

/// A TLS server on loopback, stopped on drop.
pub(crate) struct Running {
    pub(crate) address: String,
    pub(crate) acceptor: Arc<TlsAcceptor>,
    pub(crate) shutdown: Arc<ShutdownSignal>,
    _root: TempDir,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.shutdown.shutdown();
    }
}

pub(crate) fn start(config: TlsConfig) -> Running {
    let root = site(&[("index.html", "secure hello")]);
    let server = Server::builder()
        .address("127.0.0.1:0")
        .document_root(path_str(root.path()))
        .build()
        .expect("server");
    let acceptor =
        Arc::new(TlsAcceptor::new(config).expect("acceptor"));
    let shutdown =
        Arc::new(ShutdownSignal::new(Duration::from_secs(2)));
    let (tx, rx) = mpsc::channel();
    let (a, s) = (Arc::clone(&acceptor), Arc::clone(&shutdown));
    let _ = thread::spawn(move || {
        server
            .start_tls(a, s, move |addr| tx.send(addr).expect("ready"))
            .expect("serve");
    });
    Running {
        address: rx
            .recv_timeout(Duration::from_secs(5))
            .expect("bound"),
        acceptor,
        shutdown,
        _root: root,
    }
}

pub(crate) type Client = StreamOwned<ClientConnection, TcpStream>;

pub(crate) fn connect(
    address: &str,
    config: Arc<ClientConfig>,
) -> Client {
    let tcp = TcpStream::connect(address).expect("connect");
    tcp.set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    let name = ServerName::try_from("localhost").expect("name");
    let connection =
        ClientConnection::new(config, name).expect("client");
    StreamOwned::new(connection, tcp)
}

/// Sends one request and reads until the response is complete or the
/// connection fails. Returns what was read.
pub(crate) fn get(
    client: &mut Client,
    connection: &str,
) -> std::io::Result<String> {
    let request = format!(
        "GET /index.html HTTP/1.1\r\nHost: localhost\r\nConnection: {connection}\r\n\r\n"
    );
    client.write_all(request.as_bytes())?;
    client.flush()?;
    let mut out = Vec::new();
    let mut chunk = [0_u8; 4096];
    while !String::from_utf8_lossy(&out).contains("secure hello") {
        match client.read(&mut chunk)? {
            0 => break,
            n => out.extend_from_slice(&chunk[..n]),
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

pub(crate) fn peer_certificate(client: &Client) -> Vec<u8> {
    client.conn.peer_certificates().expect("certs")[0].to_vec()
}
