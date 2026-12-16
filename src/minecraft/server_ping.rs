//! Lightweight Minecraft Server List Ping (SLP) client for the Servers tab.

use std::{
    io::{Read, Write},
    net::{TcpStream, ToSocketAddrs},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};

const IO_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_PACKET_BYTES: usize = 1024 * 1024;
const PROTOCOL_VERSION: i32 = 763;

/// Splits a Minecraft server address into `(host, explicit_port)`.
///
/// Supports IPv4/domain (`play.example.com`, `play.example.com:25566`) and bracketed
/// IPv6 (`[::1]`, `[::1]:25566`).
pub(crate) fn parse_server_address(address: &str) -> Result<(&str, Option<u16>)> {
    let trimmed = address.trim();
    ensure!(!trimmed.is_empty(), "Server address is empty");
    if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((host, after)) = rest.split_once(']') else {
            bail!("Invalid bracketed IPv6 server address");
        };
        ensure!(!host.is_empty(), "Server address host is empty");
        if after.is_empty() {
            return Ok((host, None));
        }
        let port_str = after
            .strip_prefix(':')
            .context("Expected :port after bracketed IPv6 host")?;
        let port: u16 = port_str.parse().context("Invalid server port")?;
        return Ok((host, Some(port)));
    }
    if let Some((host, port_str)) = trimmed.rsplit_once(':')
        && !host.contains(':')
        && !host.is_empty()
        && !port_str.is_empty()
    {
        let port: u16 = port_str.parse().context("Invalid server port")?;
        return Ok((host, Some(port)));
    }
    Ok((trimmed, None))
}

/// Queries a Minecraft server via Server List Ping (resolving SRV records if port omitted)
/// and returns the current online player count.
pub(crate) fn ping_server(address: &str, cancelled: &AtomicBool) -> Result<Option<u32>> {
    if cancelled.load(Ordering::Relaxed) {
        bail!("Ping cancelled");
    }
    let (raw_host, explicit_port) = parse_server_address(address)?;
    let (host, port) = if let Some(port) = explicit_port {
        (raw_host.to_owned(), port)
    } else if !raw_host.contains(':') && raw_host.parse::<std::net::IpAddr>().is_err() {
        let srv_query = format!("_minecraft._tcp.{raw_host}");
        match super::server_lookup::lookup(&srv_query, cancelled) {
            Ok(Some((srv_host, srv_port))) => (srv_host, srv_port),
            _ => (raw_host.to_owned(), super::DEFAULT_MINECRAFT_PORT),
        }
    } else {
        (raw_host.to_owned(), super::DEFAULT_MINECRAFT_PORT)
    };
    if cancelled.load(Ordering::Relaxed) {
        bail!("Ping cancelled");
    }

    let addr = (host.as_str(), port)
        .to_socket_addrs()
        .with_context(|| format!("Resolve {host}:{port}"))?
        .next()
        .with_context(|| format!("No socket addresses resolved for {host}:{port}"))?;
    let mut stream =
        TcpStream::connect_timeout(&addr, IO_TIMEOUT).with_context(|| format!("Connect {host}:{port}"))?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;

    // Send Handshake (0x00) + Status Request (0x00)
    let mut handshake = Vec::with_capacity(64);
    write_varint(&mut handshake, 0x00);
    write_varint(&mut handshake, PROTOCOL_VERSION);
    write_mc_string(&mut handshake, &host)?;
    handshake.extend_from_slice(&port.to_be_bytes());
    write_varint(&mut handshake, 1);

    let mut packet = Vec::with_capacity(handshake.len() + 8);
    write_varint(&mut packet, handshake.len() as i32);
    packet.extend_from_slice(&handshake);
    // Status request: length=1, id=0x00
    packet.extend_from_slice(&[0x01, 0x00]);
    stream.write_all(&packet)?;

    let packet_len = usize::try_from(read_varint(&mut stream)?).context("Negative SLP length")?;
    ensure!(packet_len > 0 && packet_len <= MAX_PACKET_BYTES, "Invalid SLP response length");
    let mut body = vec![0_u8; packet_len];
    stream.read_exact(&mut body)?;

    let mut slice = body.as_slice();
    let packet_id = read_varint(&mut slice)?;
    ensure!(packet_id == 0x00, "Unexpected SLP packet id {packet_id}");
    let json_len = usize::try_from(read_varint(&mut slice)?).context("Negative JSON string length")?;
    ensure!(json_len <= slice.len(), "Truncated SLP JSON payload");
    let parsed: serde_json::Value =
        serde_json::from_slice(&slice[..json_len]).context("Parse SLP status JSON")?;
    Ok(parsed
        .get("players")
        .and_then(|p| p.get("online"))
        .and_then(|v| v.as_u64())
        .and_then(|n| u32::try_from(n).ok()))
}

