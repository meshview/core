// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! Reaching the broker by whichever of its addresses answers first, IPv6
//! before IPv4, as Happy Eyeballs does (RFC 8305).
//!
//! The MQTT client tries a broker's addresses one after another within a
//! single timeout. Where IPv6 is routed but goes nowhere, the first address
//! hangs until that timeout runs out, every time, and the client never gets to
//! one that works (rumqtt issue 939, and its pull request 940, waiting since
//! January 2025). The client has no place to plug a connection of our own in,
//! but it can go through an HTTP proxy, and that is what this is: a proxy of
//! one, inside the process, on the loopback interface, that only ever opens
//! the way to the broker. It connects as Happy Eyeballs does and then passes
//! the bytes along, so TLS, its server name and the WebSocket's `Host` are
//! still the broker's, end to end.
//!
//! Meshview has the same file. A fix to one goes in the other; and the day the
//! client tries addresses this way by itself, both go.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, lookup_host};
use tokio::task::{JoinHandle, JoinSet};
use tracing::{debug, warn};

/// How long an attempt gets before the next address is tried as well: the
/// "Connection Attempt Delay" RFC 8305 recommends.
pub const ATTEMPT_DELAY: Duration = Duration::from_millis(250);

/// The longest request the proxy reads: a `CONNECT` line and a few headers.
const MAX_REQUEST: usize = 4096;

/// The proxy, listening, and where.
pub struct Proxy {
    pub addr: SocketAddr,
    task: JoinHandle<()>,
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Starts the proxy on a port of its own on the loopback interface, open only
/// to `host:port`.
pub async fn start(host: &str, port: u16) -> io::Result<Proxy> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?;
    let target = (host.to_ascii_lowercase(), port);
    let task = tokio::spawn(async move {
        loop {
            let Ok((client, _)) = listener.accept().await else {
                continue;
            };
            let target = target.clone();
            tokio::spawn(async move {
                if let Err(e) = serve(client, &target.0, target.1).await {
                    debug!("the connection to the broker went: {e}");
                }
            });
        }
    });
    Ok(Proxy { addr, task })
}

/// Answers one `CONNECT`, to the broker only, and then passes the bytes along.
async fn serve(mut client: TcpStream, host: &str, port: u16) -> io::Result<()> {
    let request = read_request(&mut client).await?;
    if connect_target(&request).as_ref() != Some(&(host.to_string(), port)) {
        client
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
            .await?;
        return Err(io::Error::other(
            "a request for somewhere else than the broker",
        ));
    }
    let mut broker = match connect(host, port, ATTEMPT_DELAY).await {
        Ok(broker) => broker,
        Err(e) => {
            warn!("could not reach {host}:{port} at any of its addresses: {e}");
            client
                .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
                .await?;
            return Err(e);
        }
    };
    client
        .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
        .await?;
    tokio::io::copy_bidirectional(&mut client, &mut broker).await?;
    Ok(())
}

/// The request's head, up to the blank line that ends it.
async fn read_request(client: &mut TcpStream) -> io::Result<String> {
    let mut request = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    // One byte at a time, so that nothing after the head is taken from what
    // the client sends next, the TLS or MQTT that follows.
    while !request.ends_with(b"\r\n\r\n") {
        if request.len() >= MAX_REQUEST || client.read(&mut byte).await? == 0 {
            return Err(io::Error::other("not a proxy request"));
        }
        request.push(byte[0]);
    }
    String::from_utf8(request).map_err(|_| io::Error::other("not a proxy request"))
}

/// Where a `CONNECT host:port HTTP/1.1` request asks to go.
fn connect_target(request: &str) -> Option<(String, u16)> {
    let mut words = request.lines().next()?.split_whitespace();
    if words.next()? != "CONNECT" {
        return None;
    }
    let authority = words.next()?;
    let (host, port) = authority.rsplit_once(':')?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    Some((host.to_ascii_lowercase(), port.parse().ok()?))
}

/// The addresses in the order RFC 8305 tries them: the families taking turns,
/// starting with the one the resolver put first, IPv6 where there is any.
fn interleave(addrs: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let first_v6 = addrs.first().is_none_or(SocketAddr::is_ipv6);
    let (mut v6, mut v4): (Vec<_>, Vec<_>) = addrs.into_iter().partition(SocketAddr::is_ipv6);
    v6.reverse();
    v4.reverse();
    let mut ordered = Vec::with_capacity(v6.len() + v4.len());
    let (mut first, mut second) = if first_v6 { (v6, v4) } else { (v4, v6) };
    while !first.is_empty() || !second.is_empty() {
        ordered.extend(first.pop());
        ordered.extend(second.pop());
    }
    ordered
}

/// Connects to `host:port` as Happy Eyeballs does: each address in turn,
/// the next one started `delay` after the last, or at once if that one
/// failed, and the first to connect kept.
pub async fn connect(host: &str, port: u16, delay: Duration) -> io::Result<TcpStream> {
    let addrs = interleave(lookup_host((host, port)).await?.collect());
    connect_to(addrs, delay).await
}

