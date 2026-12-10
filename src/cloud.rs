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
    pub deleted: bool,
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
pub async fn snapshot(ip: &str, port: u16) -> Result<Vec<SnapshotUser>, String> {
    let mut users = punch_writer::read_users(ip, port, 1, 1, 0x800).await?;
    if users.is_empty() {
        // 87H 第一包被 NACK 時 read_users 會回空清單（卡鐘忙線），重試一次，
        // 避免把「卡鐘忙」誤判成「卡鐘沒人」而整批重加。
        tokio::time::sleep(Duration::from_secs(1)).await;
        users = punch_writer::read_users(ip, port, 1, 1, 0x800).await?;
        punch_writer::diag(&format!(
            "snapshot retry after empty: users={}",
            users.len()
        ));
    }
    punch_writer::diag(&format!("snapshot start ip={ip}:{port} users={}", users.len()));
    let mut out = Vec::with_capacity(users.len());
    for u in users {
        let face = match punch_writer::read_face(ip, port, 1, u.addr).await {
            Ok(f) => Some(f),
            Err(e) => {
                punch_writer::diag(&format!(
                    "snapshot {} addr={} face unavailable: {e}",
                    u.uid_hex, u.addr
                ));
                None
            }
        };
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
    force: bool,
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
        force,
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

    for p in roster.people.iter().filter(|p| !p.deleted) {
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

    for (addr, name) in name_updates {
        match punch_writer::write_alias(ip, port, 1, addr, &name).await {
            Ok(()) => summary.name_updates += 1,
            Err(e) => summary
                .failures
                .push(format!("位址 {addr} 改名為「{name}」失敗：{e}")),
        }
    }

    for (card, addr, b64, hash) in face_updates {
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

    for (card, b64, hash) in new_faces {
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
    force: bool,
) -> Result<String, String> {
    let users = snapshot(ip, port).await?;
    let results = upload(cfg, classroom, &users, force).await?;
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

pub async fn sync(
    ip: &str,
    port: u16,
    cfg: &CloudConfig,
    classroom: &str,
) -> Result<String, String> {
    let users = snapshot(ip, port).await?;
    // 同步固定 force=false：卡鐘是舊資料，絕不覆蓋雲端既有姓名／人臉。
    let uploads = upload(cfg, classroom, &users, false).await?;
    let mut state = SyncState::load();
    for r in &uploads {
        if let Some(h) = &r.face_sha256 {
            state.people.insert(r.card_uid.clone(), h.clone());
        }
    }

    let roster = roster(cfg).await?;
    let summary = apply(ip, port, &users, &roster, &mut state).await;
    state.save()?;

    let mut msg = format!(
        "上傳 {} 人；下載 {} 人（版本 {}）；新增 {}、更新姓名 {}、更新人臉 {}、失敗 {}",
        users.len(),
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
