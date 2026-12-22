//! Cloud roster sync: read the local clock, upload to the cloud service,
//! download the authoritative roster and apply it back.

use crate::config::CloudConfig;
use crate::punch_writer::{self, AccessMode, PersonEntry};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct SnapshotUser {
    pub addr: u16,
    pub uid_hex: String,
    pub name: Option<String>,
    pub face: Option<Vec<u8>>,
    pub face_sha256: Option<String>,
    /// true＝上傳時一併清除雲端人臉（新增同卡號強制覆蓋用）。
    pub clear_face: bool,
}

#[derive(Serialize)]
struct UploadPerson {
    card_uid: String,
    name: String,
    face_b64: Option<String>,
    source: String,
    /// true＝清掉雲端既有的人臉（新增同卡號覆蓋；一般上傳固定 false）。
    clear_face: bool,
}

#[derive(Serialize)]
struct UploadBody {
    /// true＝以卡鐘為準，覆蓋雲端既有姓名／人臉。sync 與定時上傳固定 false。
    force: bool,
    classroom: String,
    people: Vec<UploadPerson>,
}

#[derive(Debug, Deserialize)]
pub struct UploadResult {
    pub card_uid: String,
    pub status: String,
    pub face_sha256: Option<String>,
}

#[derive(Deserialize)]
struct UploadResponse {
    results: Vec<UploadResult>,
}

#[derive(Debug, Deserialize)]
pub struct RosterPerson {
    pub card_uid: String,
    pub name: String,
    pub face_b64: Option<String>,
    pub face_sha256: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RosterResponse {
    pub version: i64,
    pub people: Vec<RosterPerson>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct SyncState {
    #[serde(default)]
    pub people: HashMap<String, String>,
}

impl SyncState {
    fn path() -> PathBuf {
        PathBuf::from("sync_state.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(Self::path(), text).map_err(|e| e.to_string())
    }
}

/// 本機人臉快取：uid → 卡鐘上是否有人臉，由「重新整理清單」與讀臉結果更新。
/// 沒記錄的 uid 視為未知（仍會探測）；只有明確讀到 0x05 才記 false。
#[derive(Default, Serialize, Deserialize)]
pub struct FaceIndex {
    #[serde(default)]
    pub people: HashMap<String, bool>,
}

impl FaceIndex {
    fn path() -> PathBuf {
        PathBuf::from("face_index.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(Self::path(), text).map_err(|e| e.to_string())
    }
}

/// 把已知的 (uid, 是否有人臉) 併入 `face_index.json`。
pub fn update_face_index(entries: impl IntoIterator<Item = (String, bool)>) {
    let mut idx = FaceIndex::load();
    for (uid, has) in entries {
        idx.people.insert(uid, has);
    }
    if let Err(e) = idx.save() {
        punch_writer::diag(&format!("face_index save failed: {e}"));
    }
}

#[derive(Default)]
pub struct ApplySummary {
    pub added: usize,
    pub name_updates: usize,
    pub face_updates: usize,
    /// 逐筆失敗明細（位址／卡號／姓名／原因），供 UI 寫入紀錄顯示。
    pub failures: Vec<String>,
}

fn endpoint(cfg: &CloudConfig, suffix: &str) -> Result<String, String> {
    let base = cfg
        .endpoint_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "未設定卡鐘服務 URL".to_string())?;
    Ok(format!("{}{}", base.trim_end_matches('/'), suffix))
}

fn api_key(cfg: &CloudConfig) -> Result<&str, String> {
    cfg.api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "未設定卡鐘服務 API Key".to_string())
}

fn client(cfg: &CloudConfig) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(cfg.timeout_secs.max(5)))
        .build()
        .map_err(|e| e.to_string())
}

/// 人臉寫入常見「最後一段逾時」；重開連線整筆重做一次（實測第二次常成功）。
async fn write_face_with_retry(ip: &str, port: u16, addr: u16, blob: &[u8]) -> Result<(), String> {
    match punch_writer::write_face(ip, port, 1, addr, blob).await {
        Ok(()) => Ok(()),
        Err(first) => {
            punch_writer::diag(&format!(
                "face retry addr={addr} after failure: {first}"
            ));
            tokio::time::sleep(Duration::from_secs(1)).await;
            punch_writer::write_face(ip, port, 1, addr, blob)
                .await
                .map_err(|e| format!("{e}（首次：{first}）"))
        }
    }
}

