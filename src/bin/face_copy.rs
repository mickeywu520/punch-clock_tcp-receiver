//! Standalone SOYAL 8FH face-template probe/copy tool (no Python needed).
//!
//! Build:  cargo build --release --bin face_copy
//! Usage:  face_copy.exe count --host 192.168.1.127 --addr 5
//!
//! Verifies PDF 2.29.15~2.29.18: 0x31 count, 0x33 read, 0x32 delete, 0x34 write.
//! Stop the receiver first: the clock accepts one master TCP session.

use serde::Deserialize;
use serde_json::json;
use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::thread::sleep;
use std::time::{Duration, Instant};

const HEAD_SHORT: u8 = 0x7e;
const HEAD_LARGE: [u8; 4] = [0xff, 0x00, 0x5a, 0xa5];
const FACE_CMD: u8 = 0x8f;
const SUB_COUNT: u8 = 0x31;
const SUB_DELETE: u8 = 0x32;
const SUB_UPLOAD: u8 = 0x33;
const SUB_DOWNLOAD: u8 = 0x34;
const TEMPLATE_SIZE: usize = 784;
const CHUNK: usize = 200;
const GAP: Duration = Duration::from_millis(500);
const ACK: u8 = 0x04;
const DATA: u8 = 0x03;

type Packet = (u8, Vec<u8>);

fn checksum(body: &[u8]) -> (u8, u8) {
    let mut xor = 0xffu8;
    let mut total = 0u32;
    for &b in body {
        xor ^= b;
        total += u32::from(b);
    }
    (xor, ((total + u32::from(xor)) & 0xff) as u8)
}

fn build_short(did: u8, cmd: u8, data: &[u8]) -> Vec<u8> {
    let mut body = vec![did, cmd];
    body.extend_from_slice(data);
    let (xor, sum) = checksum(&body);
    let len = (body.len() + 2) as u8;
    let mut pkt = vec![HEAD_SHORT, len];
    pkt.extend_from_slice(&body);
    pkt.push(xor);
    pkt.push(sum);
    pkt
}

fn build_large(did: u8, cmd: u8, data: &[u8]) -> Vec<u8> {
    let mut body = vec![did, cmd];
    body.extend_from_slice(data);
    let (xor, sum) = checksum(&body);
    let len = (body.len() + 2) as u16;
    let mut pkt = HEAD_LARGE.to_vec();
    pkt.extend_from_slice(&len.to_be_bytes());
    pkt.extend_from_slice(&body);
    pkt.push(xor);
    pkt.push(sum);
    pkt
}

fn try_extract(buf: &mut Vec<u8>) -> Option<Packet> {
    if buf.len() < 5 {
        return None;
    }
    if buf[0] == HEAD_SHORT {
        let total = usize::from(buf[1]) + 2;
        if buf.len() < total {
            return None;
        }
        let raw: Vec<u8> = buf.drain(..total).collect();
        return Some((raw[3], raw[4..total - 2].to_vec()));
    }
    if buf.len() >= 4 && buf[..4] == HEAD_LARGE {
        if buf.len() < 6 {
            return None;
        }
        let len = (u16::from_be_bytes([buf[4], buf[5]]) & 0x0fff) as usize;
        let total = 6 + len;
        if buf.len() < total {
            return None;
        }
        let raw: Vec<u8> = buf.drain(..total).collect();
        return Some((raw[7], raw[8..total - 2].to_vec()));
    }
    buf.remove(0);
    None
}

fn read_packet(stream: &mut TcpStream, timeout: Duration) -> io::Result<Packet> {
    let deadline = Instant::now() + timeout;
    let mut buf = Vec::new();
    loop {
        if let Some(p) = try_extract(&mut buf) {
            return Ok(p);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "packet timeout"));
        }
        let mut chunk = [0u8; 4096];
        match stream.read(&mut chunk) {
            Ok(0) => {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "closed"));
            }
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::TimedOut => {}
            Err(e) => return Err(e),
        }
    }
}

fn request(stream: &mut TcpStream, pkt: &[u8], timeout: Duration) -> io::Result<Packet> {
    stream.write_all(pkt)?;
    read_packet(stream, timeout)
}

fn open(host: &str, port: u16, timeout: Duration) -> io::Result<TcpStream> {
    let mut stream = TcpStream::connect((host, port))?;
    stream.set_read_timeout(Some(Duration::from_millis(500)))?;
    stream.set_write_timeout(Some(timeout))?;
    // 24H warm-up: discard one reply.
    let pkt = build_short(1, 0x24, &[]);
    let _ = request(&mut stream, &pkt, timeout);
    Ok(stream)
}

fn count_packet(addr: u32, sub: u8) -> Vec<u8> {
    let mut data = vec![sub];
    data.extend_from_slice(&addr.to_be_bytes());
    build_large(1, FACE_CMD, &data)
}

