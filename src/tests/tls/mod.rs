// SPDX-License-Identifier: Apache-2.0 OR MIT
// Copyright (c) 2023 - 2026 HTTP Handle

//! Real TLS handshakes over loopback against certificates generated
//! at test time.

mod support;

use crate::tls::{
    CertificateStatus, TlsAcceptor, TlsConfig, TlsError, TlsVersion,
    stats,
};
use rcgen::ExtendedKeyUsagePurpose;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use support::{Authority, Pki, connect, get, peer_certificate, start};

#[test]
fn tls13_request_is_served() {
    let pki = Pki::new();
    let running = start(pki.config());
    let mut client = connect(
        &running.address,
        pki.client(TlsVersion::Tls13).build(),
    );
    let body = get(&mut client, "close").expect("response");
    assert!(body.starts_with("HTTP/1.1 200"), "{body}");
    assert!(body.contains("secure hello"));
    assert_eq!(
        client.conn.protocol_version(),
        Some(rustls::ProtocolVersion::TLSv1_3)
    );
}

#[test]
fn plaintext_request_is_refused() {
    let pki = Pki::new();
    let running = start(pki.config());
    let mut tcp =
        TcpStream::connect(&running.address).expect("connect");
    tcp.set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    tcp.write_all(
        b"GET /index.html HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .expect("write");
    let mut out = Vec::new();
    let _ = tcp.read_to_end(&mut out);
    assert!(!out.starts_with(b"HTTP/"), "plaintext got an HTTP answer");
    assert!(!String::from_utf8_lossy(&out).contains("secure hello"));
}

#[test]
fn tls12_client_is_refused_by_default() {
    let pki = Pki::new();
    let running = start(pki.config());
    let before = stats().handshake_failures;
    let mut client = connect(
        &running.address,
        pki.client(TlsVersion::Tls12).build(),
    );
    assert!(get(&mut client, "close").is_err());
    thread::sleep(Duration::from_millis(100));
    assert!(stats().handshake_failures > before);
}

#[test]
fn tls12_client_is_served_when_the_floor_is_lowered() {
    let pki = Pki::new();
    let running =
        start(pki.config().with_min_version(TlsVersion::Tls12));
    let mut client = connect(
        &running.address,
        pki.client(TlsVersion::Tls12).build(),
    );
    let body = get(&mut client, "close").expect("response");
    assert!(body.starts_with("HTTP/1.1 200"), "{body}");
}

#[test]
fn mtls_refuses_a_client_without_a_certificate() {
    let pki = Pki::new();
    let running =
        start(pki.config().with_client_ca(pki.path("ca.pem")));
    let mut client = connect(
        &running.address,
        pki.client(TlsVersion::Tls13).build(),
    );
    let outcome = get(&mut client, "close");
    assert!(
        outcome
            .as_ref()
            .map_or(true, |body| !body.contains("secure hello")),
        "{outcome:?}"
    );
}

#[test]
fn mtls_refuses_a_certificate_from_another_ca() {
    let pki = Pki::new();
    let running =
        start(pki.config().with_client_ca(pki.path("ca.pem")));
    let rogue = Authority::new("rogue ca");
    let identity = rogue.issue(
        "client",
        ExtendedKeyUsagePurpose::ClientAuth,
        None,
    );
    let config =
        pki.client(TlsVersion::Tls13).identity(identity).build();
    let mut client = connect(&running.address, config);
    let outcome = get(&mut client, "close");
    assert!(
        outcome
            .as_ref()
            .map_or(true, |body| !body.contains("secure hello")),
        "{outcome:?}"
    );
}

#[test]
fn mtls_serves_a_trusted_client_certificate() {
    let pki = Pki::new();
    let running =
        start(pki.config().with_client_ca(pki.path("ca.pem")));
    let identity = pki.ca.issue(
        "client",
        ExtendedKeyUsagePurpose::ClientAuth,
        None,
    );
    let config =
        pki.client(TlsVersion::Tls13).identity(identity).build();
    let mut client = connect(&running.address, config);
    let body = get(&mut client, "close").expect("response");
    assert!(body.starts_with("HTTP/1.1 200"), "{body}");
}

#[test]
fn reload_rotates_new_connections_and_keeps_open_ones() {
    let pki = Pki::new();
    let running = start(pki.config());
    let config = pki.client(TlsVersion::Tls13).build();
    let mut open = connect(&running.address, Arc::clone(&config));
    assert!(
        get(&mut open, "keep-alive").expect("first").contains("200")
    );
    let original = peer_certificate(&open);

    assert!(!running.acceptor.reload_if_changed().expect("unchanged"));
    pki.write_server_cert("localhost", None);
    assert!(running.acceptor.reload_if_changed().expect("reloaded"));

    let mut fresh = connect(&running.address, config);
    assert!(get(&mut fresh, "close").expect("fresh").contains("200"));
    assert_ne!(peer_certificate(&fresh), original);
    // The connection opened before the reload is still served.
    assert!(get(&mut open, "close").expect("second").contains("200"));
    assert_eq!(peer_certificate(&open), original);
}

#[test]
fn failed_reload_keeps_the_current_certificate() {
    let pki = Pki::new();
    let running = start(pki.config());
    fs::write(pki.path("server.crt"), "not a certificate")
        .expect("write");
    assert!(matches!(
        running.acceptor.reload(),
        Err(TlsError::NoCertificate(_))
    ));
    let mut client = connect(
        &running.address,
        pki.client(TlsVersion::Tls13).build(),
    );
    assert!(get(&mut client, "close").expect("served").contains("200"));
}

#[test]
fn reloader_thread_picks_up_rotated_files() {
    let pki = Pki::new();
    let running = start(pki.config());
    let before =
        running.acceptor.certificate_status().not_after_unix_secs;
    let _handle = Arc::clone(&running.acceptor).spawn_reloader(
        Duration::from_millis(20),
        Arc::clone(&running.shutdown),
    );
    pki.write_server_cert("localhost", Some((2040, 1, 1)));
    let deadline = SystemTime::now() + Duration::from_secs(5);
    while running.acceptor.certificate_status().not_after_unix_secs
        == before
    {
        assert!(
            SystemTime::now() < deadline,
            "reloader never reloaded"
        );
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        running.acceptor.certificate_status().not_after_unix_secs,
        2_208_988_800
    );
}

#[test]
fn expiry_status_warns_inside_the_window() {
    let pki = Pki::new();
    pki.write_server_cert("localhost", Some((2030, 1, 10)));
    let acceptor = TlsAcceptor::new(pki.config()).expect("acceptor");
    let not_after = acceptor.certificate_status().not_after_unix_secs;
    assert_eq!(not_after, 1_894_233_600); // 2030-01-10T00:00:00Z

    let at = |days_before: u64| {
        let now = UNIX_EPOCH
            + Duration::from_secs(not_after - days_before * 86_400);
        CertificateStatus::at(not_after, now, 30)
    };
    let early = at(60);
    assert!(!early.expiring_soon && !early.expired);
    assert_eq!(early.warning(Path::new("server.crt")), None);

    let soon = at(9);
    assert!(soon.expiring_soon);
    assert_eq!(
        soon.warning(Path::new("server.crt")).as_deref(),
        Some(
            "tls certificate server.crt expires in 9 days: renew it and reload"
        )
    );

    let expired = CertificateStatus::at(
        not_after,
        UNIX_EPOCH + Duration::from_secs(not_after + 1),
        30,
    );
    assert!(expired.expired && !expired.expiring_soon);
    assert_eq!(expired.remaining, Duration::ZERO);
    assert!(
        expired
            .warning(Path::new("x"))
            .expect("msg")
            .contains("expired")
    );
}

#[test]
fn missing_and_invalid_files_are_reported() {
    let pki = Pki::new();
    let missing =
        TlsConfig::new(pki.path("nope.crt"), pki.path("server.key"));
    assert!(matches!(
        TlsAcceptor::new(missing),
        Err(TlsError::Read { .. })
    ));

    let bad_key =
        TlsConfig::new(pki.path("server.crt"), pki.path("ca.pem"));
    assert!(matches!(
        TlsAcceptor::new(bad_key),
        Err(TlsError::Read { .. })
    ));

    fs::write(pki.path("empty.pem"), "").expect("write");
    let empty_ca = pki.config().with_client_ca(pki.path("empty.pem"));
    assert!(matches!(
        TlsAcceptor::new(empty_ca),
        Err(TlsError::NoCertificate(_))
    ));

    let other = Authority::new("other");
    let (_, other_key) =
        other.issue("x", ExtendedKeyUsagePurpose::ServerAuth, None);
    fs::write(pki.path("other.key"), other_key).expect("write");
    let mismatched =
        TlsConfig::new(pki.path("server.crt"), pki.path("other.key"));
    assert!(matches!(
        TlsAcceptor::new(mismatched),
        Err(TlsError::Config(_))
    ));
}

#[test]
fn check_expiry_reports_expiring_and_expired_certificates() {
    let pki = Pki::new();
    pki.write_server_cert("localhost", Some((2030, 1, 10)));
    let config = pki.config().with_expiry_warning_days(36_500);
    let acceptor = TlsAcceptor::new(config.clone()).expect("acceptor");
    assert_eq!(acceptor.config(), &config);
    let soon = acceptor.check_expiry();
    assert!(soon.expiring_soon && !soon.expired);

    pki.write_server_cert("localhost", Some((2020, 1, 1)));
    let expired = TlsAcceptor::new(pki.config()).expect("acceptor");
    let status = expired.check_expiry();
    assert!(status.expired && !status.expiring_soon);
}

#[test]
fn malformed_request_over_tls_is_answered_and_closed() {
    let pki = Pki::new();
    let running = start(pki.config());
    let mut client = connect(
        &running.address,
        pki.client(TlsVersion::Tls13).build(),
    );
    client.write_all(b"NOT A REQUEST\r\n\r\n").expect("write");
    client.flush().expect("flush");
    let mut out = Vec::new();
    let _ = client.read_to_end(&mut out);
    let text = String::from_utf8_lossy(&out);
    assert!(text.starts_with("HTTP/1.1 4"), "{text}");
    assert!(!text.contains("secure hello"));
}

#[test]
fn corrupt_pem_files_are_reported() {
    let pki = Pki::new();
    fs::write(
        pki.path("garbled.pem"),
        "-----BEGIN CERTIFICATE-----\n!!!!\n-----END CERTIFICATE-----\n",
    )
    .expect("write");
    let garbled =
        TlsConfig::new(pki.path("garbled.pem"), pki.path("server.key"));
    assert!(matches!(
        TlsAcceptor::new(garbled),
        Err(TlsError::Read { .. })
    ));

    // Valid PEM whose contents are not a certificate: the CA store
    // refuses it.
    fs::write(
        pki.path("not-a-cert.pem"),
        "-----BEGIN CERTIFICATE-----\naGVsbG8=\n-----END CERTIFICATE-----\n",
    )
    .expect("write");
    let bad_ca =
        pki.config().with_client_ca(pki.path("not-a-cert.pem"));
    assert!(matches!(
        TlsAcceptor::new(bad_ca),
        Err(TlsError::Config(_))
    ));
}

#[test]
fn config_builders_and_serde_defaults() {
    let config = TlsConfig::new("a.crt", "a.key")
        .with_client_ca("ca.pem")
        .with_min_version(TlsVersion::Tls12)
        .with_expiry_warning_days(7);
    assert_eq!(
        config.client_ca_path.as_deref(),
        Some(Path::new("ca.pem"))
    );
    assert_eq!(config.min_version, TlsVersion::Tls12);
    assert_eq!(config.expiry_warning_days, 7);
    let parsed: TlsConfig = serde_json::from_str(
        r#"{"cert_chain_path":"a.crt","private_key_path":"a.key"}"#,
    )
    .expect("json");
    assert_eq!(parsed, TlsConfig::new("a.crt", "a.key"));
}

#[cfg(feature = "enterprise")]
#[test]
fn enterprise_policy_converts_to_a_config() {
    use crate::enterprise::TlsPolicy;
    assert_eq!(TlsConfig::from_policy(&TlsPolicy::default()), Ok(None));
    let plain = TlsPolicy {
        enabled: true,
        cert_chain_path: Some("a.crt".into()),
        private_key_path: Some("a.key".into()),
        mtls_enabled: false,
        client_ca_bundle_path: None,
    };
    assert_eq!(
        TlsConfig::from_policy(&plain),
        Ok(Some(TlsConfig::new("a.crt", "a.key")))
    );
    let mut policy = TlsPolicy {
        enabled: true,
        cert_chain_path: Some("a.crt".into()),
        private_key_path: Some("a.key".into()),
        mtls_enabled: true,
        client_ca_bundle_path: None,
    };
    assert_eq!(
        TlsConfig::from_policy(&policy),
        Err(TlsError::MissingPath("client_ca_bundle_path"))
    );
    policy.client_ca_bundle_path = Some("ca.pem".into());
    let config =
        TlsConfig::from_policy(&policy).expect("ok").expect("on");
    assert_eq!(
        config.client_ca_path.as_deref(),
        Some(Path::new("ca.pem"))
    );
    policy.cert_chain_path = None;
    assert_eq!(
        TlsConfig::from_policy(&policy),
        Err(TlsError::MissingPath("cert_chain_path"))
    );
}

#[test]
fn certificate_dates_parse() {
    use crate::tls::cert::{not_after, parse_time};
    assert_eq!(parse_time(0x17, b"300110000000Z"), Some(1_894_233_600));
    assert_eq!(
        parse_time(0x18, b"20300110000000Z"),
        Some(1_894_233_600)
    );
    assert_eq!(parse_time(0x17, b"700101000000Z"), Some(0));
    assert_eq!(parse_time(0x17, b"491231235959Z"), Some(2_524_607_999));
    for bad in [
        &b"300110000000"[..],
        b"3001100000Z",
        b"30011000000aZ",
        b"301310000000Z",
        b"300100000000Z",
        b"300110240000Z",
        b"300110006000Z",
    ] {
        assert_eq!(parse_time(0x17, bad), None, "{bad:?}");
    }
    assert_eq!(parse_time(0x18, b"19690101000000Z"), None);
    assert_eq!(parse_time(0x04, b"300110000000Z"), None);
    assert_eq!(not_after(&[]), None);
    assert_eq!(not_after(&[0x30, 0x81]), None);
    assert_eq!(not_after(&[0x30, 0x80]), None);
    assert_eq!(not_after(&[0x04, 0x00]), None);
    assert_eq!(not_after(&[0x30, 0x02, 0x30, 0x00]), None);
}

#[test]
fn unparseable_certificate_expiry_is_reported() {
    let pki = Pki::new();
    // Valid PEM framing around bytes that are not a certificate.
    fs::write(
        pki.path("server.crt"),
        "-----BEGIN CERTIFICATE-----\nMAA=\n-----END CERTIFICATE-----\n",
    )
    .expect("write");
    assert!(matches!(
        TlsAcceptor::new(pki.config()),
        Err(TlsError::UnreadableExpiry(_))
    ));
}

proptest::proptest! {
    #[test]
    fn certificate_parser_never_panics(bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..256)) {
        let _ = crate::tls::cert::not_after(&bytes);
    }
}