/// 讀取卡鐘全部人員（87H + 2EH）與人臉（8FH 0x33）。
/// 雲端名冊索引：card_uid → 雲端是否已有人臉。
fn cloud_face_index(roster: &RosterResponse) -> HashMap<String, bool> {
    roster
        .people
        .iter()
        .map(|p| (p.card_uid.clone(), p.face_sha256.is_some()))
        .collect()
}

/// 只讀需要的人臉：雲端沒有這個人（要建檔）、或雲端已有臉（要比對是否一致）。
/// 雲端有人但沒臉 → 不讀，避免每次同步都逐人探測（人臉以雲端為準）。
fn need_face(cloud_faces: Option<&HashMap<String, bool>>, uid: &str) -> bool {
    cloud_faces.map_or(true, |m| m.get(uid).copied().unwrap_or(true))
}

/// 雲端需要這人的臉，且本機快取沒有明確記成「沒臉」才讀。
fn need_face_read(
    cloud_faces: Option<&HashMap<String, bool>>,
    cache: &HashMap<String, bool>,
    uid: &str,
) -> bool {
    need_face(cloud_faces, uid) && cache.get(uid).copied().unwrap_or(true)
}

pub async fn snapshot(
    ip: &str,
    port: u16,
    cloud_faces: Option<&HashMap<String, bool>>,
) -> Result<Vec<SnapshotUser>, String> {
    // 12H/15H 回報目前已註冊人數：讀滿即停，位址空間可覆蓋到 16383。
    // 讀不到人數（舊韌體）時退回原本的 2048 上限。
    let want = punch_writer::available_users(ip, port, 1).await.ok();
    let end = if want.is_some() { 0x3FFF } else { 0x800 };
    let mut users =
        punch_writer::read_users(ip, port, 1, 1, end, want.map(|n| n as usize)).await?;
    if users.is_empty() {
        // 87H 第一包被 NACK 時 read_users 會回空清單（卡鐘忙線），重試一次，
        // 避免把「卡鐘忙」誤判成「卡鐘沒人」而整批重加。
        tokio::time::sleep(Duration::from_secs(1)).await;
        users = punch_writer::read_users(ip, port, 1, 1, end, want.map(|n| n as usize)).await?;
        punch_writer::diag(&format!(
            "snapshot retry after empty: users={}",
            users.len()
        ));
    }
    punch_writer::diag(&format!("snapshot start ip={ip}:{port} users={}", users.len()));
    let mut face_index = FaceIndex::load();
    let face_addrs: Vec<u16> = users
        .iter()
        .filter(|u| need_face_read(cloud_faces, &face_index.people, &u.uid_hex))
        .map(|u| u.addr)
        .collect();
    let face_total = face_addrs.len();
    punch_writer::diag(&format!(
        "snapshot face read: users={} read={} (cache skip={})",
        users.len(),
        face_total,
        users.len().saturating_sub(face_total)
    ));
    let uid_by_addr: HashMap<u16, String> = users
        .iter()
        .map(|u| (u.addr, u.uid_hex.clone()))
        .collect();
    let mut faces: HashMap<u16, Vec<u8>> = HashMap::new();
    let mut face_errs: HashMap<u16, String> = HashMap::new();
    if face_total > 0 {
        // 先讀人員已關掉連線；整批共用一條暖機連線，避免逐人重連被卡鐘交錯拒絕。
        crate::progress::set(format!("讀取人臉 0/{face_total}"));
        for (addr, res) in punch_writer::read_faces(ip, port, 1, &face_addrs).await? {
            match res {
                Ok(f) => {
                    faces.insert(addr, f);
                    if let Some(uid) = uid_by_addr.get(&addr) {
                        face_index.people.insert(uid.clone(), true);
                    }
                }
                Err(e) => {
                    if e.contains("回覆 0x05") {
                        if let Some(uid) = uid_by_addr.get(&addr) {
                            face_index.people.insert(uid.clone(), false);
                        }
                    }
                    face_errs.insert(addr, e);
                }
            }
        }
    }
    if let Err(e) = face_index.save() {
        punch_writer::diag(&format!("face_index save failed: {e}"));
    }
    let mut out = Vec::with_capacity(users.len());
    for u in users {
        let face = faces.remove(&u.addr);
        if let Some(e) = face_errs.get(&u.addr) {
            punch_writer::diag(&format!(
                "snapshot {} addr={} face unavailable: {e}",
                u.uid_hex, u.addr
            ));
        }
        let face_sha256 = face
            .as_ref()
            .map(|b| format!("{:x}", Sha256::digest(b)));
        out.push(SnapshotUser {
            addr: u.addr,
            uid_hex: u.uid_hex,
            name: u.name,
            face,
            face_sha256,
            clear_face: false,
        });
    }
    Ok(out)
}