fn upload_packet(addr: u32, offset: u16, size: u16) -> Vec<u8> {
    let mut data = vec![SUB_UPLOAD];
    data.extend_from_slice(&addr.to_be_bytes());
    data.extend_from_slice(&offset.to_be_bytes());
    data.extend_from_slice(&size.to_be_bytes());
    build_large(1, FACE_CMD, &data)
}

fn delete_packet(addr: u32) -> Vec<u8> {
    let mut data = vec![SUB_DELETE];
    data.extend_from_slice(&addr.to_be_bytes());
    data.extend_from_slice(&addr.to_be_bytes());
    build_short(1, FACE_CMD, &data)
}

fn download_packet(addr: u32, offset: u16, chunk: &[u8]) -> Vec<u8> {
    let mut data = vec![SUB_DOWNLOAD];
    data.extend_from_slice(&addr.to_be_bytes());
    data.extend_from_slice(&(TEMPLATE_SIZE as u16).to_be_bytes());
    data.extend_from_slice(&offset.to_be_bytes());
    data.extend_from_slice(&(chunk.len() as u16).to_be_bytes());
    data.extend_from_slice(chunk);
    build_large(1, FACE_CMD, &data)
}

fn count_face(stream: &mut TcpStream, addr: u32, sub: u8, timeout: Duration) -> Result<u16, String> {
    let (cmd, data) = request(stream, &count_packet(addr, sub), timeout).map_err(|e| e.to_string())?;
    if cmd != DATA {
        return Err(format!("sub 0x{sub:02X} reply 0x{cmd:02X}"));
    }
    if data.len() < 3 {
        return Err(format!("sub 0x{sub:02X} short reply"));
    }
    let n = data.len();
    Ok(u16::from_be_bytes([data[n - 2], data[n - 1]]))
}

fn try_count(stream: &mut TcpStream, addr: u32, timeout: Duration) -> Option<u16> {
    for sub in [SUB_COUNT, 0x21] {
        match count_face(stream, addr, sub, timeout) {
            Ok(n) => {
                println!("  face count (sub 0x{sub:02X}) = {n}");
                return Some(n);
            }
            Err(e) => println!("  count sub 0x{sub:02X} failed: {e}"),
        }
    }
    None
}

fn read_face(stream: &mut TcpStream, addr: u32, timeout: Duration) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(TEMPLATE_SIZE);
    let mut offset = 0usize;
    while offset < TEMPLATE_SIZE {
        let size = (TEMPLATE_SIZE - offset).min(CHUNK) as u16;
        let (cmd, data) =
            request(stream, &upload_packet(addr, offset as u16, size), timeout).map_err(|e| e.to_string())?;
        if cmd != DATA {
            return Err(format!("0x33 reply 0x{cmd:02X} at offset {offset}"));
        }
        let payload = &data[1..]; // first byte = source id
        if payload.len() < usize::from(size) {
            return Err(format!(
                "0x33 chunk at {offset}: got {}, want {size}",
                payload.len()
            ));
        }
        out.extend_from_slice(&payload[..usize::from(size)]);
        offset += usize::from(size);
        eprintln!("  read {offset}/{TEMPLATE_SIZE}");
        if offset < TEMPLATE_SIZE {
            sleep(GAP);
        }
    }
    Ok(out)
}

/// 0x33 offset 0 讀 200 bytes：有資料就代表該位址有人臉。
/// 這台韌體的 per-address 0x31 會回 NACK，所以探測改用 0x33。
fn probe_face(stream: &mut TcpStream, addr: u32, timeout: Duration) -> bool {
    match request(stream, &upload_packet(addr, 0, CHUNK as u16), timeout) {
        Ok((cmd, data)) => cmd == DATA && data.len() > 1,
        Err(_) => false,
    }
}

fn delete_face(stream: &mut TcpStream, addr: u32, timeout: Duration) -> bool {
    match request(stream, &delete_packet(addr), timeout) {
        Ok((cmd, _)) => {
            eprintln!("  delete face addr={addr}: 0x{cmd:02X}");
            cmd == ACK
        }
        Err(e) => {
            eprintln!("  delete face failed: {e}");
            false
        }
    }
}

fn write_face(stream: &mut TcpStream, addr: u32, blob: &[u8], timeout: Duration) -> Result<(), String> {
    write_face_gap(stream, addr, blob, timeout, GAP)
}

