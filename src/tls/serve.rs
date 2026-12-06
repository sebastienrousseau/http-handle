// SPDX-License-Identifier: Apache-2.0 OR MIT
// Copyright (c) 2023 - 2026 HTTP Handle

//! The TLS accept loop and per-connection HTTP/1.1 handling.

use super::TlsAcceptor;
use super::status::{HANDSHAKE_FAILURES, HANDSHAKES};
use crate::request::Request;
use crate::response::Response;
use crate::server::{
    ConnectionPolicy, KEEPALIVE_IDLE_TIMEOUT, MAX_KEEPALIVE_REQUESTS,
    Server, ShutdownSignal, respond, response_from_error,
};
use std::io::{self, BufRead, BufReader, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

type TlsStream =
    rustls::StreamOwned<rustls::ServerConnection, TcpStream>;

const MIN_IDLE_SLEEP: Duration = Duration::from_micros(100);
const MAX_IDLE_SLEEP: Duration = Duration::from_millis(5);

impl Server {
    /// Serves HTTPS on the server's address until `shutdown` is
    /// requested, then waits for open connections to finish.
    ///
    /// Every connection must complete a TLS handshake under
    /// `acceptor`'s rules before any request is read; see
    /// [`crate::tls`]. `on_ready` receives the bound address. Unlike
    /// [`Server::start`], this does not install a Ctrl+C handler: call
    /// [`ShutdownSignal::shutdown`] to stop.
    ///
    /// # Errors
    ///
    /// Returns an error when the address cannot be bound.
    pub fn start_tls<F>(
        &self,
        acceptor: Arc<TlsAcceptor>,
        shutdown: Arc<ShutdownSignal>,
        on_ready: F,
    ) -> io::Result<()>
    where
        F: FnOnce(String),
    {
        let listener = TcpListener::bind(self.address())?;
        on_ready(listener.local_addr()?.to_string());
        listener.set_nonblocking(true)?;
        let mut idle = MIN_IDLE_SLEEP;
        while !shutdown.is_shutdown_requested() {
            match listener.accept() {
                Ok((tcp, _)) => {
                    idle = MIN_IDLE_SLEEP;
                    self.spawn_tls_connection(
                        tcp, &acceptor, &shutdown,
                    );
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(idle);
                    idle = (idle * 2).min(MAX_IDLE_SLEEP);
                }
                Err(e) => log::warn!("tls accept failed: {e}"),
            }
        }
        let _ = shutdown.wait_for_shutdown();
        Ok(())
    }

    fn spawn_tls_connection(
        &self,
        tcp: TcpStream,
        acceptor: &Arc<TlsAcceptor>,
        shutdown: &Arc<ShutdownSignal>,
    ) {
        let (server, acceptor, shutdown) =
            (self.clone(), Arc::clone(acceptor), Arc::clone(shutdown));
        shutdown.connection_started();
        let _ = thread::spawn(move || {
            if let Err(error) =
                serve_connection(&server, &acceptor, tcp)
            {
                log::debug!("tls connection ended: {error}");
            }
            shutdown.connection_finished();
        });
    }
}

/// Handshakes, then answers requests until the client or the
/// keep-alive policy closes the connection.
fn serve_connection(
    server: &Server,
    acceptor: &TlsAcceptor,
    tcp: TcpStream,
) -> io::Result<()> {
    tcp.set_nonblocking(false)?;
    let _ = tcp.set_nodelay(true);
    let timeout = server
        .connection_timeout()
        .unwrap_or(Duration::from_secs(30));
    tcp.set_read_timeout(Some(timeout))?;
    tcp.set_write_timeout(Some(timeout))?;
    let peer = tcp.peer_addr().ok();
    let stream = match acceptor.handshake(tcp) {
        Ok(stream) => stream,
        Err(error) => {
            let _ = HANDSHAKE_FAILURES.fetch_add(1, Ordering::Relaxed);
            log::warn!(
                "tls handshake refused peer={} error={error}",
                peer.map_or_else(
                    || "unknown".into(),
                    |p| p.to_string()
                )
            );
            return Err(error);
        }
    };
    let _ = HANDSHAKES.fetch_add(1, Ordering::Relaxed);
    let mut reader = BufReader::new(stream);
    exchange(server, &mut reader, peer.map(|p| p.ip()))?;
    let stream = reader.get_mut();
    stream.conn.send_close_notify();
    stream.flush()
}

/// The keep-alive request loop on an established TLS stream.
fn exchange(
    server: &Server,
    reader: &mut BufReader<TlsStream>,
    peer: Option<IpAddr>,
) -> io::Result<()> {
    for i in 0..MAX_KEEPALIVE_REQUESTS {
        if i > 0 {
            reader
                .get_ref()
                .sock
                .set_read_timeout(Some(KEEPALIVE_IDLE_TIMEOUT))?;
        }
        // A client that closes between requests is done, not malformed.
        if reader.fill_buf().map_or(true, <[u8]>::is_empty) {
            return Ok(());
        }
        let (mut response, policy) =
            next_response(server, reader, peer);
        response.set_connection_header(policy.header_value());
        let stream = reader.get_mut();
        response.send(stream).map_err(io::Error::other)?;
        stream.flush()?;
        if policy == ConnectionPolicy::Close {
            return Ok(());
        }
    }
    Ok(())
}

/// Reads one request and answers it; a malformed request closes.
fn next_response(
    server: &Server,
    reader: &mut BufReader<TlsStream>,
    peer: Option<IpAddr>,
) -> (Response, ConnectionPolicy) {
    match Request::from_reader(reader) {
        Ok(request) => (
            respond(server, &request, peer),
            ConnectionPolicy::from_request(&request),
        ),
        Err(error) => (
            response_from_error(&error, server.document_root()),
            ConnectionPolicy::Close,
        ),
    }
}