pub async fn upload(
    cfg: &CloudConfig,
    classroom: &str,
    users: &[SnapshotUser],
) -> Result<Vec<UploadResult>, String> {
    let url = endpoint(cfg, &format!("/api/v1/agents/{}/people/batch", cfg.agent_id))?;
    let key = api_key(cfg)?;
    let people = users
        .iter()
        .map(|u| UploadPerson {
            card_uid: u.uid_hex.clone(),
            name: u.name.clone().unwrap_or_default(),
            face_b64: u.face.as_ref().map(|b| STANDARD.encode(b)),
            source: "clock".to_string(),
            clear_face: u.clear_face,
        })
        .collect();
    let body = UploadBody {
        force: true,
        classroom: classroom.to_string(),
        people,
    };
    let resp = client(cfg)?
        .post(&url)
        .header("X-Api-Key", key)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("上傳失敗：{e}"))?;
    let status = resp.status();
    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("上傳失敗 HTTP {status}：{text}"));
    }
    let parsed: UploadResponse = resp.json().await.map_err(|e| format!("上傳回應解析失敗：{e}"))?;
    Ok(parsed.results)
}

/// 從雲端名冊永久刪除一人（硬刪）。
pub async fn delete_person(cfg: &CloudConfig, card_uid: &str) -> Result<(), String> {
    let url = endpoint(cfg, &format!("/api/v1/people/{card_uid}"))?;
    let key = api_key(cfg)?;
    let resp = client(cfg)?
        .delete(&url)
        .header("X-Api-Key", key)
        .send()
        .await
        .map_err(|e| format!("刪除雲端人員失敗：{e}"))?;
    let status = resp.status();
    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("刪除雲端人員失敗 HTTP {status}：{text}"));
    }
    Ok(())
}

pub async fn roster(cfg: &CloudConfig) -> Result<RosterResponse, String> {
    let url = endpoint(cfg, &format!("/api/v1/agents/{}/roster", cfg.agent_id))?;
    let key = api_key(cfg)?;
    let resp = client(cfg)?
        .get(&url)
        .header("X-Api-Key", key)
        .send()
        .await
        .map_err(|e| format!("下載名冊失敗：{e}"))?;
    let status = resp.status();
    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("下載名冊失敗 HTTP {status}：{text}"));
    }
    resp.json().await.map_err(|e| format!("名冊解析失敗：{e}"))
}