fn write_face_gap(
    stream: &mut TcpStream,
    addr: u32,
    blob: &[u8],
    timeout: Duration,
    gap: Duration,
) -> Result<(), String> {
    if blob.len() != TEMPLATE_SIZE {
        return Err(format!(
            "template must be {TEMPLATE_SIZE} bytes, got {}",
            blob.len()
        ));
    }
    delete_face(stream, addr, timeout);
    sleep(gap);
    let mut offset = 0usize;
    while offset < TEMPLATE_SIZE {
        let chunk = &blob[offset..(offset + CHUNK).min(TEMPLATE_SIZE)];
        // 最後一段實測常超過 5 秒才回 ACK，單獨給比較長的等待。
        let chunk_timeout = if offset + chunk.len() >= TEMPLATE_SIZE {
            Duration::from_secs(10)
        } else {
            timeout
        };
        let (cmd, _) =
            request(stream, &download_packet(addr, offset as u16, chunk), chunk_timeout).map_err(|e| e.to_string())?;
        if cmd != ACK {
            return Err(format!("0x34 reply 0x{cmd:02X} at offset {offset}"));
        }
        offset += chunk.len();
        eprintln!("  write {offset}/{TEMPLATE_SIZE}");
        if offset < TEMPLATE_SIZE {
            sleep(gap);
        }
    }
    Ok(())
}

struct UserRec {
    addr: u32,
    uid_hex: String,
    name: String,
}

#[derive(Deserialize)]
struct ImportPerson {
    addr: u32,
    card_uid: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    face_b64: Option<String>,
}

/// 雲端 `/roster` 的 JSON（`{version, people:[...]}`，沒有 addr）。
#[derive(Deserialize)]
struct RosterFile {
    #[serde(default)]
    people: Vec<RosterPersonIn>,
}

#[derive(Deserialize)]
struct RosterPersonIn {
    card_uid: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    face_b64: Option<String>,
    #[serde(default)]
    deleted: bool,
}

fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut buf = 0u32;
    let mut bits = 0u32;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b'\n' | b'\r' | b' ' | b'\t' => continue,
            _ => return Err(format!("bad base64 char: {}", c as char)),
        };
        buf = (buf << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Ok(out)
}

fn parse_card_uid(s: &str) -> Result<[u8; 8], String> {
    let s = s.trim();
    if let Some((site, card)) = s.split_once(':') {
        let site: u32 = site.parse().map_err(|_| format!("bad site: {site}"))?;
        let card: u32 = card.parse().map_err(|_| format!("bad card: {card}"))?;
        let mut uid = [0u8; 8];
        uid[4..6].copy_from_slice(&(site as u16).to_be_bytes());
        uid[6..8].copy_from_slice(&(card as u16).to_be_bytes());
        return Ok(uid);
    }
    let hex = s.replace([' ', '-'], "");
    if hex.len() != 16 {
        return Err(format!("card_uid must be 16 hex chars, got {s:?}"));
    }
    let mut uid = [0u8; 8];
    for i in 0..8 {
        uid[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)
            .map_err(|_| format!("bad hex in {s:?}"))?;
    }
    Ok(uid)
}

fn build_user_record(addr: u16, uid: &[u8; 8]) -> Vec<u8> {
    let mut rec = Vec::with_capacity(26);
    rec.extend_from_slice(&addr.to_be_bytes());
    rec.extend_from_slice(uid);
    rec.extend_from_slice(&[0, 0, 0, 0]); // PIN
    rec.push(0x58); // card mode (bit3/4 = skip biometric)
    rec.push(0x00); // zone
    rec.push(0xFF); // group1
    rec.push(0xFF); // group2
    rec.extend_from_slice(&[0x4F, 0x0C, 0x1F]); // 2079-12-31
    rec.push(0x00); // level
    rec.push(0x00); // option
    rec.extend_from_slice(&[0, 0, 0]); // reserved
    rec
}

fn write_alias(stream: &mut TcpStream, addr: u16, name: &str, timeout: Duration) -> Result<(), String> {
    let (bytes, _, _) = encoding_rs::BIG5.encode(name);
    let mut padded = [0u8; 16];
    let n = bytes.len().min(16);
    padded[..n].copy_from_slice(&bytes[..n]);
    let mut data = vec![0, (addr >> 8) as u8, addr as u8, 1];
    data.extend_from_slice(&padded);
    let (cmd, _) = request(stream, &build_short(1, 0x2e, &data), timeout)
        .map_err(|e| e.to_string())?;
    if cmd != ACK {
        return Err(format!("2EH reply 0x{cmd:02X}"));
    }
    Ok(())
}

fn is_empty_record(rec: &[u8]) -> bool {
    if rec.len() >= 8 && rec[4..8].iter().all(|&b| b == 0xff) {
        return true;
    }
    rec.iter().all(|&b| b == 0xff)
}

fn decode_name(rec: &[u8]) -> String {
    let end = rec.iter().position(|&b| b == 0).unwrap_or(rec.len());
    let (cow, _, _) = encoding_rs::BIG5.decode(&rec[..end]);
    cow.trim().to_string()
}