/// [`connect`], to addresses already resolved and ordered.
pub async fn connect_to(addrs: Vec<SocketAddr>, delay: Duration) -> io::Result<TcpStream> {
    let mut pending = addrs.into_iter();
    let mut attempts = JoinSet::new();
    let mut last_error = None;

    loop {
        if let Some(addr) = pending.next() {
            attempts.spawn(async move { (addr, TcpStream::connect(addr).await) });
        } else if attempts.is_empty() {
            return Err(last_error
                .unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no addresses")));
        }
        // Until the next attempt is due, or until one finishes: a success is
        // the answer; a failure starts the next one at once. With nothing
        // left to start, only the attempts running are waited for.
        tokio::select! {
            Some(done) = attempts.join_next() => match done {
                Ok((addr, Ok(stream))) => {
                    debug!("connected to {addr}");
                    return Ok(stream);
                }
                Ok((addr, Err(e))) => {
                    debug!("{addr}: {e}");
                    last_error = Some(e);
                }
                Err(e) => last_error = Some(io::Error::other(e)),
            },
            () = tokio::time::sleep(delay), if pending.len() > 0 => {}
            // Nothing running and nothing left to start.
            else => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    use std::time::Instant;

    fn v4(last: u8) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, last)), 443)
    }

    fn v6(last: u16) -> SocketAddr {
        SocketAddr::new(
            IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, last)),
            443,
        )
    }

    #[test]
    fn the_families_take_turns_starting_with_the_first() {
        assert_eq!(
            interleave(vec![v6(1), v6(2), v4(1), v4(2), v4(3)]),
            [v6(1), v4(1), v6(2), v4(2), v4(3)]
        );
        assert_eq!(interleave(vec![v4(1), v6(1)]), [v4(1), v6(1)]);
        assert!(interleave(Vec::new()).is_empty());
    }

    #[test]
    fn only_a_connect_to_the_broker_is_read() {
        assert_eq!(
            connect_target("CONNECT MQTT.example.org:443 HTTP/1.1\r\nHost: x\r\n\r\n"),
            Some(("mqtt.example.org".into(), 443))
        );
        assert_eq!(
            connect_target("CONNECT [2001:db8::1]:8883 HTTP/1.1\r\n\r\n"),
            Some(("2001:db8::1".into(), 8883))
        );
        assert_eq!(connect_target("GET / HTTP/1.1\r\n\r\n"), None);
        assert_eq!(connect_target("CONNECT nowhere HTTP/1.1\r\n\r\n"), None);
    }

    /// An address that never answers: one of TEST-NET's, routed nowhere, or,
    /// where the network says so at once, one that fails. Either way it must
    /// not hold the connection up for longer than the attempt delay.
    #[tokio::test]
    async fn an_address_that_hangs_does_not_hold_the_others_up() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let working = listener.local_addr().unwrap();
        let hanging = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 9);
        let delay = Duration::from_millis(100);

        let started = Instant::now();
        let stream = connect_to(vec![hanging, working], delay).await.unwrap();

        assert_eq!(stream.peer_addr().unwrap(), working);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn the_first_address_wins_when_it_answers() {
        let first = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let second = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let (first, second) = (first.local_addr().unwrap(), second.local_addr().unwrap());

        let stream = connect_to(vec![first, second], Duration::from_millis(250))
            .await
            .unwrap();

        assert_eq!(stream.peer_addr().unwrap(), first);
    }

    #[tokio::test]
    async fn when_none_answers_the_last_error_is_said() {
        // A port nothing listens on, on the loopback: refused at once.
        let closed = {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            listener.local_addr().unwrap()
        };
        let error = connect_to(vec![closed], Duration::from_millis(50))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused);
        assert!(
            connect_to(Vec::new(), Duration::from_millis(50))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn the_proxy_opens_the_way_to_the_broker_and_nowhere_else() {
        let broker = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = broker.local_addr().unwrap().port();
        let proxy = start("localhost", port).await.unwrap();

        // Somewhere else: refused.
        let mut client = TcpStream::connect(proxy.addr).await.unwrap();
        client
            .write_all(b"CONNECT example.org:443 HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let mut answer = String::new();
        client.read_to_string(&mut answer).await.unwrap();
        assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");

        // The broker: through, and the bytes after the request reach it.
        let mut client = TcpStream::connect(proxy.addr).await.unwrap();
        client
            .write_all(format!("CONNECT LocalHost:{port} HTTP/1.1\r\n\r\nhello").as_bytes())
            .await
            .unwrap();
        let (mut accepted, _) = broker.accept().await.unwrap();
        let mut said = [0u8; 5];
        accepted.read_exact(&mut said).await.unwrap();
        assert_eq!(&said, b"hello");
        let mut answer = [0u8; 39];
        client.read_exact(&mut answer).await.unwrap();
        assert_eq!(&answer, b"HTTP/1.1 200 Connection established\r\n\r\n");
    }
}