/// 套用服務名冊到本機卡鐘：按卡號比對，新增／更新，不刪除。
pub async fn apply(
    ip: &str,
    port: u16,
    users: &[SnapshotUser],
    roster: &RosterResponse,
    state: &mut SyncState,
) -> ApplySummary {
    let mut local: HashMap<String, (u16, Option<String>, Option<String>)> = users
        .iter()
        .map(|u| {
            (
                u.uid_hex.clone(),
                (u.addr, u.name.clone(), u.face_sha256.clone()),
            )
        })
        .collect();

    let mut new_entries = Vec::new();
    let mut new_faces: Vec<(String, String, Option<String>)> = Vec::new();
    let mut name_updates: Vec<(u16, String)> = Vec::new();
    let mut face_updates: Vec<(String, u16, String, Option<String>)> = Vec::new();

    for p in roster.people.iter() {
        if let Some((addr, old_name, local_sha)) = local.get(&p.card_uid).cloned() {
            if !p.name.is_empty() && old_name.as_deref().unwrap_or("") != p.name {
                name_updates.push((addr, p.name.clone()));
            }
            if let Some(b64) = &p.face_b64 {
                let service_sha = p.face_sha256.clone().unwrap_or_default();
                // 以卡鐘上實際的人臉 hash 判斷，不用 sync_state.json；
                // 這樣即使狀態檔過期或跨機複製，也不會漏寫人臉。
                if local_sha.as_deref() != Some(service_sha.as_str()) {
                    face_updates.push((p.card_uid.clone(), addr, b64.clone(), p.face_sha256.clone()));
                }
            }
        } else {
            new_entries.push(PersonEntry {
                card_spec: p.card_uid.clone(),
                name: if p.name.is_empty() {
                    None
                } else {
                    Some(p.name.clone())
                },
                addr: None,
                mode: AccessMode::Card,
                preserve: None,
                clear_face: false,
            });
            if let Some(b64) = &p.face_b64 {
                new_faces.push((p.card_uid.clone(), b64.clone(), p.face_sha256.clone()));
            }
        }
    }

    let mut summary = ApplySummary::default();

    if !new_entries.is_empty() {
        crate::progress::set(format!("套用卡鐘：新增 {} 人 …", new_entries.len()));
        let new_cards: Vec<String> = new_entries.iter().map(|e| e.card_spec.clone()).collect();
        match punch_writer::add_people(ip, port, 1, new_entries).await {
            Ok(outcomes) => {
                for o in outcomes {
                    if o.ok {
                        summary.added += 1;
                        local.insert(o.uid_hex.clone(), (o.addr, o.name.clone(), None));
                    } else {
                        summary
                            .failures
                            .push(format!("新增 {} 失敗：{}", o.uid_hex, o.detail));
                    }
                }
            }
            Err(e) => {
                for c in new_cards {
                    summary.failures.push(format!("新增 {c} 失敗：{e}"));
                }
            }
        }
    }

    let name_total = name_updates.len();
    for (i, (addr, name)) in name_updates.into_iter().enumerate() {
        crate::progress::set(format!("套用卡鐘：改名 {}/{}", i + 1, name_total));
        match punch_writer::write_alias(ip, port, 1, addr, &name).await {
            Ok(()) => summary.name_updates += 1,
            Err(e) => summary
                .failures
                .push(format!("位址 {addr} 改名為「{name}」失敗：{e}")),
        }
    }

    let face_total = face_updates.len();
    for (i, (card, addr, b64, hash)) in face_updates.into_iter().enumerate() {
        crate::progress::set(format!("套用卡鐘：人臉 {}/{}", i + 1, face_total));
        match STANDARD.decode(&b64) {
            Ok(blob) => match write_face_with_retry(ip, port, addr, &blob).await {
                Ok(()) => {
                    summary.face_updates += 1;
                    if let Some(h) = hash {
                        state.people.insert(card, h);
                    }
                }
                Err(e) => summary.failures.push(format!("{card} 人臉寫入失敗：{e}")),
            },
            Err(e) => summary
                .failures
                .push(format!("{card} 人臉 base64 解碼失敗：{e}")),
        }
    }

    let new_face_total = new_faces.len();
    for (i, (card, b64, hash)) in new_faces.into_iter().enumerate() {
        crate::progress::set(format!("套用卡鐘：新人臉 {}/{}", i + 1, new_face_total));
        if let Some((addr, _, _)) = local.get(&card).cloned() {
            match STANDARD.decode(&b64) {
                Ok(blob) => match write_face_with_retry(ip, port, addr, &blob).await {
                    Ok(()) => {
                        summary.face_updates += 1;
                        if let Some(h) = hash {
                            state.people.insert(card, h);
                        }
                    }
                    Err(e) => summary.failures.push(format!("{card} 人臉寫入失敗：{e}")),
                },
                Err(e) => summary
                    .failures
                    .push(format!("{card} 人臉 base64 解碼失敗：{e}")),
            }
        }
    }

    summary
}

pub async fn upload_only(
    ip: &str,
    port: u16,
    cfg: &CloudConfig,
    classroom: &str,
) -> Result<String, String> {
    crate::progress::set("上傳卡鐘：讀取人員與人臉 …");
    // 上傳一律以卡鐘為準：讀所有人員與人臉，雲端沒有的補上、不同的覆蓋。
    let users = snapshot(ip, port, None).await?;
    crate::progress::set(format!("上傳卡鐘：上傳 {} 人至雲端 …", users.len()));
    let results = upload(cfg, classroom, &users).await?;
    let mut state = SyncState::load();
    for r in &results {
        if let Some(h) = &r.face_sha256 {
            state.people.insert(r.card_uid.clone(), h.clone());
        }
    }
    state.save()?;
    let changed = results.iter().filter(|r| r.status != "unchanged").count();
    Ok(format!(
        "讀取 {} 人，上傳 {} 人（變更 {}）",
        users.len(),
        results.len(),
        changed
    ))
}