fn read_alias(stream: &mut TcpStream, addr: u32, timeout: Duration) -> String {
    let a = addr as u16;
    let data = [0, (a >> 8) as u8, a as u8, 1];
    let pkt = build_short(1, 0x2e, &data);
    match request(stream, &pkt, timeout) {
        // 實機 2EH 回覆不含 Source ID，每筆固定 16 bytes。
        Ok((DATA, body)) if body.len() >= 16 => decode_name(&body[..16]),
        _ => String::new(),
    }
}

fn read_user_records(
    stream: &mut TcpStream,
    from: u32,
    to: u32,
    timeout: Duration,
) -> Vec<UserRec> {
    let mut out = Vec::new();
    let mut addr = from;
    while addr <= to {
        let nums = (to - addr + 1).min(10) as u8;
        let a = addr as u16;
        let data = [(a >> 8) as u8, a as u8, nums];
        let pkt = build_short(1, 0x87, &data);
        let (cmd, body) = match request(stream, &pkt, timeout) {
            Ok(v) => v,
            Err(_) => break,
        };
        if cmd == 0x05 {
            break;
        }
        if cmd != DATA || body.len() <= 1 {
            addr += 1;
            continue;
        }
        let payload = &body[1..];
        let full = payload.len() / 24;
        if full == 0 {
            addr += 1;
            continue;
        }
        for i in 0..full {
            let rec = &payload[i * 24..(i + 1) * 24];
            let a = addr + i as u32;
            if a > to {
                break;
            }
            if !is_empty_record(rec) {
                let uid_hex = rec[..8]
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect::<String>();
                out.push(UserRec {
                    addr: a,
                    uid_hex,
                    name: String::new(),
                });
            }
        }
        addr += full as u32;
    }
    out
}

fn parse_addr(s: &str) -> Result<u32, String> {
    let v = if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16)
    } else {
        s.parse::<u32>()
    };
    match v {
        Ok(a) if a >= 1 => Ok(a),
        _ => Err(format!("bad address: {s} (need 1..4294967295)")),
    }
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn need(args: &[String], name: &str) -> Result<String, String> {
    arg(args, name).ok_or_else(|| format!("missing {name}"))
}

fn selftest() -> Result<(), String> {
    let want = hex("ff 00 5a a5 00 0d 01 8f 33 00 00 03 78 00 00 00 c8 f1 f7");
    let got = upload_packet(0x378, 0, 200);
    if got != want {
        return Err(format!("0x33 mismatch: {}", hex_str(&got)));
    }
    let got = download_packet(0x378, 0, &[0u8; 200]);
    let prefix = "ff 00 5a a5 00 d7 01 8f 34 00 00 03 78 03 10 00 00 00 c8 00 00";
    if got[..21] != hex(prefix) || got.len() != 6 + 0xd7 {
        return Err(format!("0x34 mismatch: {}", hex_str(&got[..21])));
    }
    if count_packet(1, SUB_COUNT)[6..count_packet(1, SUB_COUNT).len() - 2]
        != hex("01 8f 31 00 00 00 01")
    {
        return Err("0x31 mismatch".to_string());
    }
    if delete_packet(1000)[2..delete_packet(1000).len() - 2]
        != hex("01 8f 32 00 00 03 e8 00 00 03 e8")
    {
        return Err("0x32 mismatch".to_string());
    }
    // base64 RFC 4648 vectors
    if b64(b"") != "" || b64(b"M") != "TQ==" || b64(b"Ma") != "TWE=" || b64(b"Man") != "TWFu" {
        return Err("base64 selftest failed".to_string());
    }
    if b64_decode("TWFu").map_err(|e| e.to_string())? != b"Man"
        || b64_decode("TQ==").map_err(|e| e.to_string())? != b"M"
    {
        return Err("base64 decode selftest failed".to_string());
    }
    if parse_card_uid("000000006D70BC35")? != [0, 0, 0, 0, 0x6D, 0x70, 0xBC, 0x35] {
        return Err("card uid selftest failed".to_string());
    }
    println!("selftest OK");
    Ok(())
}

fn hex(s: &str) -> Vec<u8> {
    s.split_whitespace()
        .map(|b| u8::from_str_radix(b, 16).expect("hex"))
        .collect()
}

