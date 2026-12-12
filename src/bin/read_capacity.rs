//! Read-only probe for SOYAL 12H / 15H parameter commands. Sends no write commands.
//!
//! Usage:
//!   read_capacity.exe [--host 192.168.1.127] [--port 1621] [--did 1] [--timeout 3]
//!                     [--raw 12:15] [--raw 15]
//!
//! Output is ASCII so it prints correctly in any console code page.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

fn checksum(body: &[u8]) -> (u8, u8) {
    let mut xor = 0xFFu8;
    for b in body {
        xor ^= b;
    }
    let sum: u32 = body.iter().map(|&b| b as u32).sum::<u32>() + xor as u32;
    (xor, sum as u8)
}

fn build_short(did: u8, cmd: u8, data: &[u8]) -> Vec<u8> {
    let mut body = vec![did, cmd];
    body.extend_from_slice(data);
    let (x, s) = checksum(&body);
    let mut p = vec![0x7E, (body.len() + 2) as u8];
    p.extend_from_slice(&body);
    p.push(x);
    p.push(s);
    p
}

/// Standard Large packet (FF 00 5A A5), used by 8FH face commands.
fn build_large(did: u8, cmd: u8, data: &[u8]) -> Vec<u8> {
    let mut body = vec![did, cmd];
    body.extend_from_slice(data);
    let len = body.len() + 2;
    let mut p = vec![0xFF, 0x00, 0x5A, 0xA5, (len >> 8) as u8, (len & 0xFF) as u8];
    p.extend_from_slice(&body);
    let (x, s) = checksum(&body);
    p.push(x);
    p.push(s);
    p
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Read one reply packet (short 7E or large FF 00 5A A5). Returns raw bytes + rest of buffer.
fn read_packet(stream: &mut TcpStream) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        if buf.len() >= 2 && buf[0] == 0x7E {
            let total = buf[1] as usize + 2;
            if buf.len() >= total {
                buf.truncate(total);
                return Ok(buf);
            }
        }
        if buf.len() >= 6 && buf.starts_with(&[0xFF, 0x00, 0x5A, 0xA5]) {
            let len = (((buf[4] as usize) << 8) | buf[5] as usize) & 0x0FFF;
            let total = 6 + len;
            if buf.len() >= total {
                buf.truncate(total);
                return Ok(buf);
            }
        }
        match stream.read(&mut tmp) {
            Ok(0) => return Err("connection closed by clock".into()),
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock
                || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                return Err(if buf.is_empty() {
                    "timeout, no reply".into()
                } else {
                    format!("timeout with partial reply: {}", hex(&buf))
                })
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

fn show(label: &str, tx: &[u8], rx: Result<Vec<u8>, String>) {
    println!("[{label}]");
    println!("  tx: {}", hex(tx));
    match rx {
        Err(e) => println!("  rx: <{e}>"),
        Ok(raw) => {
            println!("  rx: {}  ({} bytes)", hex(&raw), raw.len());
            let (did, cmd, data) = if raw[0] == 0x7E && raw.len() >= 5 {
                (raw[2], raw[3], &raw[4..raw.len() - 2])
            } else if raw.len() >= 8 {
                (raw[6], raw[7], &raw[8..raw.len() - 2])
            } else {
                (0, 0, &raw[..0])
            };
            println!("  did={did:02X} cmd={cmd:02X} data={}", hex(data));
            if !data.is_empty() {
                let dec = data
                    .iter()
                    .map(|b| b.to_string())
                    .collect::<Vec<_>>()
                    .join(" ");
                println!("  data as decimal bytes: {dec}");
            }
            if (label.contains("8F 31") || label.contains("8F 21")) && data.len() >= 2 {
                let n = u16::from_be_bytes([data[data.len() - 2], data[data.len() - 1]]);
                println!("  -> face template count = {n}");
            }
        }
    }
    println!();
}

fn main() {
    let mut host = "192.168.1.127".to_string();
    let mut port: u16 = 1621;
    let mut did: u8 = 1;
    let mut timeout: u64 = 3;
    let mut raws: Vec<(u8, Vec<u8>)> = Vec::new();
    let mut face_addrs: Vec<u16> = Vec::new();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let val = || args.get(i + 1).cloned().unwrap_or_default();
        match args[i].as_str() {
            "--host" => {
                host = val();
                i += 2;
            }
            "--port" => {
                port = val().parse().unwrap_or(1621);
                i += 2;
            }
            "--did" => {
                did = val().parse().unwrap_or(1);
                i += 2;
            }
            "--timeout" => {
                timeout = val().parse().unwrap_or(3);
                i += 2;
            }
            "--raw" => {
                let spec = val();
                let mut parts = spec.splitn(2, ':');
                let cmd = u8::from_str_radix(parts.next().unwrap_or(""), 16).unwrap_or(0);
                let data = parts
                    .next()
                    .map(|d| {
                        d.split_whitespace()
                            .filter_map(|t| u8::from_str_radix(t, 16).ok())
                            .collect()
                    })
                    .unwrap_or_default();
                raws.push((cmd, data));
                i += 2;
            }
            "--addr" => {
                face_addrs.push(val().parse().unwrap_or(0));
                i += 2;
            }
            "-h" | "--help" => {
                println!("read_capacity.exe [--host IP] [--port N] [--did N] [--timeout SECS] [--addr N]... [--raw CMD:HEXDATA]");
                return;
            }
            other => {
                eprintln!("unknown argument: {other}");
                std::process::exit(2);
            }
        }
    }

    let addr = format!("{host}:{port}");
    let rt = Duration::from_secs(timeout);
    let mut stream = match TcpStream::connect(&addr) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("connect {addr} failed: {e}");
            std::process::exit(1);
        }
    };
    let _ = stream.set_read_timeout(Some(rt));
    let _ = stream.set_write_timeout(Some(rt));
    println!("target {addr}, did={did}, timeout={timeout}s\n");

    // Warm-up: 24H is safe and known to work on this model.
    let warm = build_short(did, 0x24, &[]);
    let warm_rx = stream
        .write_all(&warm)
        .map_err(|e| e.to_string())
        .and_then(|_| read_packet(&mut stream));
    show("warm-up 24H (read RTC/version)", &warm, warm_rx);

    let mut queue: Vec<(String, u8, Vec<u8>, bool)> = vec![
        ("12H sub 15 (available users)".to_string(), 0x12, vec![0x15], false),
        ("12H sub 15 + 00".to_string(), 0x12, vec![0x15, 0x00], false),
        ("12H sub 19 (known-good baseline)".to_string(), 0x12, vec![0x19], false),
        ("15H no data".to_string(), 0x15, vec![], false),
        ("15H data 00".to_string(), 0x15, vec![0x00], false),
        ("12H no data".to_string(), 0x12, vec![], false),
        (
            "8F 31 total faces (addr FFFFFFFF)".to_string(),
            0x8F,
            vec![0x31, 0xFF, 0xFF, 0xFF, 0xFF],
            true,
        ),
        (
            "8F 21 total (doc example; may be fingerprint)".to_string(),
            0x8F,
            vec![0x21, 0xFF, 0xFF, 0xFF, 0xFF],
            true,
        ),
    ];
    let mut addrs = vec![1u16];
    for a in face_addrs {
        if !addrs.contains(&a) {
            addrs.push(a);
        }
    }
    for a in addrs {
        queue.push((
            format!("8F 31 face count for addr {a}"),
            0x8F,
            vec![0x31, 0, 0, (a >> 8) as u8, a as u8],
            true,
        ));
    }
    for (c, d) in raws {
        queue.push((format!("raw {c:02X} {}", hex(&d)), c, d, false));
    }

    for (label, cmd, data, large) in queue {
        let tx = if large {
            build_large(did, cmd, &data)
        } else {
            build_short(did, cmd, &data)
        };
        let rx = stream
            .write_all(&tx)
            .map_err(|e| e.to_string())
            .and_then(|_| read_packet(&mut stream));
        if let Err(e) = &rx {
            if e.contains("closed") {
                // Reconnect once and retry this probe.
                println!("  (connection closed, reconnecting)\n");
                match TcpStream::connect(&addr) {
                    Ok(s) => {
                        let _ = s.set_read_timeout(Some(rt));
                        let _ = s.set_write_timeout(Some(rt));
                        stream = s;
                        let retry = stream
                            .write_all(&tx)
                            .map_err(|e| e.to_string())
                            .and_then(|_| read_packet(&mut stream));
                        show(&label, &tx, retry);
                        continue;
                    }
                    Err(e) => {
                        show(&label, &tx, Err(format!("reconnect failed: {e}")));
                        continue;
                    }
                }
            }
        }
        show(&label, &tx, rx);
    }

    println!("done (read-only, nothing was written to the clock)");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_short_matches_documented_poll_packet() {
        // 18H ping: 7E 04 01 18 E6 FF (datasheet / PRD)
        assert_eq!(hex(&build_short(1, 0x18, &[])), "7E 04 01 18 E6 FF");
    }

    #[test]
    fn build_large_matches_documented_face_counter_packet() {
        // Protocol 2.29.15 example: 8F 21 addr 0001
        let pkt = build_large(1, 0x8F, &[0x21, 0x00, 0x00, 0x00, 0x01]);
        assert_eq!(hex(&pkt), "FF 00 5A A5 00 09 01 8F 21 00 00 00 01 51 03");
    }
}