/// 單一人員＋人臉（force=true）：只讀指定位址，不掃描全表。
pub async fn upload_person(
    ip: &str,
    port: u16,
    cfg: &CloudConfig,
    classroom: &str,
    addr: u16,
) -> Result<String, String> {
    if addr == 0 || addr > 0x3FFF {
        return Err(format!("無效的人員位址 {addr}（需為 1~16383）"));
    }
    crate::progress::set(format!("讀取位址 {addr} 人員與人臉 …"));
    let u = punch_writer::read_users(ip, port, 1, addr, addr, None)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| format!("位址 {addr} 沒有人員"))?;
    let face = punch_writer::read_face(ip, port, 1, addr)
        .await
        .map_err(|e| format!("位址 {addr} 讀取人臉失敗（可能未註冊人臉）：{e}"))?;
    let face_sha256 = Some(format!("{:x}", Sha256::digest(&face)));
    // 2EH 姓名讀不到時沿用雲端姓名，避免 force 上傳把人名清空。
    let name = match u.name.clone() {
        Some(n) => Some(n),
        None => roster(cfg)
            .await
            .map_err(|e| format!("讀不到本機姓名，且無法取得雲端姓名：{e}"))?
            .people
            .into_iter()
            .find(|p| p.card_uid == u.uid_hex)
            .map(|p| p.name)
            .filter(|n| !n.is_empty()),
    };
    let user = SnapshotUser {
        addr: u.addr,
        uid_hex: u.uid_hex.clone(),
        name,
        face: Some(face),
        face_sha256: face_sha256.clone(),
        clear_face: false,
    };
    crate::progress::set(format!("上傳位址 {addr} 至雲端 …"));
    let results = upload(cfg, classroom, std::slice::from_ref(&user)).await?;
    let r = results
        .first()
        .ok_or_else(|| "雲端未回傳上傳結果".to_string())?;
    if r.face_sha256 != face_sha256 {
        return Err(format!(
            "雲端未儲存人臉（{}，狀態：{}）",
            u.uid_hex, r.status
        ));
    }
    let mut state = SyncState::load();
    if let Some(h) = &r.face_sha256 {
        state.people.insert(r.card_uid.clone(), h.clone());
    }
    state.save()?;
    update_face_index([(u.uid_hex.clone(), true)]);
    Ok(format!(
        "已上傳位址 {} {} 的人臉（狀態 {}）",
        addr,
        user.name.as_deref().unwrap_or("（無姓名）"),
        r.status
    ))
}

pub async fn download(
    ip: &str,
    port: u16,
    cfg: &CloudConfig,
) -> Result<String, String> {
    crate::progress::set("下載雲端：讀取名冊 …");
    let roster = roster(cfg).await?;
    let cloud_faces = cloud_face_index(&roster);
    crate::progress::set("下載雲端：讀取卡鐘人員 …");
    // 只需要比對雲端已有臉的卡鐘人臉，其餘不讀臉。
    let users = snapshot(ip, port, Some(&cloud_faces)).await?;
    crate::progress::set(format!("下載雲端：套用 {} 人至卡鐘 …", roster.people.len()));
    let mut state = SyncState::load();
    let summary = apply(ip, port, &users, &roster, &mut state).await;
    state.save()?;
    // 雲端有臉的人下載後卡鐘應該也有臉；確切結果由下次讀臉或重新整理清單更新。
    update_face_index(
        roster
            .people
            .iter()
            .filter(|p| p.face_b64.is_some())
            .map(|p| (p.card_uid.clone(), true)),
    );

    let mut msg = format!(
        "下載 {} 人（版本 {}）；新增 {}、更新姓名 {}、更新人臉 {}、失敗 {}",
        roster.people.len(),
        roster.version,
        summary.added,
        summary.name_updates,
        summary.face_updates,
        summary.failures.len()
    );
    if !summary.failures.is_empty() {
        msg.push_str("\n失敗明細：");
        for f in &summary.failures {
            msg.push_str(&format!("\n  ✗ {f}"));
        }
    }
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn face_read_decision() {
        let mut m = HashMap::new();
        m.insert("A".to_string(), true);
        m.insert("B".to_string(), false);
        assert!(need_face(None, "A"));
        assert!(need_face(Some(&m), "A"));
        assert!(!need_face(Some(&m), "B"));
        assert!(need_face(Some(&m), "C"));
        let mut cache = HashMap::new();
        cache.insert("C".to_string(), false);
        assert!(!need_face_read(None, &cache, "C"));
        assert!(need_face_read(None, &cache, "D"));
        assert!(!need_face_read(Some(&m), &HashMap::new(), "B"));
        assert!(need_face_read(Some(&m), &HashMap::new(), "A"));
        assert!(!need_face_read(Some(&m), &cache, "C"));
        assert!(need_face_read(None, &cache, "D"));
    }

    #[test]
    fn upload_person_rejects_out_of_range_addr() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let cfg = CloudConfig::default();
        assert!(rt
            .block_on(upload_person("127.0.0.1", 1, &cfg, "x", 0))
            .unwrap_err()
            .contains("無效"));
        assert!(rt
            .block_on(upload_person("127.0.0.1", 1, &cfg, "x", 0x4000))
            .unwrap_err()
            .contains("無效"));
    }
}