fn hex_str(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ")
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn run(args: &[String]) -> Result<i32, String> {
    let cmd = args.first().map(String::as_str).unwrap_or("");
    let port = arg(args, "--port")
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(1621);
    let timeout = Duration::from_secs(5);
    match cmd {
        "selftest" => {
            selftest()?;
            Ok(0)
        }
        "count" => {
            let host = need(args, "--host")?;
            let addr = parse_addr(&need(args, "--addr")?)?;
            let mut s = open(&host, port, timeout).map_err(|e| e.to_string())?;
            Ok(if try_count(&mut s, addr, timeout).is_some() {
                0
            } else {
                1
            })
        }
        "import" => {
            if !args.iter().any(|a| a == "--yes") {
                return Err("refusing to write without --yes".to_string());
            }
            let host = need(args, "--host")?;
            let inp = need(args, "--in")?;
            let text = fs::read_to_string(&inp).map_err(|e| e.to_string())?;
            let people: Vec<ImportPerson> =
                serde_json::from_str(&text).map_err(|e| format!("bad json: {e}"))?;
            let mut s = open(&host, port, timeout).map_err(|e| e.to_string())?;
            let total = people.len();
            let mut ok = 0u32;
            let mut fail = 0u32;
            for (i, p) in people.iter().enumerate() {
                eprintln!("[{}/{}] addr={} card={}", i + 1, total, p.addr, p.card_uid);
                let res = (|| -> Result<(), String> {
                    let uid = parse_card_uid(&p.card_uid)?;
                    let addr16 =
                        u16::try_from(p.addr).map_err(|_| "addr > 65535".to_string())?;
                    let mut data = vec![1u8];
                    data.extend_from_slice(&build_user_record(addr16, &uid));
                    let (cmd, _) = request(&mut s, &build_short(1, 0x84, &data), timeout)
                        .map_err(|e| e.to_string())?;
                    if cmd != ACK {
                        return Err(format!("84H reply 0x{cmd:02X}"));
                    }
                    if let Some(name) = p.name.as_deref().map(str::trim).filter(|n| !n.is_empty())
                    {
                        write_alias(&mut s, addr16, name, timeout)?;
                    }
                    if let Some(b64s) = &p.face_b64 {
                        let blob = b64_decode(b64s)?;
                        if !blob.is_empty() {
                            write_face(&mut s, p.addr, &blob, timeout)?;
                        }
                    }
                    Ok(())
                })();
                match res {
                    Ok(()) => {
                        ok += 1;
                        eprintln!("  ok");
                    }
                    Err(e) => {
                        fail += 1;
                        eprintln!("  FAILED: {e}");
                    }
                }
            }
            println!("imported {ok} people, {fail} failed");
            Ok(if fail == 0 { 0 } else { 1 })
        }
        "import-faces" => {
            let yes = args.iter().any(|a| a == "--yes");
            let host = need(args, "--host")?;
            let inp = need(args, "--in")?;
            let text = fs::read_to_string(&inp).map_err(|e| e.to_string())?;
            // 吃兩種格式：雲端 /roster（{version, people:[…]}）或裸陣列。
            let people: Vec<RosterPersonIn> = match serde_json::from_str::<Vec<RosterPersonIn>>(&text)
            {
                Ok(v) => v,
                Err(_) => serde_json::from_str::<RosterFile>(&text)
                    .map_err(|e| format!("bad json: {e}"))?
                    .people,
            };
            let with_face: Vec<&RosterPersonIn> = people
                .iter()
                .filter(|p| {
                    !p.deleted
                        && p.face_b64
                            .as_deref()
                            .map(|s| !s.trim().is_empty())
                            .unwrap_or(false)
                })
                .collect();
            println!("json 內 {} 人，其中 {} 人有臉", people.len(), with_face.len());
            if with_face.is_empty() {
                println!("沒有可匯入的人臉");
                return Ok(0);
            }
            let mut s = open(&host, port, timeout).map_err(|e| e.to_string())?;
            let users = read_user_records(&mut s, 1, 2048, timeout);
            drop(s); // 87H 大量讀取後重新連線，人臉指令才不會被卡鐘吃掉
            let gap_ms = arg(args, "--gap-ms")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(500)
                .max(100);
            let gap = Duration::from_millis(gap_ms);
            let mut addr_by_uid: std::collections::HashMap<String, u32> =
                std::collections::HashMap::new();
            for u in &users {
                addr_by_uid.insert(u.uid_hex.to_uppercase(), u.addr);
            }
            println!("卡鐘上讀到 {} 人（已重新連線，gap={gap_ms}ms）", users.len());
            let mut ok = 0u32;
            let mut fail = 0u32;
            for p in with_face {
                let uid = p.card_uid.trim().to_uppercase();
                let name = p.name.as_deref().unwrap_or("");
                let Some(&addr) = addr_by_uid.get(&uid) else {
                    println!("略過 {uid} {name}：卡鐘上沒有這個卡號");
                    fail += 1;
                    continue;
                };
                if !yes {
                    println!("[DRY-RUN] 會寫入 addr={addr} {uid} {name}");
                    continue;
                }
                let blob = match p.face_b64.as_deref().map(b64_decode).transpose() {
                    Ok(Some(b)) if b.len() == TEMPLATE_SIZE => b,
                    Ok(Some(b)) => {
                        println!("addr={addr} {uid}: 人臉長度 {} != 784，略過", b.len());
                        fail += 1;
                        continue;
                    }
                    Ok(None) => continue,
                    Err(e) => {
                        println!("addr={addr} {uid}: base64 解碼失敗 {e}");
                        fail += 1;
                        continue;
                    }
                };
                let mut written = false;
                let mut last_err = String::new();
                for attempt in 1..=2u32 {
                    let mut fs = match open(&host, port, timeout) {
                        Ok(v) => v,
                        Err(e) => {
                            last_err = e.to_string();
                            sleep(Duration::from_millis(1000));
                            continue;
                        }
                    };
                    sleep(Duration::from_millis(500));
                    print!("addr={addr} {uid} {name} [try {attempt}]: ");
                    io::stdout().flush().ok();
                    match write_face_gap(&mut fs, addr, &blob, timeout, gap) {
                        Ok(()) => {
                            println!("OK");
                            written = true;
                            break;
                        }
                        Err(e) => {
                            println!("FAILED: {e}");
                            last_err = e;
                        }
                    }
                    drop(fs);
                    sleep(Duration::from_millis(1000));
                }
                if written {
                    ok += 1;
                } else {
                    println!("  → {uid} 放棄：{last_err}");
                    fail += 1;
                }
            }
            if !yes {
                println!("[DRY-RUN] 未寫入；確認後加 --yes");
                return Ok(0);
            }
            println!("人臉匯入完成：成功 {ok}、失敗 {fail}");
            Ok(if fail == 0 { 0 } else { 1 })
        }
        "export" => {
            let host = need(args, "--host")?;
            let from = arg(args, "--from")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(1);
            let to = arg(args, "--to")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(2048);
            if to < from || to - from > 4096 {
                return Err("bad export range".to_string());
            }
            let out = arg(args, "--out").unwrap_or_else(|| "people.json".to_string());
            let skip_face = args.iter().any(|a| a == "--no-face");
            let mut s = open(&host, port, timeout).map_err(|e| e.to_string())?;
            let mut users = read_user_records(&mut s, from, to, timeout);
            let total = users.len();
            eprintln!("users: {total}");
            let mut items = Vec::new();
            for (i, u) in users.iter_mut().enumerate() {
                u.name = read_alias(&mut s, u.addr, timeout);
                let face = if skip_face {
                    None
                } else {
                    read_face(&mut s, u.addr, timeout).ok()
                };
                eprintln!(
                    "[{}/{}] addr={} card={} name={} face={}",
                    i + 1,
                    total,
                    u.addr,
                    u.uid_hex,
                    u.name,
                    face.is_some()
                );
                items.push(json!({
                    "addr": u.addr,
                    "card_uid": u.uid_hex,
                    "name": u.name,
                    "face_size": face.as_ref().map(|b| b.len()).unwrap_or(0),
                    "face_b64": face.as_ref().map(|b| b64(b)),
                }));
            }
            let text = serde_json::to_string_pretty(&items).map_err(|e| e.to_string())?;
            fs::write(&out, text).map_err(|e| e.to_string())?;
            eprintln!("exported {} people -> {out}", items.len());
            Ok(0)
        }
        "info" => {
            let host = need(args, "--host")?;
            let mut stream =
                TcpStream::connect((host.as_str(), port)).map_err(|e| e.to_string())?;
            stream.set_read_timeout(Some(Duration::from_secs(3))).ok();
            let pkt = build_short(1, 0x24, &[]);
            stream.write_all(&pkt).map_err(|e| e.to_string())?;
            let (cmd, data) = read_packet(&mut stream, timeout).map_err(|e| e.to_string())?;
            if cmd != DATA {
                return Err(format!("0x24 reply 0x{cmd:02X}"));
            }
            if data.len() < 13 {
                println!("raw={}", hex_str(&data));
                return Ok(0);
            }
            let (sec, min, hour) = (data[1], data[2], data[3]);
            let (day, month, year) = (data[5], data[6], data[7]);
            let fw = data[8];
            let ctype = data[12];
            let name = match ctype {
                0xC0 => "AR881E",
                0xC1 => "AR725Ev2",
                0xC2 => "AR829Ev5",
                0xC3 => "AR821EFv5",
                0xC4 => "AR727Ev5",
                0xC5 => "AR721Ev2",
                _ => "unknown",
            };
            println!("controller_type=0x{ctype:02X} ({name})");
            println!("firmware=0x{fw:02X}");
            println!("rtc=20{year:02}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02}");
            Ok(0)
        }
        "scan" => {
            let host = need(args, "--host")?;
            let from = arg(args, "--from")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(1);
            let to = arg(args, "--to")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(20);
            if to < from || to - from > 4096 {
                return Err("bad scan range".to_string());
            }
            let mut s = open(&host, port, timeout).map_err(|e| e.to_string())?;
            let mut found = 0u32;
            for addr in from..=to {
                if probe_face(&mut s, addr, Duration::from_secs(1)) {
                    println!("addr {addr}: face");
                    found += 1;
                }
                sleep(Duration::from_millis(20));
            }
            println!("found {found} address(es) with face in {from}..={to}");
            Ok(0)
        }
        "diag" => {
            let host = need(args, "--host")?;
            let from = arg(args, "--from")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(1);
            let to = arg(args, "--to")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(27);
            if to < from || to - from > 4096 {
                return Err("bad diag range".to_string());
            }
            let out = arg(args, "--out").unwrap_or_else(|| "face_diag.txt".to_string());
            let gap_ms = arg(args, "--gap-ms")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(100);
            let mut lines: Vec<String> = Vec::new();
            macro_rules! emit {
                ($($t:tt)*) => {{
                    let s = format!($($t)*);
                    println!("{s}");
                    lines.push(s);
                }};
            }
            // 只讀 offset 0（200 bytes）判斷該位址有沒有臉，並量測回應時間。
            let probe = |s: &mut TcpStream, addr: u32| -> (String, u128) {
                let t = Instant::now();
                let res = match request(
                    s,
                    &upload_packet(addr, 0, CHUNK as u16),
                    Duration::from_secs(3),
                ) {
                    Ok((DATA, data)) => format!("DATA {}B", data.len().saturating_sub(1)),
                    Ok((cmd, _)) => format!("echo 0x{cmd:02X}"),
                    Err(e) => format!("ERROR {e}"),
                };
                (res, t.elapsed().as_millis())
            };

            emit!(
                "# face diag {}",
                chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
            );
            emit!("# host={host}:{port} range={from}..={to} gap={gap_ms}ms");
            let mut with_face: Vec<u32> = Vec::new();
            let mut no_face: Vec<u32> = Vec::new();

            emit!("== pass 1: 同一條連線逐位址探測 (0x33 offset=0) ==");
            {
                let mut s = open(&host, port, timeout).map_err(|e| e.to_string())?;
                for addr in from..=to {
                    let (res, ms) = probe(&mut s, addr);
                    if res.starts_with("DATA") {
                        with_face.push(addr);
                    } else {
                        no_face.push(addr);
                    }
                    emit!("addr {addr}: {res} ms={ms}");
                    sleep(Duration::from_millis(gap_ms));
                }
            }
            emit!(
                "pass 1 summary: 有臉 {} 個, 無回應/無臉 {} 個",
                with_face.len(),
                no_face.len()
            );
            emit!("  with face: {with_face:?}");
            emit!("  no face  : {no_face:?}");

            emit!("== pass 2: 每個位址開新連線重測（驗證 session 假設）==");
            let samples: Vec<u32> = with_face
                .iter()
                .take(3)
                .chain(no_face.iter().take(3))
                .copied()
                .collect();
            if samples.is_empty() {
                emit!("  (沒有樣本)");
            }
            for addr in samples {
                let mut s = open(&host, port, timeout).map_err(|e| e.to_string())?;
                let (res, ms) = probe(&mut s, addr);
                emit!("addr {addr}: {res} ms={ms} (new conn)");
                drop(s);
                sleep(Duration::from_millis(300));
            }

            emit!("== pass 3: 完整讀取第一筆有臉的位址（784 bytes）==");
            if let Some(&addr) = with_face.first() {
                let mut s = open(&host, port, timeout).map_err(|e| e.to_string())?;
                match read_face(&mut s, addr, timeout) {
                    Ok(b) => emit!("addr {addr}: 完整讀取成功 {} bytes", b.len()),
                    Err(e) => emit!("addr {addr}: 完整讀取失敗 {e}"),
                }
            } else {
                emit!("pass 1 沒找到有臉的位址，略過");
            }

            let mut text = String::from("\u{FEFF}");
            for l in &lines {
                text.push_str(l);
                text.push_str("\r\n");
            }
            fs::write(&out, text).map_err(|e| e.to_string())?;
            println!("report saved -> {out}");
            Ok(0)
        }
        "dump" => {
            let host = need(args, "--host")?;
            let from = arg(args, "--from")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(1);
            let to = arg(args, "--to")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(10);
            if to < from || to - from > 4096 {
                return Err("bad dump range".to_string());
            }
            let out_dir = arg(args, "--out-dir");
            let want_b64 = args.iter().any(|a| a == "--b64");
            let want_json = args.iter().any(|a| a == "--json")
                || (out_dir.is_none() && !want_b64);
            if let Some(dir) = &out_dir {
                fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            let mut s = open(&host, port, timeout).map_err(|e| e.to_string())?;
            let mut entries: Vec<(u32, Vec<u8>)> = Vec::new();
            for addr in from..=to {
                eprintln!("addr {addr}");
                match read_face(&mut s, addr, timeout) {
                    Ok(blob) => {
                        if let Some(dir) = &out_dir {
                            let path = format!("{dir}/face_{addr}.bin");
                            fs::write(&path, &blob).map_err(|e| e.to_string())?;
                            println!("addr {addr}: saved {} bytes -> {path}", blob.len());
                        }
                        entries.push((addr, blob));
                    }
                    Err(_) => { /* no face at this address */ }
                }
            }
            if want_json {
                let items: Vec<String> = entries
                    .iter()
                    .map(|(addr, blob)| {
                        format!(
                            "{{\"addr\":{addr},\"face_size\":{},\"face_b64\":\"{}\"}}",
                            blob.len(),
                            b64(blob)
                        )
                    })
                    .collect();
                println!("[{}]", items.join(","));
            } else if want_b64 {
                for (addr, blob) in &entries {
                    println!("addr={addr} face_b64={}", b64(blob));
                }
            }
            eprintln!("dumped {} face(s) from {from}..={to}", entries.len());
            Ok(0)
        }
        "read" => {
            let host = need(args, "--host")?;
            let addr = parse_addr(&need(args, "--addr")?)?;
            let out = arg(args, "--out");
            let want_b64 = args.iter().any(|a| a == "--b64") || out.is_none();
            let want_json = args.iter().any(|a| a == "--json");
            let mut s = open(&host, port, timeout).map_err(|e| e.to_string())?;
            let blob = match read_face(&mut s, addr, timeout) {
                Ok(b) => b,
                Err(e) => {
                    println!("no face at addr {addr}, or 8FH read failed: {e}");
                    return Ok(1);
                }
            };
            if let Some(path) = &out {
                fs::write(path, &blob).map_err(|e| e.to_string())?;
                println!("saved {} bytes -> {path}", blob.len());
            }
            if want_json {
                println!(
                    "{{\"addr\":{addr},\"face_size\":{},\"face_b64\":\"{}\"}}",
                    blob.len(),
                    b64(&blob)
                );
            } else if want_b64 {
                println!("face_b64={}", b64(&blob));
            }
            Ok(0)
        }
        "write" => {
            if !args.iter().any(|a| a == "--yes") {
                return Err("refusing to write without --yes".to_string());
            }
            let host = need(args, "--host")?;
            let addr = parse_addr(&need(args, "--addr")?)?;
            let inp = need(args, "--in")?;
            let blob = fs::read(&inp).map_err(|e| e.to_string())?;
            let mut s = open(&host, port, timeout).map_err(|e| e.to_string())?;
            write_face(&mut s, addr, &blob, timeout)?;
            let back = read_face(&mut s, addr, timeout)?;
            println!("read-back match: {}", back == blob);
            Ok(if back == blob { 0 } else { 1 })
        }
        "roundtrip" => {
            if !args.iter().any(|a| a == "--yes") {
                return Err("refusing to write without --yes".to_string());
            }
            let src_host = need(args, "--src-host")?;
            let src_addr = parse_addr(&need(args, "--src-addr")?)?;
            let dst_host = need(args, "--dst-host")?;
            let dst_addr = parse_addr(&need(args, "--dst-addr")?)?;
            let src_port = arg(args, "--src-port")
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(port);
            let dst_port = arg(args, "--dst-port")
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(port);
            let blob = {
                let mut s = open(&src_host, src_port, timeout).map_err(|e| e.to_string())?;
                match read_face(&mut s, src_addr, timeout) {
                    Ok(b) => b,
                    Err(e) => {
                        println!("no face on source addr {src_addr}: {e}");
                        return Ok(1);
                    }
                }
            };
            println!("source template: {} bytes", blob.len());
            let back = {
                let mut s = open(&dst_host, dst_port, timeout).map_err(|e| e.to_string())?;
                write_face(&mut s, dst_addr, &blob, timeout)?;
                read_face(&mut s, dst_addr, timeout)?
            };
            println!("read-back match: {}", back == blob);
            println!("next: test face recognition on the destination clock");
            Ok(if back == blob { 0 } else { 1 })
        }
        _ => Err(format!(
            "usage: face_copy <count|read|write|roundtrip|selftest> ...\n\
             count     --host H --addr A\n\
             info      --host H\n\
             scan      --host H [--from 1] [--to 20]\n\
             diag      --host H [--from 1] [--to 27] [--gap-ms 100] [--out face_diag.txt]\n\
             export    --host H [--from 1] [--to 2048] [--out people.json] [--no-face]\n\
             import    --host H --in people.json --yes\n\
             import-faces --host H --in people.json [--yes]\n\
             dump      --host H [--from 1] [--to 10] [--out-dir DIR] [--json|--b64]\n\
             read      --host H --addr A [--out FILE] [--b64] [--json]\n\
             write     --host H --addr A --in FILE --yes\n\
             roundtrip --src-host H --src-addr A --dst-host H --dst-addr A [--src-port P] [--dst-port P] --yes"
        )),
    }
}

fn main() {
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::Console::SetConsoleOutputCP(65001);
    }
    let args: Vec<String> = env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
    }
}
