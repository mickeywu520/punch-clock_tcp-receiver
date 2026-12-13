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

use sha2::{Digest, Sha256};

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

/// 這次探測要解讀哪一種回覆。
#[derive(Clone, Copy)]
enum Kind {
    Plain,
    Face,
    User(u16),
    Alias(u16),
}

fn show(label: &str, tx: &[u8], rx: Result<Vec<u8>, String>) -> Option<Vec<u8>> {
    println!("[{label}]");
    println!("  tx: {}", hex(tx));
    match rx {
        Err(e) => {
            println!("  rx: <{e}>");
            None
        }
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
            println!();
            Some(data.to_vec())
        }
    }
}

/// 87H 單筆：回覆為 `Source(1) + 24 bytes`（沒有 Source 時直接 24 bytes）。
fn print_user(addr: u16, data: &[u8]) {
    let rec = if data.len() >= 25 && (data.len() - 1) % 24 == 0 {
        &data[1..25]
    } else if data.len() >= 24 {
        &data[..24]
    } else {
        println!("  -> addr {addr}: 沒有人員資料（回覆 {} bytes）\n", data.len());
        return;
    };
    let uid = &rec[0..8];
    if uid.iter().all(|&b| b == 0xFF) {
        println!("  -> addr {addr}: 空位（UID 全 FF）\n");
        return;
    }
    let site = u16::from_be_bytes([uid[4], uid[5]]);
    let card = u16::from_be_bytes([uid[6], uid[7]]);
    println!(
        "  -> addr {addr}: uid={} site:card={site}:{card} mode=0x{:02X} zone={} g1={} g2={} expire=20{:02}-{:02}-{:02}\n",
        hex(uid),
        rec[12],
        rec[13],
        rec[14],
        rec[15],
        rec[16],
        rec[17],
        rec[18]
    );
}

/// 2EH 單筆姓名：16 bytes Big5，`00` 或全 `FF` 代表沒有姓名。
fn print_alias(addr: u16, data: &[u8]) {
    if data.is_empty() {
        println!("  -> addr {addr}: 姓名回覆空\n");
        return;
    }
    let rec = &data[..data.len().min(16)];
    let end = rec.iter().position(|&b| b == 0).unwrap_or(rec.len());
    let slice = &rec[..end];
    if slice.is_empty() || slice.iter().all(|&b| b == 0xFF) {
        println!("  -> addr {addr}: 姓名 = (空)  raw={}\n", hex(rec));
        return;
    }
    let (text, _, _) = encoding_rs::BIG5.decode(slice);
    println!(
        "  -> addr {addr}: 姓名 = \"{}\"  raw={}\n",
        text.trim(),
        hex(slice)
    );
}

/// 送一個指令並回傳 `(cmd, data)`。
fn request(stream: &mut TcpStream, tx: &[u8]) -> Result<(u8, Vec<u8>), String> {
    stream.write_all(tx).map_err(|e| e.to_string())?;
    let raw = read_packet(stream)?;
    if raw[0] == 0x7E && raw.len() >= 5 {
        Ok((raw[3], raw[4..raw.len() - 2].to_vec()))
    } else if raw.len() >= 8 {
        Ok((raw[7], raw[8..raw.len() - 2].to_vec()))
    } else {
        Err(format!("short reply: {}", hex(&raw)))
    }
}

/// 開新連線並暖機（8FH 不能是新連線的第一道指令）。
fn fresh(host: &str, port: u16, did: u8, timeout: Duration) -> Result<TcpStream, String> {
    let mut s = TcpStream::connect((host, port)).map_err(|e| e.to_string())?;
    let _ = s.set_read_timeout(Some(timeout));
    let _ = s.set_write_timeout(Some(timeout));
    request(&mut s, &build_short(did, 0x24, &[]))?;
    Ok(s)
}

