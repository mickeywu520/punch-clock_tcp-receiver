use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::model::DeviceMeta;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ListenMode {
    Text,
    Hex,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct ListenConfig {
    pub bind: String,
    pub port: u16,
    pub mode: ListenMode,
}

impl Default for ListenConfig {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0".to_string(),
            port: 8031,
            mode: ListenMode::Text,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct UiConfig {
    pub enabled: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct PunchClockConfig {
    /// 卡鐘的 IP（GUI 輸入，供「測試連線」與顯示用；收案仍接受任何來源連線）
    pub ip: Option<String>,
    /// 卡鐘 TCP 指令埠（預設 1621），「測試連線」使用
    pub command_port: u16,
}

impl Default for PunchClockConfig {
    fn default() -> Self {
        Self {
            ip: None,
            command_port: 1621,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct PunchWindow {
    pub from: String,
    pub to: String,
    pub kind: String,
}

impl Default for PunchWindow {
    fn default() -> Self {
        Self {
            from: "05:00".to_string(),
            to: "12:00".to_string(),
            kind: "check_in".to_string(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct ClockSyncConfig {
    /// 定時比對卡鐘 RTC（對 Host PC 時間），偏差超過 `max_drift_secs` 才自動校時
    pub enabled: bool,
    /// 比對週期（秒）
    pub interval_secs: u64,
    /// 允許最大偏差（秒）；超過才自動寫入 23H
    pub max_drift_secs: i64,
    /// 中斷後重連等待（秒）
    pub reconnect_secs: u64,
    /// RTC 欄位編碼：`true` = BCD（協定文件），`false` = 單一位元組十進位。
    /// 本單位 AR837EF（firmware 4.6）實測為 raw decimal。
    pub bcd_encoding: bool,
}

impl Default for ClockSyncConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_secs: 300,
            max_drift_secs: 60,
            reconnect_secs: 5,
            bcd_encoding: false,
        }
    }
}

/// 由 µA 25H/37H 主動拉取卡鐘事件佇列（PRD §2.9）。
/// 卡鐘 8031 推播此機僅在重開機時出現，即時打卡須靠此通道補足。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct EventPullConfig {
    pub enabled: bool,
    /// 輪詢週期（秒）
    pub interval_secs: u64,
    /// 首次連線時是否轉拋既有 backlog（false = 靜默清空，避免 2010 年舊事件進雲端）
    pub forward_initial: bool,
    /// 單次輪詢最多拉取筆數（防整批掃不完卡死）
    pub max_events_per_tick: usize,
}

impl Default for EventPullConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_secs: 2,
            forward_initial: false,
            max_events_per_tick: 200,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct ClassifyConfig {
    pub enabled: bool,
    pub windows: Vec<PunchWindow>,
}

impl Default for ClassifyConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            windows: vec![
                PunchWindow {
                    from: "05:00".to_string(),
                    to: "12:00".to_string(),
                    kind: "check_in".to_string(),
                },
                PunchWindow {
                    from: "12:00".to_string(),
                    to: "23:59".to_string(),
                    kind: "check_out".to_string(),
                },
            ],
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct GcpConfig {
    pub endpoint_url: Option<String>,
    pub bearer_token: Option<String>,
    pub api_key_header: Option<String>,
    pub api_key_value: Option<String>,
    pub timeout_secs: u64,
    pub retry_attempts: u32,
    pub batch_enabled: bool,
    pub batch_max_items: usize,
    pub batch_flush_interval_secs: u64,
}

impl Default for GcpConfig {
    fn default() -> Self {
        Self {
            endpoint_url: None,
            bearer_token: None,
            api_key_header: None,
            api_key_value: None,
            timeout_secs: 10,
            retry_attempts: 5,
            batch_enabled: false,
            batch_max_items: 100,
            batch_flush_interval_secs: 5,
        }
    }
}

/// 相容舊版 `"auto_upload": false`（布林）格式；布林值一律當未啟用，由使用者重新設定。
fn de_schedule<'de, D>(d: D) -> Result<ScheduleConfig, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Full(ScheduleConfig),
        Legacy(bool),
    }
    Ok(match Raw::deserialize(d)? {
        Raw::Full(s) => s,
        Raw::Legacy(_) => ScheduleConfig::default(),
    })
}

/// 每日固定時間排程（本機時間 HH:MM）；錯過不補跑。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct ScheduleConfig {
    pub enabled: bool,
    pub time: String,
}

impl Default for ScheduleConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            time: "00:00".to_string(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct CloudConfig {
    /// 例如 https://api.hsedu.com.tw/clock
    pub endpoint_url: Option<String>,
    pub api_key: Option<String>,
    /// 例如 nangong-01
    pub agent_id: String,
    pub timeout_secs: u64,
    /// 每日定期上傳（卡鐘 → 雲端，預設不啟用）
    #[serde(deserialize_with = "de_schedule")]
    pub auto_upload: ScheduleConfig,
    /// 每日定期下載雲端寫入卡鐘（雲端 → 卡鐘，預設不啟用）
    #[serde(deserialize_with = "de_schedule")]
    pub auto_download: ScheduleConfig,
}

impl Default for CloudConfig {
    fn default() -> Self {
        Self {
            endpoint_url: None,
            api_key: None,
            agent_id: "clock-01".to_string(),
            timeout_secs: 120,
            auto_upload: ScheduleConfig::default(),
            auto_download: ScheduleConfig {
                enabled: false,
                time: "23:00".to_string(),
            },
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    pub listen: ListenConfig,
    pub ui: UiConfig,
    pub punch_clock: PunchClockConfig,
    pub device: DeviceMeta,
    pub receiver_id: String,
    pub timezone_offset_seconds: i32,
    pub spool_dir: PathBuf,
    pub log_level: String,
    pub classify: ClassifyConfig,
    pub gcp: GcpConfig,
    /// 第二套系統（人資後台）；欄位與 `gcp` 相同，事件會同時送到兩邊。
    pub hr: GcpConfig,
    pub clock_sync: ClockSyncConfig,
    pub event_pull: EventPullConfig,
    /// 卡鐘雲端服務（人員／人臉同步）
    pub cloud: CloudConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: ListenConfig::default(),
            ui: UiConfig::default(),
            punch_clock: PunchClockConfig::default(),
            device: DeviceMeta::default(),
            receiver_id: "punch-clock-01".to_string(),
            timezone_offset_seconds: 28800,
            spool_dir: PathBuf::from("./spool"),
            log_level: "info".to_string(),
            classify: ClassifyConfig::default(),
            gcp: GcpConfig::default(),
            hr: GcpConfig::default(),
            clock_sync: ClockSyncConfig::default(),
            event_pull: EventPullConfig::default(),
            cloud: CloudConfig::default(),
        }
    }
}

pub fn load(path: Option<&str>) -> anyhow::Result<Config> {
    let mut cfg: Config = match path {
        Some(p) => {
            let text = std::fs::read_to_string(p)
                .map_err(|e| anyhow::anyhow!("cannot read config file {p}: {e}"))?;
            serde_json::from_str(&text)
                .map_err(|e| anyhow::anyhow!("invalid config file {p}: {e}"))?
        }
        None => Config::default(),
    };
    apply_env_overrides(&mut cfg);
    Ok(cfg)
}

fn env_string(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn apply_env_overrides(cfg: &mut Config) {
    if let Some(bind) = env_string("PUNCH_BIND") {
        cfg.listen.bind = bind;
    }
    if let Some(port) = env_string("PUNCH_PORT").and_then(|v| v.parse().ok()) {
        cfg.listen.port = port;
    }
    if let Some(v) = env_string("PUNCH_UI_ENABLED") {
        cfg.ui.enabled = !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no");
    }
    if let Some(ip) = env_string("PUNCH_PUNCHCLOCK_IP") {
        cfg.punch_clock.ip = Some(ip);
    }
    if let Some(cp) = env_string("PUNCH_PUNCHCLOCK_PORT").and_then(|v| v.parse().ok()) {
        cfg.punch_clock.command_port = cp;
    }
    if let Some(url) = env_string("PUNCH_GCP_URL") {
        cfg.gcp.endpoint_url = Some(url);
    }
    if let Some(tok) = env_string("PUNCH_GCP_TOKEN") {
        cfg.gcp.bearer_token = Some(tok);
    }
    if let Some(k) = env_string("PUNCH_GCP_API_KEY") {
        cfg.gcp.api_key_value = Some(k);
    }
    if let Some(h) = env_string("PUNCH_GCP_API_KEY_HEADER") {
        cfg.gcp.api_key_header = Some(h);
    }
    if let Some(url) = env_string("PUNCH_HR_URL") {
        cfg.hr.endpoint_url = Some(url);
    }
    if let Some(tok) = env_string("PUNCH_HR_TOKEN") {
        cfg.hr.bearer_token = Some(tok);
    }
    if let Some(k) = env_string("PUNCH_HR_API_KEY") {
        cfg.hr.api_key_value = Some(k);
    }
    if let Some(h) = env_string("PUNCH_HR_API_KEY_HEADER") {
        cfg.hr.api_key_header = Some(h);
    }
    if let Some(id) = env_string("PUNCH_RECEIVER_ID") {
        cfg.receiver_id = id;
    }
    if let Some(lv) = env_string("PUNCH_LOG_LEVEL") {
        cfg.log_level = lv;
    }
    if let Some(v) = env_string("PUNCH_CLOCK_SYNC_ENABLED") {
        cfg.clock_sync.enabled = !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no");
    }
    if let Some(v) = env_string("PUNCH_EVENT_PULL_ENABLED") {
        cfg.event_pull.enabled = !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no");
    }
    if let Some(url) = env_string("PUNCH_CLOUD_URL") {
        cfg.cloud.endpoint_url = Some(url);
    }
    if let Some(k) = env_string("PUNCH_CLOUD_API_KEY") {
        cfg.cloud.api_key = Some(k);
    }
    if let Some(id) = env_string("PUNCH_CLOUD_AGENT_ID") {
        cfg.cloud.agent_id = id;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_example_config() {
        let raw = std::fs::read_to_string("config.example.json").unwrap();
        let cfg: Config = serde_json::from_str(&raw).unwrap();
        assert_eq!(cfg.listen.port, 8031);
        assert_eq!(cfg.receiver_id, "punch-clock-01");
        assert_eq!(cfg.timezone_offset_seconds, 28800);
        assert_eq!(cfg.hr.api_key_header.as_deref(), Some("X-Api-Key"));
    }

    #[test]
    fn parses_schedule_time() {
        let cfg: Config = serde_json::from_str(
            r#"{"cloud":{"auto_upload":{"enabled":true,"time":"01:30"},"auto_download":{"enabled":true,"time":"23:00"}}}"#,
        )
        .unwrap();
        assert!(cfg.cloud.auto_upload.enabled);
        assert_eq!(cfg.cloud.auto_upload.time, "01:30");
        assert!(cfg.cloud.auto_download.enabled);
        assert_eq!(cfg.cloud.auto_download.time, "23:00");
        assert!(!CloudConfig::default().auto_upload.enabled);
        // 舊設定（布林 auto_upload／auto_sync／interval_minutes）仍可讀取，排程視為未啟用。
        let old: Config = serde_json::from_str(
            r#"{"cloud":{"endpoint_url":"https://x","agent_id":"a1","auto_upload":true,"auto_sync":true,"interval_minutes":60}}"#,
        )
        .unwrap();
        assert_eq!(old.cloud.agent_id, "a1");
        assert!(!old.cloud.auto_upload.enabled);
        assert!(!old.cloud.auto_download.enabled);
    }
}