fn write_varint(out: &mut Vec<u8>, value: i32) {
    let mut v = value as u32;
    loop {
        if (v & !0x7F) == 0 {
            out.push(v as u8);
            return;
        }
        out.push(((v & 0x7F) as u8) | 0x80);
        v >>= 7;
    }
}

fn write_mc_string(out: &mut Vec<u8>, s: &str) -> Result<()> {
    let bytes = s.as_bytes();
    ensure!(bytes.len() <= 32767, "Hostname exceeds Minecraft string limit");
    write_varint(out, bytes.len() as i32);
    out.extend_from_slice(bytes);
    Ok(())
}

fn read_varint<R: Read>(reader: &mut R) -> Result<i32> {
    let mut result = 0_u32;
    for shift in (0..32).step_by(7) {
        let mut byte = [0_u8; 1];
        reader.read_exact(&mut byte)?;
        let read = byte[0];
        ensure!(shift < 28 || read <= 0x0F, "VarInt is too big");
        result |= u32::from(read & 0x7F) << shift;
        if (read & 0x80) == 0 {
            return Ok(result as i32);
        }
    }
    bail!("VarInt is too big")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn varint_preserves_signed_boundaries_and_rejects_bits_outside_i32() -> Result<()> {
        for value in [i32::MIN, -1, 0, 127, 128, i32::MAX] {
            let mut encoded = Vec::new();
            write_varint(&mut encoded, value);
            let mut bytes = encoded.as_slice();
            assert_eq!(read_varint(&mut bytes)?, value);
            assert!(bytes.is_empty());
        }

        let mut above_maximum_width = [0x80, 0x80, 0x80, 0x80, 0x10].as_slice();
        assert!(read_varint(&mut above_maximum_width).is_err());
        Ok(())
    }

    #[test]
    fn parses_ipv4_ipv6_and_default_port_addresses() -> Result<()> {
        assert_eq!(parse_server_address("play.example.org")?, ("play.example.org", None));
        assert_eq!(
            parse_server_address("play.example.org:19132")?,
            ("play.example.org", Some(19132))
        );
        assert_eq!(parse_server_address("[::1]:25566")?, ("::1", Some(25566)));
        assert_eq!(parse_server_address("[::1]")?, ("::1", None));
        assert!(parse_server_address("  ").is_err());
        Ok(())
    }

    #[test]
    fn ping_server_reads_online_player_count_from_slp_response() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let server = std::thread::spawn(move || -> Result<()> {
            let (mut conn, _) = listener.accept()?;
            // Consume handshake + status request
            let h_len = usize::try_from(read_varint(&mut conn)?)?;
            let mut h_buf = vec![0_u8; h_len];
            conn.read_exact(&mut h_buf)?;
            let req_len = usize::try_from(read_varint(&mut conn)?)?;
            let mut req_buf = vec![0_u8; req_len];
            conn.read_exact(&mut req_buf)?;

            let json = br#"{"version":{"name":"1.21","protocol":767},"players":{"max":100,"online":42}}"#;
            let mut payload = Vec::new();
            write_varint(&mut payload, 0x00);
            write_varint(&mut payload, json.len() as i32);
            payload.extend_from_slice(json);

            let mut frame = Vec::new();
            write_varint(&mut frame, payload.len() as i32);
            frame.extend_from_slice(&payload);
            conn.write_all(&frame)?;
            Ok(())
        });

        let online = ping_server(&format!("127.0.0.1:{}", addr.port()), &AtomicBool::new(false))?;
        server.join().unwrap()?;
        assert_eq!(online, Some(42));
        Ok(())
    }
}