/// 單一位址讀完整 784 bytes 人臉模板並印 SHA-256（用來比對雲端與卡鐘的模板）。
/// 每段都重開連線：卡鐘在連續未回應的 8FH 之後會把連線踢掉（os error 10054）。
fn face_hash(host: &str, port: u16, did: u8, timeout: Duration, addr: u16) {
    println!("[face hash addr {addr}]");
    let mut out = Vec::with_capacity(784);
    for (offset, size) in [(0u16, 200u16), (200, 200), (400, 200), (600, 184)] {
        let mut chunk: Option<Vec<u8>> = None;
        for attempt in 1..=2 {
            let mut data = vec![0x33u8];
            data.extend_from_slice(&(addr as u32).to_be_bytes());
            data.extend_from_slice(&offset.to_be_bytes());
            data.extend_from_slice(&size.to_be_bytes());
            let r = fresh(host, port, did, timeout)
                .and_then(|mut s| request(&mut s, &build_large(did, 0x8F, &data)));
            match r {
                Ok((0x03, d)) if d.len() > 1 => {
                    chunk = Some(d);
                    break;
                }
                Ok((cmd, _)) => {
                    println!("  offset {offset}: echo 0x{cmd:02X}（此位址沒臉）\n");
                    return;
                }
                Err(e) => {
                    if attempt == 2 {
                        println!("  offset {offset}: {e}\n");
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        }
        let Some(d) = chunk else { return };
        let body = &d[1..];
        if body.len() < size as usize {
            println!("  offset {offset}: short {} < {size}\n", body.len());
            return;
        }
        out.extend_from_slice(&body[..size as usize]);
        std::thread::sleep(Duration::from_millis(200));
    }
    let digest = Sha256::digest(&out);
    println!(
        "  bytes={} sha256={}\n",
        out.len(),
        digest.iter().map(|b| format!("{b:02x}")).collect::<String>()
    );
}

fn main() {
    let mut host = "192.168.1.127".to_string();
    let mut port: u16 = 1621;
    let mut did: u8 = 1;
    let mut timeout: u64 = 3;
    let mut raws: Vec<(u8, Vec<u8>)> = Vec::new();
    let mut face_addrs: Vec<u16> = Vec::new();
    let mut hash_addrs: Vec<u16> = Vec::new();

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
            "--face-hash" => {
                hash_addrs.push(val().parse().unwrap_or(0));
                i += 2;
            }
            "-h" | "--help" => {
                println!("read_capacity.exe [--host IP] [--port N] [--did N] [--timeout SECS] [--addr N]... [--face-hash N]... [--raw CMD:HEXDATA]");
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

    let mut queue: Vec<(String, u8, Vec<u8>, bool, Kind)> = vec![
        (
            "12H sub 15 (available users)".to_string(),
            0x12,
            vec![0x15],
            false,
            Kind::Plain,
        ),
        ("12H sub 15 + 00".to_string(), 0x12, vec![0x15, 0x00], false, Kind::Plain),
        ("12H sub 19 (known-good baseline)".to_string(), 0x12, vec![0x19], false, Kind::Plain),
        ("15H no data".to_string(), 0x15, vec![], false, Kind::Plain),
        ("15H data 00".to_string(), 0x15, vec![0x00], false, Kind::Plain),
        ("12H no data".to_string(), 0x12, vec![], false, Kind::Plain),
        (
            "8F 31 total faces (addr FFFFFFFF)".to_string(),
            0x8F,
            vec![0x31, 0xFF, 0xFF, 0xFF, 0xFF],
            true,
            Kind::Face,
        ),
        (
            "8F 21 total (doc example; may be fingerprint)".to_string(),
            0x8F,
            vec![0x21, 0xFF, 0xFF, 0xFF, 0xFF],
            true,
            Kind::Face,
        ),
    ];
    let mut addrs = vec![1u16];
    for a in face_addrs {
        if !addrs.contains(&a) {
            addrs.push(a);
        }
    }
    for a in addrs {
        let hi = (a >> 8) as u8;
        let lo = a as u8;
        queue.push((
            format!("87H 人員資料 addr {a}"),
            0x87,
            vec![hi, lo, 0x01],
            false,
            Kind::User(a),
        ));
        queue.push((
            format!("2EH 姓名 addr {a}"),
            0x2E,
            vec![0x00, hi, lo, 0x01],
            false,
            Kind::Alias(a),
        ));
        queue.push((
            format!("8F 31 face count for addr {a}"),
            0x8F,
            vec![0x31, 0, 0, hi, lo],
            true,
            Kind::Face,
        ));
    }
    for (c, d) in raws {
        queue.push((format!("raw {c:02X} {}", hex(&d)), c, d, false, Kind::Plain));
    }

    for (label, cmd, data, large, kind) in queue {
        let tx = if large {
            build_large(did, cmd, &data)
        } else {
            build_short(did, cmd, &data)
        };
        let mut rx = stream
            .write_all(&tx)
            .map_err(|e| e.to_string())
            .and_then(|_| read_packet(&mut stream));
        if let Err(e) = &rx {
            if e.contains("closed") {
                // Reconnect once and retry this probe.
                println!("  (connection closed, reconnecting)\n");
                rx = match TcpStream::connect(&addr) {
                    Ok(s) => {
                        let _ = s.set_read_timeout(Some(rt));
                        let _ = s.set_write_timeout(Some(rt));
                        stream = s;
                        stream
                            .write_all(&tx)
                            .map_err(|e| e.to_string())
                            .and_then(|_| read_packet(&mut stream))
                    }
                    Err(e) => Err(format!("reconnect failed: {e}")),
                };
            }
        }
        if let Some(decoded) = show(&label, &tx, rx) {
            match kind {
                Kind::User(a) => print_user(a, &decoded),
                Kind::Alias(a) => print_alias(a, &decoded),
                Kind::Plain | Kind::Face => {}
            }
        }
    }

    // 卡鐘一次只收一條連線：先關掉前面那條，否則新連線會被立刻關閉。
    drop(stream);
    std::thread::sleep(Duration::from_millis(300));

    for a in hash_addrs {
        face_hash(&host, port, did, rt, a);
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
