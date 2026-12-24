//! Desktop UI (iced) for the punch-clock intermediary.
//!
//! Shows the local IPv4 addresses (so the installer can enter them into the
//! punch clock backend), lets the operator set the punch clock IP and the GCP
//! endpoint / API key, tests the punch clock connectivity, and shows live
//! events / forwarding status fed from the tokio runtime via channels.
//!
//! Iced 0.13+ loads the OS font set at startup (cosmic-text calls
//! `fontdb::load_system_fonts`), so Chinese text renders out of the box; we
//! only pin the default font to the Traditional-Chinese face on Windows.

use std::collections::HashMap;
use std::net::{Ipv4Addr, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iced::widget::{
    button, checkbox, column, container, opaque, pick_list, row, scrollable, stack, text,
    text_editor, text_input,
};
use iced::window;
use iced::{Alignment, Element, Font, Length, Size, Subscription, Task, Theme};

use crate::config::Config;
use crate::punch_writer;
use crate::tray;
use crate::{styles, theme};
use tracing::info;

// ---------------------------------------------------------------------------
// Event bus: tokio runtime (server/delivery) -> UI thread
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum UiEvent {
    DeviceConnected(String),
    DeviceDisconnected(String),
    Punch {
        time: String,
        uid: String,
        event: String,
        ip: String,
    },
    DeliveryStatus {
        target: &'static str,
        ok: bool,
        count: usize,
        detail: String,
    },
    /// 卡鐘 RTC 輪詢狀態（由 ua worker 送出）
    ClockStatus {
        online: bool,
        rtc: Option<String>,
        note: Option<String>,
    },
    Info(String),
    Error(String),
}

/// Cloneable non-blocking sender into the UI thread.
#[derive(Clone)]
pub struct UiBus {
    tx: std::sync::mpsc::Sender<UiEvent>,
}

impl UiBus {
    pub fn new(tx: std::sync::mpsc::Sender<UiEvent>) -> Self {
        Self { tx }
    }

    pub fn send(&self, ev: UiEvent) {
        let _ = self.tx.send(ev);
    }
}

// ---------------------------------------------------------------------------
// Local IPv4 helpers
// ---------------------------------------------------------------------------

pub fn local_ipv4(clock_ip: &str) -> Vec<String> {
    let Ok(addrs) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let v4: Vec<(Ipv4Addr, Ipv4Addr)> = addrs
        .into_iter()
        .filter_map(|a| match a.addr {
            if_addrs::IfAddr::V4(v4) if !v4.ip.is_loopback() && !v4.ip.is_link_local() => {
                Some((v4.ip, v4.netmask))
            }
            _ => None,
        })
        .collect();
    same_subnet_ips(&v4, clock_ip.parse().ok())
}

/// 有與卡鐘同網段的位址就只留那些（卡鐘只連得到同網段）；
/// 都沒有時全留，例如卡鐘 IP 未設定或跨路由。
fn same_subnet_ips(addrs: &[(Ipv4Addr, Ipv4Addr)], clock_ip: Option<Ipv4Addr>) -> Vec<String> {
    let same_subnet = |(ip, mask): &(Ipv4Addr, Ipv4Addr)| {
        clock_ip
            .is_some_and(|c| u32::from(c) & u32::from(*mask) == u32::from(*ip) & u32::from(*mask))
    };
    let matched: Vec<_> = addrs.iter().filter(|a| same_subnet(a)).collect();
    let chosen = if matched.is_empty() {
        addrs.iter().collect()
    } else {
        matched
    };
    let mut ips: Vec<String> = chosen.into_iter().map(|(ip, _)| ip.to_string()).collect();
    ips.sort();
    ips.dedup();
    ips
}

#[cfg(test)]
mod local_ip_tests {
    use super::same_subnet_ips;
    use std::net::Ipv4Addr;

    #[test]
    fn keeps_only_the_clock_subnet() {
        let addrs = [
            (Ipv4Addr::new(172, 21, 64, 1), Ipv4Addr::new(255, 255, 240, 0)),
            (Ipv4Addr::new(192, 168, 1, 50), Ipv4Addr::new(255, 255, 255, 0)),
        ];
        assert_eq!(
            same_subnet_ips(&addrs, Some(Ipv4Addr::new(192, 168, 1, 127))),
            vec!["192.168.1.50"]
        );
        assert_eq!(
            same_subnet_ips(&addrs, None),
            vec!["172.21.64.1", "192.168.1.50"]
        );
    }
}

// ---------------------------------------------------------------------------
// iced Application
// ---------------------------------------------------------------------------

/// Values the UI should start with (read once by `main` inside the runtime).
#[derive(Debug, Clone, Default)]
pub struct InitialSettings {
    pub punch_clock_ip: String,
    pub command_port: String,
    pub classroom: String,
    pub endpoint: String,
    pub api_key: String,
    pub hr_endpoint: String,
    pub hr_api_key: String,
    pub cloud_endpoint: String,
    pub cloud_api_key: String,
    pub cloud_agent_id: String,
    pub cloud_auto_upload_enabled: bool,
    pub cloud_auto_upload_time: String,
    pub cloud_auto_download_enabled: bool,
    pub cloud_auto_download_time: String,
    pub status_line: String,
}

pub struct Flags {
    pub ui_rx: std::sync::mpsc::Receiver<UiEvent>,
    pub config: Arc<tokio::sync::RwLock<Config>>,
    pub cfg_path: Option<PathBuf>,
    pub active_devices: Arc<Mutex<HashMap<String, u32>>>,
    pub listen_addr: String,
    pub initial: InitialSettings,
    /// 卡鐘校時 worker 的指令端（GUI「卡鐘校時」按鈕使用）
    pub clock_sync_tx: tokio::sync::mpsc::UnboundedSender<crate::ua::ClockSyncCmd>,
}

impl Default for Flags {
    fn default() -> Self {
        let (_tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let (sync_tx, _sync_rx) = tokio::sync::mpsc::unbounded_channel();
        Self {
            ui_rx: rx,
            config: Arc::new(tokio::sync::RwLock::new(Config::default())),
            cfg_path: None,
            active_devices: Arc::new(Mutex::new(HashMap::new())),
            listen_addr: String::new(),
            initial: InitialSettings::default(),
            clock_sync_tx: sync_tx,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    Tick,
    Ui(UiEvent),
    EditPunchClockIp(String),
    EditPort(String),
    EditClassroom(String),
    EditEndpoint(String),
    EditApiKey(String),
    EditHrEndpoint(String),
    EditHrApiKey(String),
    EditCloudEndpoint(String),
    EditCloudApiKey(String),
    EditCloudAgentId(String),
    ToggleAutoUpload(bool),
    EditAutoUploadHour(String),
    EditAutoUploadMin(String),
    ToggleAutoDownload(bool),
    EditAutoDownloadHour(String),
    EditAutoDownloadMin(String),
    /// 開機自動啟動（直接寫 Windows 登錄檔，不用按儲存）。
    ToggleAutostart(bool),
    CloudUpload,
    CloudDownload,
    CloudDone(Result<String, String>),
    EditUploadAddr(String),
    UploadFaceOne,
    /// 單人上傳前檢查完成（位址, 人員＋是否有人臉）。
    UploadCheckDone(
        u16,
        Result<Vec<(punch_writer::ReadUser, bool)>, String>,
    ),
    FacePromptCancel,
    FacePromptConfirm,
    FacePromptRetry,
    FaceUploaded(Result<String, String>),
    /// 新增人員後單筆上傳雲端（force=true）。
    PersonUploaded(Result<String, String>),
    RebootClock,
    RebootDone(Result<String, String>),
    Save,
    SaveResult(Result<(), String>),
    TestConnect,
    TestResult(Result<String, String>),
    ClockSyncNow,
    // 工作匣（tray）
    WindowEvent((window::Id, window::Event)),
    /// 「最近刷卡」文字區的互動（可選取/複製；編輯動作一律忽略＝唯讀）
    RecentAction(text_editor::Action),
    // 頁籤與人員管理
    TabSelected(Tab),
    SettingsTabSelected(SettingsTab),
    EditCard(String),
    EditName(String),
    EditAddr(String),
    AccessModeSelected(String),
    AddPerson,
    /// 新增前讀回卡鐘人員以檢查重複：`(既有人員, 待寫入資料, 是否為更新)`。
    AddPersonPrecheck(
        Result<(Vec<punch_writer::ReadUser>, punch_writer::PersonEntry, bool), String>,
    ),
    AddPersonDone(bool, Result<Vec<punch_writer::WriteOutcome>, String>),
    /// 更新目前載入的人員。
    UpdatePerson,
    /// 刪除目前載入的人員（需按兩次確認）。
    DeletePerson,
    /// 直接刪除清單中的某一列（需按兩次確認）。
    DeleteRow(u16),
    DeleteDone(u16, String, String, Result<String, String>),
    /// 刪除卡鐘人員成功後，詢問是否同步刪除雲端名冊。
    CloudDeleteConfirm,
    CloudDeleteDismiss,
    CloudDeleteDone(Result<(), String>),
    /// 重新整理已註冊人員清單。
    RefreshPeople,
    PeopleLoaded(Result<Vec<(punch_writer::ReadUser, bool)>, String>),
    /// 從清單載入第 N 筆到表單。
    LoadUser(usize),
    /// 依位址載入單一人員（含人臉狀態）到表單。
    LoadByAddr,
    LoadByAddrDone(
        Result<(u16, Option<(punch_writer::ReadUser, bool)>), String>,
    ),
    /// 清除選取，回到新增模式。
    NewPerson,
    ImportCsv,
    ImportFileChosen(Option<PathBuf>),
    ImportDone(Result<(Vec<punch_writer::WriteOutcome>, Vec<String>), String>),
    // 取得卡鐘已註冊人員 → 匯出 CSV
    ExportUsers,
    ExportUsersResult(Result<Vec<punch_writer::ReadUser>, String>),
    ExportPathChosen(Option<PathBuf>),
    ExportDone(Result<(PathBuf, usize), String>),
    /// 收集診斷資訊（設定摘要＋寫入紀錄＋人臉同步 log）成一個文字檔。
    CollectDiag,
    // 從卡鐘回讀姓名（uid_hex → 姓名），供監控頁顯示
    RefreshNames,
    NamesLoaded(Result<Vec<punch_writer::ReadUser>, String>),
}

/// 單人人臉上傳的確認彈窗狀態。
#[derive(Debug, Clone)]
enum FaceUploadPrompt {
    Confirm { addr: u16, name: String },
    NoFace { addr: u16, name: String },
}

/// 頂部頁籤
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Monitor,
    People,
    Settings,
}

/// 設定頁子分頁
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    Clock,
    Cloud,
    Schedule,
}

/// 通行模式下拉選項（順序與 `punch_writer::AccessMode` 對應）
const MODE_OPTIONS: [&str; 3] = ["卡片驗證", "卡片或密碼", "卡片+密碼"];

/// UI 畫面元件的固定型別別名。
type UiElement<'a> = Element<'a, Message, Theme, iced::Renderer>;

struct App {
    external: Arc<tokio::sync::RwLock<Config>>,
    cfg_path: Option<PathBuf>,
    rx: std::sync::mpsc::Receiver<UiEvent>,
    active_devices: Arc<Mutex<HashMap<String, u32>>>,
    clock_sync_tx: tokio::sync::mpsc::UnboundedSender<crate::ua::ClockSyncCmd>,
    listen_addr: String,
    clock_ip: String,

    local_ips: Vec<String>,
    edit_punch_clock_ip: String,
    edit_port: String,
    edit_classroom: String,
    edit_endpoint: String,
    edit_api_key: String,
    edit_hr_endpoint: String,
    edit_hr_api_key: String,
    edit_cloud_endpoint: String,
    edit_cloud_api_key: String,
    edit_cloud_agent_id: String,
    auto_upload: bool,
    edit_auto_upload_hour: String,
    edit_auto_upload_min: String,
    last_auto_upload_date: Option<chrono::NaiveDate>,
    auto_download: bool,
    edit_auto_download_hour: String,
    edit_auto_download_min: String,
    last_auto_download_date: Option<chrono::NaiveDate>,
    /// 目前是否已設定開機自動啟動（以 Windows 登錄檔為準）。
    autostart: bool,
    /// 單一人臉上傳的人員位址。
    edit_upload_addr: String,
    /// 單人人臉確認／無人臉重新存取彈窗。
    face_upload_prompt: Option<FaceUploadPrompt>,

    status_line: String,
    test_status: Option<String>,
    last_events: Vec<(String, String, String, String)>, // time, uid, event, ip
    /// 「最近刷卡」的可選取/複製文字區（唯讀）。以 `last_events` 重建。
    recent_text: text_editor::Content,
    /// uid_hex → 姓名（由卡鐘 2EH 回讀，best-effort）
    names: HashMap<String, String>,
    names_requested: bool,
    /// 各目的地的送達狀態（key = Target::label()）
    delivery_status: HashMap<&'static str, (bool, String)>,
    clock_online: bool,
    clock_rtc: String,

    // 頁籤與人員管理
    tab: Tab,
    edit_card: String,
    edit_name: String,
    edit_addr: String,
    access_mode: punch_writer::AccessMode,
    people_log: Vec<String>,
    people_busy: bool,
    pending_export: Vec<punch_writer::ReadUser>,
    /// 同名提醒後等待二次確認：記住上次提示的卡號 UID HEX。
    pending_confirm: Option<String>,
    /// 已回讀的人員清單（人員管理頁）：(人員, 是否有人臉)。
    known_users: Vec<(punch_writer::ReadUser, bool)>,
    /// 目前載入要更新／刪除的人員。
    editing: Option<punch_writer::ReadUser>,
    /// 刪除二次確認（表單）。
    delete_armed: bool,
    /// 清單列刪除二次確認：記住已按第一次的位址。
    row_delete: Option<u16>,
    /// 等待操作者決定是否同步刪除雲端名冊：(card_uid, 姓名)。
    cloud_delete_prompt: Option<(String, String)>,
    /// 卡鐘重開機二次確認。
    reboot_armed: bool,

    // 工作匣／單一視窗
    tray: Option<tray::TrayHandle>,
    window_id: Option<window::Id>,
    force_quit: bool,
    /// 自訂深色 Theme（色票集中在 theme.rs）。
    theme: Theme,
    /// 設定頁目前子分頁。
    settings_tab: SettingsTab,
}

pub fn run(flags: Flags) -> iced::Result {
    let boot = {
        let flags = Arc::new(Mutex::new(Some(flags)));
        move || {
            let flags = flags
                .lock()
                .map(|mut f| f.take())
                .ok()
                .flatten()
                .expect("boot flags consumed once");
            (App::new(flags), Task::none())
        }
    };
    iced::application(boot, App::update, App::view)
        .title("打卡機中轉程式 (Punch Clock Receiver)")
        .subscription(App::subscription)
        .theme(|app: &App| app.theme.clone())
        // 視窗標題列／工作列圖示沿用 tray 圖示，避免左上角出現 iced 預設圖示。
        .window(window::Settings {
            icon: window::icon::from_rgba(tray::icon_rgba(), tray::ICON_SIZE, tray::ICON_SIZE).ok(),
            min_size: Some(Size::new(1024.0, 620.0)),
            ..Default::default()
        })
        // 方案 A：不讓 X 直接關閉程式，改由 `window::Event::CloseRequested`
        // 收進工作匣（tray）；真正離開走 tray 選單「離開程式」→ `window::close`
        .exit_on_close_request(false)
        .default_font(default_font())
        .window_size(Size::new(1180.0, 680.0))
        .resizable(true)
        .run()
}

/// The Traditional-Chinese font bundled with Windows. System fonts are loaded
/// automatically by iced 0.14, so this family always resolves on Windows.
/// 目前安裝的程式版本（顯示於 UI 標題，追蹤客戶端版本用）。
fn current_version() -> String {
    format!("v{}", env!("CARGO_PKG_VERSION"))
}

fn default_font() -> Font {
    #[cfg(target_os = "windows")]
    {
        Font::with_name("Microsoft JhengHei")
    }
    #[cfg(not(target_os = "windows"))]
    {
        Font::DEFAULT
    }
}

/// 卡號重複（UID 不分大小寫）。
fn card_dup<'a>(
    users: &'a [punch_writer::ReadUser],
    uid_hex: &str,
) -> Option<&'a punch_writer::ReadUser> {
    users
        .iter()
        .find(|u| u.uid_hex.eq_ignore_ascii_case(uid_hex))
}

/// 姓名重複（去頭尾空白；無姓名者不比對）。
fn name_dup<'a>(
    users: &'a [punch_writer::ReadUser],
    name: &str,
) -> Option<&'a punch_writer::ReadUser> {
    users
        .iter()
        .find(|u| u.name.as_deref().map(str::trim) == Some(name))
}

impl App {
    fn new(flags: Flags) -> Self {
        let local_ips = local_ipv4(&flags.initial.punch_clock_ip);
        let (upload_h, upload_m) = split_hhmm(&flags.initial.cloud_auto_upload_time, "00", "00");
        let (download_h, download_m) =
            split_hhmm(&flags.initial.cloud_auto_download_time, "23", "00");
        let mut app = App {
            external: flags.config,
            cfg_path: flags.cfg_path,
            rx: flags.ui_rx,
            active_devices: flags.active_devices,
            clock_sync_tx: flags.clock_sync_tx,
            listen_addr: flags.listen_addr,
            clock_ip: flags.initial.punch_clock_ip.clone(),
            local_ips,
            edit_punch_clock_ip: if flags.initial.punch_clock_ip.is_empty() {
                "192.168.1.127".to_string()
            } else {
                flags.initial.punch_clock_ip
            },
            edit_port: if flags.initial.command_port.is_empty() {
                "1621".to_string()
            } else {
                flags.initial.command_port
            },
            edit_classroom: flags.initial.classroom,
            edit_endpoint: flags.initial.endpoint,
            edit_api_key: flags.initial.api_key,
            edit_hr_endpoint: flags.initial.hr_endpoint,
            edit_hr_api_key: flags.initial.hr_api_key,
            edit_cloud_endpoint: flags.initial.cloud_endpoint,
            edit_cloud_api_key: flags.initial.cloud_api_key,
            edit_cloud_agent_id: flags.initial.cloud_agent_id,
            auto_upload: flags.initial.cloud_auto_upload_enabled,
            edit_auto_upload_hour: upload_h,
            edit_auto_upload_min: upload_m,
            last_auto_upload_date: None,
            auto_download: flags.initial.cloud_auto_download_enabled,
            edit_auto_download_hour: download_h,
            edit_auto_download_min: download_m,
            last_auto_download_date: None,
            autostart: crate::autostart::is_enabled(),
            edit_upload_addr: String::new(),
            face_upload_prompt: None,
            status_line: flags.initial.status_line,
            test_status: None,
            last_events: Vec::new(),
            recent_text: text_editor::Content::new(),
            names: HashMap::new(),
            names_requested: false,
            delivery_status: HashMap::new(),
            clock_online: false,
            clock_rtc: "－".to_string(),
            tab: Tab::default(),
            edit_card: String::new(),
            edit_name: String::new(),
            edit_addr: String::new(),
            access_mode: punch_writer::AccessMode::default(),
            people_log: Vec::new(),
            people_busy: false,
            pending_export: Vec::new(),
            pending_confirm: None,
            known_users: Vec::new(),
            editing: None,
            delete_armed: false,
            row_delete: None,
            cloud_delete_prompt: None,
            reboot_armed: false,
            tray: None,
            window_id: None,
            force_quit: false,
            theme: theme::app_theme(),
            settings_tab: SettingsTab::default(),
        };
        // 工作匣圖示必須在有 win32 message pump 的執行緒建立（= iced 主執行緒）。
        match tray::build_tray() {
            Ok(t) => app.tray = Some(t),
            Err(e) => {
                app.status_line = format!("警告：工作匣啟動失敗（{e}），仍可使用視窗操作。")
            }
        }
        app
    }

    fn drain_events(&mut self) -> Task<Message> {
        let events: Vec<UiEvent> = self.rx.try_iter().collect();
        let mut task = Task::none();
        for ev in events {
            task = task.chain(self.update(Message::Ui(ev)));
        }
        task
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Tick => {
                let mut task = self.drain_events();
                // 操作進行中顯示 worker 回報的進度（寫入/同步的筆數或位址）。
                if self.people_busy {
                    if let Some(p) = crate::progress::get() {
                        self.status_line = p;
                    }
                } else {
                    crate::progress::clear();
                }
                if let Some(cmd) = tray::poll_tray() {
                    task = task.chain(self.handle_tray(cmd));
                }
                // 啟動後自動回讀一次姓名；卡鐘未設定 IP 時略過（之後可手動按鈕）。
                if !self.names_requested && !self.clock_ip.is_empty() {
                    self.names_requested = true;
                    task = task.chain(self.refresh_names_task());
                }
                let now = chrono::Local::now();
                let today = now.date_naive();
                let hhmm = now.format("%H:%M").to_string();
                let ready = !self.edit_punch_clock_ip.trim().is_empty()
                    && !self.edit_cloud_endpoint.trim().is_empty()
                    && !self.edit_cloud_api_key.trim().is_empty()
                    && !self.edit_cloud_agent_id.trim().is_empty();
                if ready && !self.people_busy && !self.face_upload_prompt.is_some() {
                    // 每日 HH:MM 排程：只在當下時刻命中時執行，錯過不補跑。
                    if self.auto_upload
                        && self.last_auto_upload_date != Some(today)
                        && compose_hhmm(
                            &self.edit_auto_upload_hour,
                            &self.edit_auto_upload_min,
                        )
                        .as_deref()
                            == Some(hhmm.as_str())
                    {
                        self.last_auto_upload_date = Some(today);
                        task = task.chain(self.start_cloud(false));
                    }
                    if self.auto_download
                        && self.last_auto_download_date != Some(today)
                        && compose_hhmm(
                            &self.edit_auto_download_hour,
                            &self.edit_auto_download_min,
                        )
                        .as_deref()
                            == Some(hhmm.as_str())
                    {
                        self.last_auto_download_date = Some(today);
                        task = task.chain(self.start_cloud(true));
                    }
                }
                task
            }
            Message::Ui(ev) => {
                match ev {
                    UiEvent::DeviceConnected(ip) => {
                        self.status_line = format!("卡鐘已連線：{ip}");
                    }
                    UiEvent::DeviceDisconnected(ip) => {
                        self.status_line = format!("卡鐘離線：{ip}");
                    }
                    UiEvent::Punch { time, uid, event, ip } => {
                        self.last_events.insert(0, (time, uid, event, ip));
                        self.last_events.truncate(200);
                        self.refresh_recent_text();
                    }
                    UiEvent::DeliveryStatus { target, ok, count, detail } => {
                        self.delivery_status
                            .insert(target, (ok, format!("{count} 筆 {detail}")));
                    }
                    UiEvent::ClockStatus { online, rtc, note } => {
                        self.clock_online = online;
                        if let Some(r) = rtc {
                            self.clock_rtc = r;
                        }
                        if let Some(n) = note {
                            self.status_line = format!("卡鐘：{n}");
                        }
                    }
                    UiEvent::Info(s) => {
                        self.status_line = s;
                    }
                    UiEvent::Error(e) => {
                        self.status_line = format!("錯誤：{e}");
                    }
                }
                Task::none()
            }
            Message::RecentAction(action) => {
                // 唯讀文字區：允許選取/複製/移動，忽略一切編輯動作。
                if !action.is_edit() {
                    self.recent_text.perform(action);
                }
                Task::none()
            }
            Message::ClockSyncNow => {
                let ip = self.edit_punch_clock_ip.trim().to_string();
                let port = self.edit_port.trim().parse().unwrap_or(1621);
                if ip.is_empty() {
                    self.status_line = "錯誤：請先填寫卡鐘 IP".to_string();
                } else {
                    let _ = self.clock_sync_tx.send(crate::ua::ClockSyncCmd::SyncNow {
                        ip: ip.clone(),
                        port,
                    });
                    self.status_line = format!("已送出校時指令到 {ip}:{port}，等待卡鐘回應…");
                }
                Task::none()
            }
            Message::EditPunchClockIp(s) => {
                self.edit_punch_clock_ip = s;
                Task::none()
            }
            Message::EditPort(s) => {
                self.edit_port = s;
                Task::none()
            }
            Message::EditClassroom(s) => {
                self.edit_classroom = s;
                Task::none()
            }
            Message::EditEndpoint(s) => {
                self.edit_endpoint = s;
                Task::none()
            }
            Message::EditApiKey(s) => {
                self.edit_api_key = s;
                Task::none()
            }
            Message::EditHrEndpoint(s) => {
                self.edit_hr_endpoint = s;
                Task::none()
            }
            Message::EditHrApiKey(s) => {
                self.edit_hr_api_key = s;
                Task::none()
            }
            Message::EditCloudEndpoint(s) => {
                self.edit_cloud_endpoint = s;
                Task::none()
            }
            Message::EditCloudApiKey(s) => {
                self.edit_cloud_api_key = s;
                Task::none()
            }
            Message::EditCloudAgentId(s) => {
                self.edit_cloud_agent_id = s;
                Task::none()
            }
            Message::ToggleAutoUpload(v) => {
                self.auto_upload = v;
                Task::none()
            }
            Message::EditAutoUploadHour(s) => {
                self.edit_auto_upload_hour = digits_2(&s);
                Task::none()
            }
            Message::EditAutoUploadMin(s) => {
                self.edit_auto_upload_min = digits_2(&s);
                Task::none()
            }
            Message::ToggleAutoDownload(v) => {
                self.auto_download = v;
                Task::none()
            }
            Message::EditAutoDownloadHour(s) => {
                self.edit_auto_download_hour = digits_2(&s);
                Task::none()
            }
            Message::EditAutoDownloadMin(s) => {
                self.edit_auto_download_min = digits_2(&s);
                Task::none()
            }
            Message::ToggleAutostart(v) => {
                match crate::autostart::set(v) {
                    Ok(()) => {
                        self.autostart = v;
                        self.status_line = if v {
                            "已設定開機（登入 Windows 後）自動啟動。".to_string()
                        } else {
                            "已取消開機自動啟動。".to_string()
                        };
                    }
                    Err(e) => self.status_line = e,
                }
                Task::none()
            }
            Message::EditUploadAddr(s) => {
                self.edit_upload_addr = s;
                Task::none()
            }
            Message::UploadFaceOne => {
                match parse_upload_addr(&self.edit_upload_addr) {
                    Ok(addr) => self.start_check_upload_person(addr),
                    Err(e) => {
                        self.status_line = e;
                        Task::none()
                    }
                }
            }
            Message::UploadCheckDone(addr, res) => {
                self.people_busy = false;
                match res {
                    Ok(users) => match users.into_iter().next() {
                        Some((u, has_face)) => {
                            let name = u
                                .name
                                .filter(|n| !n.trim().is_empty())
                                .unwrap_or_else(|| u.uid_hex.clone());
                            if has_face {
                                self.status_line =
                                    format!("請確認是否上傳位址 {addr} 的人臉");
                                self.face_upload_prompt =
                                    Some(FaceUploadPrompt::Confirm { addr, name });
                            } else {
                                self.status_line = format!(
                                    "位址 {addr} 的人員沒有註冊臉部特徵"
                                );
                                self.face_upload_prompt =
                                    Some(FaceUploadPrompt::NoFace { addr, name });
                            }
                        }
                        None => {
                            let msg = format!("位址 {addr} 沒有人員");
                            self.status_line = msg.clone();
                            self.push_people_log(format!("✗ {msg}"));
                        }
                    },
                    Err(msg) => {
                        self.status_line = format!("讀取位址 {addr} 失敗：{msg}");
                        self.push_people_log(format!("✗ 讀取位址 {addr} 失敗：{msg}"));
                    }
                }
                Task::none()
            }
            Message::FacePromptCancel => {
                self.face_upload_prompt = None;
                self.status_line = "已取消單人人臉上傳".to_string();
                Task::none()
            }
            Message::FacePromptConfirm => {
                match self.face_upload_prompt.take() {
                    Some(FaceUploadPrompt::Confirm { addr, .. }) => {
                        self.start_upload_person(addr)
                    }
                    _ => Task::none(),
                }
            }
            Message::FacePromptRetry => {
                match self.face_upload_prompt.take() {
                    Some(FaceUploadPrompt::NoFace { addr, .. }) => {
                        self.start_check_upload_person(addr)
                    }
                    _ => Task::none(),
                }
            }
            Message::FaceUploaded(res) => {
                self.people_busy = false;
                match res {
                    Ok(msg) => {
                        self.status_line = msg.clone();
                        self.push_people_log(format!("✓ {msg}"));
                    }
                    Err(msg) => {
                        self.status_line = format!("單人上傳失敗：{msg}");
                        self.push_people_log(format!("✗ 單人上傳失敗：{msg}"));
                    }
                }
                Task::none()
            }
            Message::CloudUpload => self.start_cloud(false),
            Message::CloudDownload => self.start_cloud(true),
            Message::CloudDone(res) => {
                self.people_busy = false;
                match res {
                    Ok(msg) => {
                        self.status_line = msg.clone();
                        self.push_people_log(format!("✓ {msg}"));
                    }
                    Err(msg) => {
                        self.status_line = format!("雲端操作失敗：{msg}");
                        self.push_people_log(format!("✗ {msg}"));
                    }
                }
                Task::none()
            }
            Message::PersonUploaded(res) => {
                match res {
                    Ok(msg) => {
                        self.status_line = msg.clone();
                        self.push_people_log(format!("✓ {msg}"));
                    }
                    Err(msg) => {
                        // 卡鐘已寫入成功，只有雲端失敗；不回滾、不重試。
                        let msg = format!("雲端上傳失敗（卡鐘已寫入）：{msg}");
                        self.status_line = msg.clone();
                        self.push_people_log(format!("✗ {msg}"));
                    }
                }
                Task::none()
            }
            Message::RebootClock => {
                if !self.reboot_armed {
                    self.reboot_armed = true;
                    self.status_line =
                        "確定要重開卡鐘？再按一次「確認重開機」".to_string();
                    return Task::none();
                }
                self.reboot_armed = false;
                let ip = self.edit_punch_clock_ip.trim().to_string();
                if ip.is_empty() {
                    self.status_line = "錯誤：請先填寫卡鐘 IP".to_string();
                    return Task::none();
                }
                let port = self.edit_port.trim().parse().unwrap_or(1621);
                self.status_line = "正在送出重開機指令…".to_string();
                let sync_tx = self.clock_sync_tx.clone();
                Task::perform(
                    async move { Self::reboot_via_worker(&sync_tx, &ip, port).await },
                    Message::RebootDone,
                )
            }
            Message::RebootDone(res) => {
                match res {
                    Ok(msg) => {
                        self.status_line = msg.clone();
                        self.push_people_log(format!("✓ {msg}"));
                    }
                    Err(msg) => {
                        self.status_line = format!("重開機失敗：{msg}");
                        self.push_people_log(format!("✗ 重開機失敗：{msg}"));
                    }
                }
                Task::none()
            }
            Message::Save => {
                let cfg_path = self.cfg_path.clone();
                let external = self.external.clone();
                let punch_ip = self.edit_punch_clock_ip.trim().to_string();
                let port = self.edit_port.trim().to_string();
                let classroom = self.edit_classroom.trim().to_string();
                let endpoint = self.edit_endpoint.trim().to_string();
                let api_key = self.edit_api_key.trim().to_string();
                let hr_endpoint = self.edit_hr_endpoint.trim().to_string();
                let hr_api_key = self.edit_hr_api_key.trim().to_string();
                let cloud_endpoint = self.edit_cloud_endpoint.trim().to_string();
                let cloud_api_key = self.edit_cloud_api_key.trim().to_string();
                let cloud_agent_id = self.edit_cloud_agent_id.trim().to_string();
                let auto_upload = self.auto_upload;
                let auto_upload_time = match compose_hhmm(
                    &self.edit_auto_upload_hour,
                    &self.edit_auto_upload_min,
                ) {
                    Some(t) => t,
                    None => {
                        self.status_line =
                            "儲存失敗：定期上傳時間需為 00:00～23:59".to_string();
                        return Task::none();
                    }
                };
                let auto_download = self.auto_download;
                let auto_download_time = match compose_hhmm(
                    &self.edit_auto_download_hour,
                    &self.edit_auto_download_min,
                ) {
                    Some(t) => t,
                    None => {
                        self.status_line =
                            "儲存失敗：定期下載時間需為 00:00～23:59".to_string();
                        return Task::none();
                    }
                };
                self.edit_auto_upload_hour = auto_upload_time[..2].to_string();
                self.edit_auto_upload_min = auto_upload_time[3..].to_string();
                self.edit_auto_download_hour = auto_download_time[..2].to_string();
                self.edit_auto_download_min = auto_download_time[3..].to_string();
                Task::perform(
                    async move {
                        save_config(
                            external,
                            cfg_path,
                            punch_ip,
                            port,
                            classroom,
                            endpoint,
                            api_key,
                            hr_endpoint,
                            hr_api_key,
                            cloud_endpoint,
                            cloud_api_key,
                            cloud_agent_id,
                            auto_upload,
                            auto_upload_time,
                            auto_download,
                            auto_download_time,
                        )
                        .await
                    },
                    Message::SaveResult,
                )
            }
            Message::SaveResult(res) => {
                self.status_line = match res {
                    Ok(()) => {
                        // 卡鐘 IP 可能換網段，重算要顯示的本機 IP。
                        self.local_ips = local_ipv4(&self.edit_punch_clock_ip);
                        "已儲存，立即生效。".to_string()
                    }
                    Err(e) => format!("儲存失敗：{e}"),
                };
                Task::none()
            }
            Message::TestConnect => {
                let ip = self.edit_punch_clock_ip.trim().to_string();
                let port = self
                    .edit_port
                    .trim()
                    .parse::<u16>()
                    .unwrap_or(1621);
                Task::perform(
                    async move { test_tcp(ip, port).await },
                    Message::TestResult,
                )
            }
            Message::TestResult(res) => {
                self.test_status = Some(match res {
                    Ok(m) => m,
                    Err(e) => e,
                });
                Task::none()
            }
            // -- 工作匣 --
            Message::WindowEvent((id, ev)) => match ev {
                window::Event::Opened { .. } => {
                    self.window_id = Some(id);
                    Task::none()
                }
                window::Event::CloseRequested => {
                    self.window_id = Some(id);
                    if self.force_quit {
                        // 已是 tray「離開程式」流程，直接放行關閉
                        window::close(id)
                    } else {
                        self.status_line =
                            "已收進工作匣：程式持續接收刷卡。可由工作匣圖示叫回主視窗。"
                                .to_string();
                        window::set_mode(id, window::Mode::Hidden)
                    }
                }
                _ => Task::none(),
            },
            // -- 頁籤 --
            Message::TabSelected(tab) => {
                self.tab = tab;
                self.delete_armed = false;
                self.row_delete = None;
                self.reboot_armed = false;
                Task::none()
            }
            Message::SettingsTabSelected(tab) => {
                self.settings_tab = tab;
                Task::none()
            }
            // -- 人員管理 --
            Message::EditCard(s) => {
                self.edit_card = s;
                self.pending_confirm = None;
                self.delete_armed = false;
                self.row_delete = None;
                Task::none()
            }
            Message::EditName(s) => {
                self.edit_name = s;
                self.pending_confirm = None;
                self.delete_armed = false;
                self.row_delete = None;
                Task::none()
            }
            Message::EditAddr(s) => {
                self.edit_addr = s;
                self.pending_confirm = None;
                self.delete_armed = false;
                self.row_delete = None;
                Task::none()
            }
            Message::AccessModeSelected(label) => {
                self.access_mode = punch_writer::AccessMode::from_label(&label);
                self.delete_armed = false;
                self.row_delete = None;
                Task::none()
            }
            Message::AddPerson => {
                let ip = self.edit_punch_clock_ip.trim().to_string();
                if ip.is_empty() {
                    self.status_line = "錯誤：請先在「設定」填寫卡鐘 IP".to_string();
                    return Task::none();
                }
                let port = self.edit_port.trim().parse().unwrap_or(1621);
                let card = self.edit_card.trim().to_string();
                if card.is_empty() {
                    self.status_line = "錯誤：請填卡片號".to_string();
                    self.push_people_log("✗ 請填卡片號".to_string());
                    return Task::none();
                }
                if let Err(msg) = punch_writer::card_spec_to_uid_bytes(&card) {
                    self.status_line = format!("錯誤：{msg}");
                    self.push_people_log(format!("✗ {msg}"));
                    return Task::none();
                }
                let addr = match self.addr_from_edit() {
                    Ok(a) => a,
                    Err(msg) => {
                        self.status_line = msg;
                        return Task::none();
                    }
                };
                let entry = punch_writer::PersonEntry {
                    card_spec: card,
                    name: if self.edit_name.trim().is_empty() {
                        None
                    } else {
                        Some(self.edit_name.trim().to_string())
                    },
                    addr,
                    mode: self.access_mode,
                    preserve: None,
                    clear_face: false,
                };
                self.people_busy = true;
                self.status_line =
                    format!("正在讀取 {ip}:{port} 的既有人員，確認是否重複 …");
                let sync_tx = self.clock_sync_tx.clone();
                Task::perform(
                    async move {
                        let users = Self::read_via_worker(&sync_tx, &ip, port).await?;
                        Ok((users, entry, false))
                    },
                    Message::AddPersonPrecheck,
                )
            }
            Message::UpdatePerson => {
                let Some(editing) = self.editing.clone() else {
                    self.status_line = "請先從清單「載入」要更新的人員".to_string();
                    return Task::none();
                };
                let ip = self.edit_punch_clock_ip.trim().to_string();
                if ip.is_empty() {
                    self.status_line = "錯誤：請先在「設定」填寫卡鐘 IP".to_string();
                    return Task::none();
                }
                let port = self.edit_port.trim().parse().unwrap_or(1621);
                let card = self.edit_card.trim().to_string();
                if card.is_empty() {
                    self.status_line = "錯誤：請填卡片號".to_string();
                    self.push_people_log("✗ 請填卡片號".to_string());
                    return Task::none();
                }
                if let Err(msg) = punch_writer::card_spec_to_uid_bytes(&card) {
                    self.status_line = format!("錯誤：{msg}");
                    self.push_people_log(format!("✗ {msg}"));
                    return Task::none();
                }
                let entry = punch_writer::PersonEntry {
                    card_spec: card,
                    name: if self.edit_name.trim().is_empty() {
                        None
                    } else {
                        Some(self.edit_name.trim().to_string())
                    },
                    addr: Some(editing.addr),
                    mode: self.access_mode,
                    preserve: Some(editing.raw),
                    clear_face: false,
                };
                self.people_busy = true;
                self.status_line = format!("正在更新位址 {} …", editing.addr);
                let sync_tx = self.clock_sync_tx.clone();
                Task::perform(
                    async move {
                        let users = Self::read_via_worker(&sync_tx, &ip, port).await?;
                        Ok((users, entry, true))
                    },
                    Message::AddPersonPrecheck,
                )
            }
            Message::AddPersonPrecheck(res) => {
                let (users, mut entry, is_update) = match res {
                    Ok(v) => v,
                    Err(msg) => {
                        self.people_busy = false;
                        self.status_line = format!("讀取卡鐘人員失敗：{msg}");
                        self.push_people_log(format!("✗ 讀取卡鐘人員失敗：{msg}"));
                        return Task::none();
                    }
                };
                let uid_hex = match punch_writer::card_spec_to_uid_bytes(&entry.card_spec) {
                    Ok(u) => u.iter().map(|b| format!("{b:02X}")).collect::<String>(),
                    Err(msg) => {
                        self.people_busy = false;
                        self.status_line = format!("錯誤：{msg}");
                        self.push_people_log(format!("✗ {msg}"));
                        return Task::none();
                    }
                };
                // 卡片 UID 是唯一鍵：更新同一筆放行；新增遇同卡號改成強制覆蓋（按第二次才做）。
                let mut overwrite = false;
                if let Some(u) = card_dup(&users, &uid_hex) {
                    let same_slot = entry.addr == Some(u.addr);
                    if !same_slot {
                        if self.pending_confirm.as_deref() != Some(uid_hex.as_str()) {
                            self.pending_confirm = Some(uid_hex.clone());
                            self.people_busy = false;
                            let msg = format!(
                                "提醒：卡號已存在於位址 {}（{}）。再按一次「新增」將覆蓋姓名並清除人臉。",
                                u.addr,
                                u.name.as_deref().unwrap_or("無姓名")
                            );
                            self.status_line = msg.clone();
                            self.push_people_log(format!("⚠ {msg}"));
                            return Task::none();
                        }
                        // 第二次確認：寫回既有位址，保留 PIN／群組／到期日，並清除人臉。
                        overwrite = true;
                        entry.addr = Some(u.addr);
                        entry.preserve = Some(u.raw);
                        entry.clear_face = true;
                    }
                }
                // 同名可能是不同人，提醒後再按一次才寫入（同一筆位址不提醒）。
                if let Some(n) = entry
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                {
                    if let Some(u) = name_dup(&users, n) {
                        let same_slot = entry.addr == Some(u.addr);
                        if !same_slot && self.pending_confirm.as_deref() != Some(uid_hex.as_str())
                        {
                            self.pending_confirm = Some(uid_hex);
                            self.people_busy = false;
                            let msg = format!(
                                "提醒：姓名「{n}」已存在於位址 {}。確定要新增同名人員嗎？再按一次「新增」確認。",
                                u.addr
                            );
                            self.status_line = msg.clone();
                            self.push_people_log(format!("⚠ {msg}"));
                            return Task::none();
                        }
                    }
                }
                self.pending_confirm = None;
                self.status_line = if is_update {
                    "確認無重複，正在更新人員 …".to_string()
                } else if overwrite {
                    format!("正在覆蓋位址 {}（清除人臉）…", entry.addr.unwrap_or(0))
                } else {
                    "確認無重複，正在新增人員 …".to_string()
                };
                let sync_tx = self.clock_sync_tx.clone();
                let ip = self.edit_punch_clock_ip.trim().to_string();
                let port = self.edit_port.trim().parse().unwrap_or(1621);
                Task::perform(
                    async move { Self::write_via_worker(&sync_tx, &ip, port, vec![entry]).await },
                    move |res| Message::AddPersonDone(is_update, res),
                )
            }
            Message::AddPersonDone(is_update, res) => {
                self.people_busy = false;
                self.pending_confirm = None;
                self.delete_armed = false;
                if let Ok(outcomes) = &res {
                    for o in outcomes.iter().filter(|o| o.ok) {
                        if let Some((u, _)) = self
                            .known_users
                            .iter_mut()
                            .find(|(u, _)| u.addr == o.addr)
                        {
                            u.uid_hex = o.uid_hex.clone();
                            u.name = o.name.clone();
                            u.mode = self.access_mode;
                        }
                    }
                }
                self.editing = None;
                // 只有新增才自動上傳；更新仍走手動「上傳卡鐘」。
                let added = if is_update {
                    Vec::new()
                } else {
                    match &res {
                        Ok(outcomes) => outcomes.clone(),
                        Err(_) => Vec::new(),
                    }
                };
                self.apply_write_results(res);
                self.upload_added(&added)
            }
            Message::DeletePerson => {
                let Some(editing) = self.editing.clone() else {
                    self.status_line = "請先從清單「載入」要刪除的人員".to_string();
                    return Task::none();
                };
                if !self.delete_armed {
                    self.delete_armed = true;
                    self.status_line = format!(
                        "確定刪除位址 {}（{}）？人臉也會一併清除。再按一次「刪除」確認。",
                        editing.addr,
                        editing.name.as_deref().unwrap_or("無姓名")
                    );
                    return Task::none();
                }
                let ip = self.edit_punch_clock_ip.trim().to_string();
                if ip.is_empty() {
                    self.status_line = "錯誤：請先在「設定」填寫卡鐘 IP".to_string();
                    return Task::none();
                }
                let port = self.edit_port.trim().parse().unwrap_or(1621);
                let addr = editing.addr;
                let uid = editing.uid_hex.clone();
                let name = editing.name.clone().unwrap_or_default();
                self.people_busy = true;
                self.delete_armed = false;
                self.cloud_delete_prompt = None;
                self.status_line = format!("正在刪除位址 {addr} …");
                let sync_tx = self.clock_sync_tx.clone();
                Task::perform(
                    async move {
                        let res = Self::delete_via_worker(&sync_tx, &ip, port, addr).await;
                        (addr, uid, name, res)
                    },
                    |(addr, uid, name, res)| Message::DeleteDone(addr, uid, name, res),
                )
            }
            Message::DeleteRow(addr) => {
                if self.row_delete != Some(addr) {
                    self.row_delete = Some(addr);
                    self.status_line = format!(
                        "確定刪除位址 {addr}？人臉也會一併清除。再按一次「刪除」確認。"
                    );
                    return Task::none();
                }
                let ip = self.edit_punch_clock_ip.trim().to_string();
                if ip.is_empty() {
                    self.status_line = "錯誤：請先在「設定」填寫卡鐘 IP".to_string();
                    return Task::none();
                }
                let port = self.edit_port.trim().parse().unwrap_or(1621);
                let (uid, name) = self
                    .known_users
                    .iter()
                    .find(|(u, _)| u.addr == addr)
                    .map(|(u, _)| (u.uid_hex.clone(), u.name.clone().unwrap_or_default()))
                    .unwrap_or_default();
                self.row_delete = None;
                self.cloud_delete_prompt = None;
                self.people_busy = true;
                self.status_line = format!("正在刪除位址 {addr} …");
                let sync_tx = self.clock_sync_tx.clone();
                Task::perform(
                    async move {
                        let res = Self::delete_via_worker(&sync_tx, &ip, port, addr).await;
                        (addr, uid, name, res)
                    },
                    |(addr, uid, name, res)| Message::DeleteDone(addr, uid, name, res),
                )
            }
            Message::DeleteDone(addr, uid, name, res) => {
                self.people_busy = false;
                match res {
                    Ok(msg) => {
                        self.known_users.retain(|(u, _)| u.addr != addr);
                        if self.editing.as_ref().map(|u| u.addr) == Some(addr) {
                            self.editing = None;
                        }
                        self.status_line = msg.clone();
                        self.push_people_log(format!("✓ {msg}"));
                        let cloud_ready = !self.edit_cloud_endpoint.trim().is_empty()
                            && !self.edit_cloud_api_key.trim().is_empty()
                            && !self.edit_cloud_agent_id.trim().is_empty();
                        if cloud_ready && !uid.is_empty() {
                            self.cloud_delete_prompt = Some((uid, name));
                        }
                    }
                    Err(msg) => {
                        self.status_line = format!("刪除失敗：{msg}");
                        self.push_people_log(format!("✗ 刪除失敗：{msg}"));
                    }
                }
                Task::none()
            }
            Message::CloudDeleteConfirm => {
                let Some((uid, name)) = self.cloud_delete_prompt.take() else {
                    return Task::none();
                };
                let cfg = crate::config::CloudConfig {
                    endpoint_url: Some(self.edit_cloud_endpoint.trim().to_string()),
                    api_key: Some(self.edit_cloud_api_key.trim().to_string()),
                    agent_id: self.edit_cloud_agent_id.trim().to_string(),
                    timeout_secs: 60,
                    ..Default::default()
                };
                self.people_busy = true;
                let label = if name.is_empty() { "無姓名".to_string() } else { name.clone() };
                self.status_line = format!("正在從雲端名冊刪除「{label}」…");
                Task::perform(
                    async move { crate::cloud::delete_person(&cfg, &uid).await },
                    Message::CloudDeleteDone,
                )
            }
            Message::CloudDeleteDismiss => {
                self.cloud_delete_prompt = None;
                self.status_line = "只刪除本機卡鐘，雲端名冊未變更".to_string();
                self.push_people_log("只刪除本機（未刪雲端名冊）".to_string());
                Task::none()
            }
            Message::CloudDeleteDone(res) => {
                self.people_busy = false;
                match res {
                    Ok(()) => {
                        self.status_line = "已同步從雲端名冊刪除".to_string();
                        self.push_people_log("✓ 已從雲端名冊刪除".to_string());
                    }
                    Err(msg) => {
                        self.status_line = format!("本機已刪除，但雲端刪除失敗：{msg}");
                        self.push_people_log(format!("✗ 雲端刪除失敗：{msg}"));
                    }
                }
                Task::none()
            }
            Message::RefreshPeople => {
                let ip = self.edit_punch_clock_ip.trim().to_string();
                if ip.is_empty() {
                    self.status_line = "錯誤：請先在「設定」填寫卡鐘 IP".to_string();
                    return Task::none();
                }
                let port = self.edit_port.trim().parse().unwrap_or(1621);
                self.people_busy = true;
                self.status_line = format!("正在從卡鐘回讀已註冊人員（{ip}:{port}）…");
                let sync_tx = self.clock_sync_tx.clone();
                Task::perform(
                    async move {
                        Self::read_people_with_faces_via_worker(
                            &sync_tx, &ip, port, 1, 0x3FFF,
                        )
                        .await
                    },
                    Message::PeopleLoaded,
                )
            }
            Message::PeopleLoaded(res) => {
                self.people_busy = false;
                match res {
                    Ok(users) => {
                        let n = users.len();
                        self.known_users = users;
                        self.row_delete = None;
                        self.status_line = format!("已載入 {n} 位已註冊人員");
                    }
                    Err(msg) => {
                        self.status_line = format!("讀取已註冊人員失敗：{msg}");
                    }
                }
                Task::none()
            }
            Message::LoadUser(i) => {
                if let Some((u, _)) = self.known_users.get(i).cloned() {
                    self.edit_card = u.uid_hex.clone();
                    self.edit_name = u.name.clone().unwrap_or_default();
                    self.edit_addr = u.addr.to_string();
                    self.access_mode = u.mode;
                    self.status_line = format!("已載入位址 {}，修改後按「更新」", u.addr);
                    self.editing = Some(u);
                    self.delete_armed = false;
                    self.row_delete = None;
                    self.pending_confirm = None;
                }
                Task::none()
            }
            Message::LoadByAddr => {
                let ip = self.edit_punch_clock_ip.trim().to_string();
                if ip.is_empty() {
                    self.status_line = "錯誤：請先在「設定」填寫卡鐘 IP".to_string();
                    return Task::none();
                }
                let addr = match parse_upload_addr(&self.edit_addr) {
                    Ok(a) => a,
                    Err(msg) => {
                        self.status_line = msg;
                        return Task::none();
                    }
                };
                let port = self.edit_port.trim().parse().unwrap_or(1621);
                self.people_busy = true;
                self.status_line = format!("正在讀取位址 {addr} 人員與人臉 …");
                let sync_tx = self.clock_sync_tx.clone();
                Task::perform(
                    async move {
                        let users = Self::read_people_with_faces_via_worker(
                            &sync_tx, &ip, port, addr, addr,
                        )
                        .await?;
                        Ok((addr, users.into_iter().next()))
                    },
                    Message::LoadByAddrDone,
                )
            }
            Message::LoadByAddrDone(res) => {
                self.people_busy = false;
                match res {
                    Ok((addr, Some((u, has_face)))) => {
                        if let Some(slot) =
                            self.known_users.iter_mut().find(|(x, _)| x.addr == addr)
                        {
                            *slot = (u.clone(), has_face);
                        } else {
                            self.known_users.push((u.clone(), has_face));
                            self.known_users.sort_by_key(|(x, _)| x.addr);
                        }
                        self.edit_card = u.uid_hex.clone();
                        self.edit_name = u.name.clone().unwrap_or_default();
                        self.edit_addr = u.addr.to_string();
                        self.access_mode = u.mode;
                        self.status_line = format!("已載入位址 {}，修改後按「更新」", u.addr);
                        self.editing = Some(u);
                        self.delete_armed = false;
                        self.row_delete = None;
                        self.pending_confirm = None;
                    }
                    Ok((addr, None)) => {
                        self.status_line = format!("位址 {addr} 沒有人員");
                        self.push_people_log(format!("✗ 位址 {addr} 沒有人員"));
                    }
                    Err(msg) => {
                        self.status_line = format!("讀取位址失敗：{msg}");
                        self.push_people_log(format!("✗ 讀取位址失敗：{msg}"));
                    }
                }
                Task::none()
            }
            Message::NewPerson => {
                self.editing = None;
                self.delete_armed = false;
                self.row_delete = None;
                self.pending_confirm = None;
                self.edit_card.clear();
                self.edit_name.clear();
                self.edit_addr.clear();
                self.access_mode = punch_writer::AccessMode::Card;
                self.status_line = "新增模式".to_string();
                Task::none()
            }
            Message::ImportCsv => Task::perform(
                async move {
                    let file = rfd::AsyncFileDialog::new()
                        .set_title("選擇批次匯入 CSV（一行一人）")
                        .add_filter("CSV / 文字檔", &["csv", "txt"])
                        .pick_file()
                        .await;
                    file.map(|f| f.path().to_path_buf())
                },
                Message::ImportFileChosen,
            ),
            Message::ImportFileChosen(Some(path)) => {
                let ip = self.edit_punch_clock_ip.trim().to_string();
                let port = self.edit_port.trim().parse().unwrap_or(1621);
                self.people_busy = true;
                self.status_line = format!("正在經由同步引擎讀取 {path:?} 並批次新增 …");
                let sync_tx = self.clock_sync_tx.clone();
                Task::perform(
                    async move {
                        let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                        let entries = punch_writer::parse_csv(&bytes)?;
                        let users = Self::read_via_worker(&sync_tx, &ip, port).await?;
                        let (kept, skipped) =
                            punch_writer::filter_new_entries(entries, &users);
                        let outcomes =
                            Self::write_via_worker(&sync_tx, &ip, port, kept).await?;
                        Ok((outcomes, skipped))
                    },
                    Message::ImportDone,
                )
            }
            Message::ImportFileChosen(None) => {
                self.status_line = "已取消匯入".to_string();
                Task::none()
            }
            Message::ImportDone(res) => {
                self.people_busy = false;
                let added = match &res {
                    Ok((outcomes, _)) => outcomes.clone(),
                    Err(_) => Vec::new(),
                };
                match res {
                    Ok((outcomes, skipped)) => {
                        for s in &skipped {
                            self.push_people_log(format!("略過：{s}"));
                        }
                        self.apply_write_results(Ok(outcomes));
                    }
                    Err(e) => self.apply_write_results(Err(e)),
                }
                self.upload_added(&added)
            }
            Message::ExportUsers => {
                let ip = self.edit_punch_clock_ip.trim().to_string();
                if ip.is_empty() {
                    self.status_line = "錯誤：請先在「設定」填寫卡鐘 IP".to_string();
                    self.push_people_log("✗ 匯出失敗：尚未填寫卡鐘 IP".to_string());
                    return Task::none();
                }
                let port = self.edit_port.trim().parse().unwrap_or(1621);
                self.people_busy = true;
                self.status_line = format!("正在從卡鐘回讀已註冊人員（{ip}:{port}）…");
                let sync_tx = self.clock_sync_tx.clone();
                Task::perform(
                    async move { Self::read_via_worker(&sync_tx, &ip, port).await },
                    Message::ExportUsersResult,
                )
            }
            Message::ExportUsersResult(Ok(users)) => {
                if users.is_empty() {
                    self.people_busy = false;
                    self.status_line = "卡鐘中沒有已註冊人員".to_string();
                    self.push_people_log("✓ 已回讀：卡鐘內沒有已註冊人員".to_string());
                    return Task::none();
                }
                self.pending_export = users;
                // 讀取已完成：先關掉 Loading 遮罩再跳存檔視窗，避免遮罩停在舊進度。
                self.people_busy = false;
                crate::progress::clear();
                self.status_line = format!(
                    "讀取完成 {} 人，請選擇存檔位置…",
                    self.pending_export.len()
                );
                Task::perform(
                    async move {
                        rfd::AsyncFileDialog::new()
                            .set_title("匯出已註冊人員 CSV")
                            .set_file_name("cardclock_users.csv")
                            .add_filter("CSV", &["csv"])
                            .save_file()
                            .await
                            .map(|f| f.path().to_path_buf())
                    },
                    Message::ExportPathChosen,
                )
            }
            Message::ExportUsersResult(Err(msg)) => {
                self.people_busy = false;
                let line = format!("✗ 匯出失敗：{msg}");
                self.status_line = line.clone();
                self.push_people_log(line);
                Task::none()
            }
            Message::ExportPathChosen(Some(path)) => {
                let users = std::mem::take(&mut self.pending_export);
                let n = users.len();
                Task::perform(
                    async move {
                        std::fs::write(&path, punch_writer::users_csv(&users))
                            .map(|_| (path.clone(), n))
                            .map_err(|e| format!("寫入 {path:?} 失敗：{e}"))
                    },
                    Message::ExportDone,
                )
            }
            Message::ExportPathChosen(None) => {
                self.people_busy = false;
                self.status_line = "已取消匯出".to_string();
                Task::none()
            }
            Message::ExportDone(Ok((path, n))) => {
                self.people_busy = false;
                self.status_line = format!("已匯出 {n} 人到 {path:?}");
                self.push_people_log(format!("✓ 已匯出 {n} 人到 {path:?}"));
                Task::none()
            }
            Message::ExportDone(Err(msg)) => {
                self.people_busy = false;
                let line = format!("✗ 匯出失敗：{msg}");
                self.status_line = line.clone();
                self.push_people_log(line);
                Task::none()
            }
            Message::CollectDiag => {
                match self.write_diag() {
                    Ok(path) => {
                        self.status_line = format!("已收集診斷：{}", path.display());
                        self.push_people_log(format!("✓ 診斷檔：{}", path.display()));
                    }
                    Err(e) => {
                        self.status_line = format!("收集診斷失敗：{e}");
                        self.push_people_log(format!("✗ 收集診斷失敗：{e}"));
                    }
                }
                Task::none()
            }
            Message::RefreshNames => {
                self.names_requested = true;
                if self.edit_punch_clock_ip.trim().is_empty() {
                    self.status_line = "錯誤：請先在「設定」填寫卡鐘 IP".to_string();
                    return Task::none();
                }
                self.status_line = "正在從卡鐘回讀姓名…".to_string();
                self.refresh_names_task()
            }
            Message::NamesLoaded(Ok(users)) => {
                self.names = users
                    .into_iter()
                    .filter_map(|u| u.name.map(|n| (u.uid_hex, n)))
                    .collect();
                self.refresh_recent_text();
                self.status_line = format!("已載入 {} 個姓名", self.names.len());
                Task::none()
            }
            Message::NamesLoaded(Err(msg)) => {
                self.status_line = format!("姓名回讀失敗（不影響打卡）：{msg}");
                Task::none()
            }
        }
    }

    /// tray 選單指令 → 視窗動作
    fn handle_tray(&mut self, cmd: tray::TrayCmd) -> Task<Message> {
        match cmd {
            tray::TrayCmd::Show => match self.window_id {
                Some(id) => {
                    self.status_line = "已顯示主視窗。".to_string();
                    window::set_mode(id, window::Mode::Windowed)
                        .chain(window::gain_focus(id))
                }
                None => Task::none(),
            },
            tray::TrayCmd::Quit => {
                // 直接終結行程：iced 在 `exit_on_close_request(false)` 下
                // `window::close` 不會結束 run loop，整個程序會留在背景，
                // 屆時重啟會被單一實例鎖擋住。`process::exit` 會立即釋放
                // 所有資源（含 16x1/1621 連線與單一實例鎖）。
                info!("user requested quit via tray menu");
                std::process::exit(0);
            }
        }
    }

    /// 把一次寫入的結果推到紀錄清單與狀態列
    fn apply_write_results(&mut self, res: Result<Vec<punch_writer::WriteOutcome>, String>) {
        match res {
            Ok(outcomes) => {
                let mut ok = 0usize;
                let mut fail = 0usize;
                let mut lines = Vec::new();
                for o in &outcomes {
                    if o.ok {
                        ok += 1;
                    } else {
                        fail += 1;
                    }
                    let name = o.name.as_deref().unwrap_or("（無姓名）");
                    lines.push(if o.ok {
                        format!("位址 {}  UID {}  {}  ✓ 成功", o.addr, o.uid_hex, name)
                    } else {
                        format!("位址 {}  UID {}  {}  ✗ 失敗：{}", o.addr, o.uid_hex, name, o.detail)
                    });
                }
                for line in lines {
                    self.push_people_log(line);
                }
                self.status_line = format!("寫入完成：成功 {ok} 筆 / 失敗 {fail} 筆");
            }
            Err(msg) => {
                self.status_line = format!("寫入失敗：{msg}");
                self.push_people_log(format!("✗ 寫入失敗：{msg}"));
            }
        }
    }

    fn push_people_log(&mut self, line: String) {
        self.people_log.insert(0, line);
        self.people_log.truncate(300);
    }

    /// 收集診斷成 `logs/diag_<時間>.txt`：設定摘要（金鑰遮蔽）＋寫入紀錄＋人臉同步 log。
    fn write_diag(&self) -> Result<PathBuf, String> {
        let dir = punch_writer::logs_dir();
        std::fs::create_dir_all(&dir).map_err(|e| format!("建立 {:?} 失敗：{e}", dir))?;
        let mask = |k: &str| {
            if k.trim().is_empty() {
                "（未設定）".to_string()
            } else {
                "****".to_string()
            }
        };
        let mut s = String::new();
        s.push_str(&format!(
            "時間: {}\n",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
        ));
        s.push_str(&format!("版本: {}\n", current_version()));
        s.push_str(&format!(
            "卡鐘: {}:{}\n",
            self.edit_punch_clock_ip.trim(),
            self.edit_port.trim()
        ));
        s.push_str(&format!("教室: {}\n", self.edit_classroom.trim()));
        s.push_str(&format!("雲端 Endpoint: {}\n", self.edit_cloud_endpoint.trim()));
        s.push_str(&format!("Agent ID: {}\n", self.edit_cloud_agent_id.trim()));
        s.push_str(&format!("雲端 API Key: {}\n", mask(&self.edit_cloud_api_key)));
        s.push_str(&format!("GCP Endpoint: {}\n", self.edit_endpoint.trim()));
        s.push_str(&format!("GCP API Key: {}\n", mask(&self.edit_api_key)));
        s.push_str("--- 寫入紀錄（最近 50 筆）---\n");
        for line in self.people_log.iter().take(50) {
            s.push_str(line);
            s.push('\n');
        }
        s.push_str("--- face.log（最近 500 行）---\n");
        match std::fs::read_to_string(dir.join("face.log")) {
            Ok(text) => {
                let lines: Vec<&str> = text.lines().collect();
                for l in &lines[lines.len().saturating_sub(500)..] {
                    s.push_str(l);
                    s.push('\n');
                }
            }
            Err(_) => s.push_str("（尚無 face.log）\n"),
        }
        let path = dir.join(format!(
            "diag_{}.txt",
            chrono::Local::now().format("%Y%m%d_%H%M%S")
        ));
        std::fs::write(&path, s).map_err(|e| format!("寫入 {:?} 失敗：{e}", path))?;
        Ok(path)
    }

    /// 以最新的 `last_events` 重建「最近刷卡」唯讀文字區內容。
    fn refresh_recent_text(&mut self) {
        let joined = self
            .last_events
            .iter()
            .map(|(time, uid, event, ip)| {
                format_event(self.names.get(uid).map(String::as_str), time, uid, event, ip)
            })
            .collect::<Vec<_>>()
            .join("\n");
        self.recent_text = text_editor::Content::with_text(&joined);
    }

    /// 從卡鐘回讀姓名（透過 clock-sync worker 先釋放 session）。
    fn refresh_names_task(&self) -> Task<Message> {
        let ip = self.edit_punch_clock_ip.trim().to_string();
        if ip.is_empty() {
            return Task::none();
        }
        let port = self.edit_port.trim().parse().unwrap_or(1621);
        let sync_tx = self.clock_sync_tx.clone();
        Task::perform(
            async move { Self::read_via_worker(&sync_tx, &ip, port).await },
            Message::NamesLoaded,
        )
    }

    /// 把人員寫入委託給 clock-sync worker：worker 先釋放自己的 1621 session 再執行，
/// 避免撞上 SOYAL 控制器「僅接受單一 master 連線」的規則（否則寫入連線會被即時斷開）。
async fn write_via_worker(
    sync_tx: &tokio::sync::mpsc::UnboundedSender<crate::ua::ClockSyncCmd>,
    ip: &str,
    port: u16,
    entries: Vec<punch_writer::PersonEntry>,
) -> Result<Vec<punch_writer::WriteOutcome>, String> {
    let (reply, rx) = tokio::sync::oneshot::channel();
    sync_tx
        .send(crate::ua::ClockSyncCmd::WritePeople {
            ip: ip.to_string(),
            port,
            entries,
            reply,
        })
        .map_err(|_| "同步 worker 已結束".to_string())?;
    tokio::time::timeout(Duration::from_secs(300), rx)
        .await
        .map_err(|_| "等待卡鐘寫入回應逾時（300 秒）".to_string())?
        .map_err(|_| "同步 worker 未回應寫入結果".to_string())?
}

/// 重開卡鐘委託給 clock-sync worker（先釋放 session）。
async fn reboot_via_worker(
    sync_tx: &tokio::sync::mpsc::UnboundedSender<crate::ua::ClockSyncCmd>,
    ip: &str,
    port: u16,
) -> Result<String, String> {
    let (reply, rx) = tokio::sync::oneshot::channel();
    sync_tx
        .send(crate::ua::ClockSyncCmd::Reboot {
            ip: ip.to_string(),
            port,
            reply,
        })
        .map_err(|_| "同步 worker 已結束".to_string())?;
    tokio::time::timeout(Duration::from_secs(30), rx)
        .await
        .map_err(|_| "等待卡鐘重開機回應逾時（30 秒）".to_string())?
        .map_err(|_| "同步 worker 未回應".to_string())?
}

/// 雲端上傳／下載委託給 clock-sync worker（先釋放 session）。
async fn cloud_via_worker(
    sync_tx: &tokio::sync::mpsc::UnboundedSender<crate::ua::ClockSyncCmd>,
    ip: String,
    port: u16,
    cfg: crate::config::CloudConfig,
    classroom: String,
    sync: bool,
    addr: Option<u16>,
) -> Result<String, String> {
    let (reply, rx) = tokio::sync::oneshot::channel();
    sync_tx
        .send(crate::ua::ClockSyncCmd::CloudRun {
            ip,
            port,
            cfg,
            classroom,
            sync,
            addr,
            reply,
        })
        .map_err(|_| "同步 worker 已結束".to_string())?;
    tokio::time::timeout(Duration::from_secs(3600), rx)
        .await
        .map_err(|_| "雲端操作逾時（3600 秒）".to_string())?
        .map_err(|_| "同步 worker 未回應".to_string())?
}

/// 把刪除委託給 clock-sync worker（先釋放 session，避免撞單一 master 規則）。
async fn delete_via_worker(
    sync_tx: &tokio::sync::mpsc::UnboundedSender<crate::ua::ClockSyncCmd>,
    ip: &str,
    port: u16,
    addr: u16,
) -> Result<String, String> {
    let (reply, rx) = tokio::sync::oneshot::channel();
    sync_tx
        .send(crate::ua::ClockSyncCmd::DeleteUser {
            ip: ip.to_string(),
            port,
            addr,
            reply,
        })
        .map_err(|_| "同步 worker 已結束".to_string())?;
    tokio::time::timeout(Duration::from_secs(60), rx)
        .await
        .map_err(|_| "等待卡鐘刪除回應逾時（60 秒）".to_string())?
        .map_err(|_| "同步 worker 未回應刪除結果".to_string())?
}

/// 回讀人員＋人臉存在與否（先釋放 session）。
async fn read_people_with_faces_via_worker(
    sync_tx: &tokio::sync::mpsc::UnboundedSender<crate::ua::ClockSyncCmd>,
    ip: &str,
    port: u16,
    start: u16,
    end: u16,
) -> Result<Vec<(punch_writer::ReadUser, bool)>, String> {
    let (reply, rx) = tokio::sync::oneshot::channel();
    sync_tx
        .send(crate::ua::ClockSyncCmd::ReadPeopleWithFaces {
            ip: ip.to_string(),
            port,
            start,
            end,
            reply,
        })
        .map_err(|_| "同步 worker 已結束".to_string())?;
    tokio::time::timeout(Duration::from_secs(7200), rx)
        .await
        .map_err(|_| "等待人員／人臉回讀逾時（7200 秒）".to_string())?
        .map_err(|_| "同步 worker 未回應".to_string())?
}

/// 把全範圍回讀委託給 clock-sync worker（同樣先釋放 session，避免撞單一 master 規則）。
async fn read_via_worker(
    sync_tx: &tokio::sync::mpsc::UnboundedSender<crate::ua::ClockSyncCmd>,
    ip: &str,
    port: u16,
) -> Result<Vec<punch_writer::ReadUser>, String> {
    let (reply, rx) = tokio::sync::oneshot::channel();
    sync_tx
        .send(crate::ua::ClockSyncCmd::ReadUsers {
            ip: ip.to_string(),
            port,
            start: 1,
            // 12H/15H 讀滿回報人數即停，範圍上限對應容量模式 16384（位址 16383）。
            end: 0x3FFF,
            reply,
        })
        .map_err(|_| "同步 worker 已結束".to_string())?;
    tokio::time::timeout(Duration::from_secs(1800), rx)
        .await
        .map_err(|_| "等待卡鐘回讀逾時（1800 秒）".to_string())?
        .map_err(|_| "同步 worker 未回應回讀結果".to_string())?
}

/// 位址欄 → `None`(留空=自動) 或合法的 `Some(addr)`
    fn addr_from_edit(&self) -> Result<Option<u16>, String> {
        let s = self.edit_addr.trim();
        if s.is_empty() {
            return Ok(None);
        }
        match s.parse::<u16>() {
            Ok(a) => Ok(Some(a)),
            Err(_) => Err(format!("錯誤：人員位址需為 1~65535 的數字，收到 {s:?}")),
        }
    }

    fn cloud_target(&self) -> Result<(String, u16, crate::config::CloudConfig, String), String> {
        let ip = self.edit_punch_clock_ip.trim().to_string();
        if ip.is_empty() {
            return Err("錯誤：請先在「設定」填寫卡鐘 IP".to_string());
        }
        let port = self.edit_port.trim().parse().unwrap_or(1621);
        let endpoint = self.edit_cloud_endpoint.trim().to_string();
        let key = self.edit_cloud_api_key.trim().to_string();
        let agent_id = self.edit_cloud_agent_id.trim().to_string();
        if endpoint.is_empty() || key.is_empty() || agent_id.is_empty() {
            return Err(
                "錯誤：請先在「設定」填寫卡鐘服務 Endpoint／API Key／Agent ID".to_string(),
            );
        }
        let cfg = crate::config::CloudConfig {
            endpoint_url: Some(endpoint),
            api_key: Some(key),
            agent_id,
            timeout_secs: 300,
            ..Default::default()
        };
        Ok((ip, port, cfg, self.edit_classroom.trim().to_string()))
    }

    fn start_cloud(&mut self, download: bool) -> Task<Message> {
        if self.people_busy {
            return Task::none();
        }
        let (ip, port, cfg, classroom) = match self.cloud_target() {
            Ok(v) => v,
            Err(e) => {
                self.status_line = e;
                return Task::none();
            }
        };
        self.people_busy = true;
        self.status_line = if download {
            "正在下載雲端名冊並寫入卡鐘…".to_string()
        } else {
            "正在上傳卡鐘人員與人臉（以本機為準）…".to_string()
        };
        let sync_tx = self.clock_sync_tx.clone();
        Task::perform(
            async move {
                Self::cloud_via_worker(&sync_tx, ip, port, cfg, classroom, download, None)
                    .await
            },
            Message::CloudDone,
        )
    }

    /// 單人上傳前先讀該位址人員與是否有人臉，再跳確認彈窗。
    fn start_check_upload_person(&mut self, addr: u16) -> Task<Message> {
        if self.people_busy {
            return Task::none();
        }
        let ip = self.edit_punch_clock_ip.trim().to_string();
        if ip.is_empty() {
            self.status_line = "錯誤：請先在「設定」填寫卡鐘 IP".to_string();
            return Task::none();
        }
        let port = self.edit_port.trim().parse().unwrap_or(1621);
        self.people_busy = true;
        self.face_upload_prompt = None;
        self.status_line = format!("正在讀取位址 {addr} 的人員與人臉 …");
        let sync_tx = self.clock_sync_tx.clone();
        Task::perform(
            async move {
                Self::read_people_with_faces_via_worker(&sync_tx, &ip, port, addr, addr)
                    .await
            },
            move |res| Message::UploadCheckDone(addr, res),
        )
    }

    /// 只讀取指定位址的人員＋人臉，上傳雲端（一律以卡鐘為準）。
    fn start_upload_person(&mut self, addr: u16) -> Task<Message> {
        if self.people_busy {
            return Task::none();
        }
        let (ip, port, cfg, classroom) = match self.cloud_target() {
            Ok(v) => v,
            Err(e) => {
                self.status_line = e;
                return Task::none();
            }
        };
        self.people_busy = true;
        self.status_line = format!("正在讀取位址 {addr} 的人員與人臉並上傳雲端 …");
        let sync_tx = self.clock_sync_tx.clone();
        Task::perform(
            async move {
                Self::cloud_via_worker(
                    &sync_tx,
                    ip,
                    port,
                    cfg,
                    classroom,
                    false,
                    Some(addr),
                )
                .await
            },
            Message::FaceUploaded,
        )
    }

    /// 新增成功後把該筆人員以 force=true 上傳雲端。空姓名略過（force 會把雲端姓名清成空字串）。
    fn upload_added(&mut self, outcomes: &[punch_writer::WriteOutcome]) -> Task<Message> {
        let people = added_people(outcomes);
        if people.is_empty() {
            if outcomes.iter().any(|o| o.ok) {
                self.push_people_log("未填姓名，略過雲端上傳".to_string());
            }
            return Task::none();
        }
        let endpoint = self.edit_cloud_endpoint.trim().to_string();
        let key = self.edit_cloud_api_key.trim().to_string();
        let agent_id = self.edit_cloud_agent_id.trim().to_string();
        if endpoint.is_empty() || key.is_empty() || agent_id.is_empty() {
            self.push_people_log("未設定雲端 Endpoint／API Key／Agent ID，略過上傳".to_string());
            return Task::none();
        }
        let cfg = crate::config::CloudConfig {
            endpoint_url: Some(endpoint),
            api_key: Some(key),
            agent_id,
            timeout_secs: 60,
            ..Default::default()
        };
        let classroom = self.edit_classroom.trim().to_string();
        self.push_people_log(format!("正在上傳 {} 人至雲端 …", people.len()));
        Task::perform(
            async move {
                let results = crate::cloud::upload(&cfg, &classroom, &people).await?;
                let count = |s: &str| results.iter().filter(|r| r.status == s).count();
                Ok::<String, String>(format!(
                    "雲端上傳：新增 {}、更新 {}、未變更 {}",
                    count("created"),
                    count("updated"),
                    count("unchanged")
                ))
            },
            Message::PersonUploaded,
        )
    }

    fn subscription(&self) -> Subscription<Message> {
        let tick = iced::time::every(Duration::from_millis(300)).map(|_| Message::Tick);
        let win_events = window::events().map(|(id, ev)| Message::WindowEvent((id, ev)));
        Subscription::batch([tick, win_events])
    }

    fn view(&self) -> UiElement<'_> {
        let clock_online = self.clock_online
            || self
                .active_devices
                .lock()
                .map(|m| !m.is_empty())
                .unwrap_or(false);
        let status_dot = text("●").size(14).color(if clock_online {
            theme::STATUS_OK
        } else {
            theme::STATUS_WARN
        });

        let header = row![
            column![
                row![text("打卡機中轉程式").size(22), status_dot]
                    .spacing(8)
                    .align_y(Alignment::Center),
                text("卡鐘 → GCP / 人資同步")
                    .size(12)
                    .color(theme::TEXT_SECONDARY),
            ]
            .spacing(2),
            text("關閉視窗＝收進工作匣")
                .size(12)
                .color(theme::TEXT_MUTED),
            text("").width(Length::Fill),
            text(current_version())
                .size(12)
                .color(theme::TEXT_SECONDARY),
            self.danger_button(
                if self.reboot_armed {
                    "確認重開機"
                } else {
                    "卡鐘重開機"
                },
                Message::RebootClock,
            ),
        ]
        .align_y(Alignment::Center)
        .spacing(14);

        let tab_bar = row![
            self.tab_button("監控", Tab::Monitor),
            self.tab_button("人員管理", Tab::People),
            self.tab_button("設定", Tab::Settings),
        ]
        .spacing(6);

        let content = match self.tab {
            Tab::Monitor => self.monitor_view(),
            Tab::People => self.people_view(),
            Tab::Settings => self.settings_view(),
        };

        let base: UiElement<'_> = container(
            column![header, tab_bar, content]
                .spacing(12)
                .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(16)
        .style(styles::app_root)
        .into();

        if self.people_busy {
            stack([base, opaque(self.busy_overlay())]).into()
        } else if let Some(prompt) = &self.face_upload_prompt {
            stack([base, opaque(self.face_prompt_overlay(prompt))]).into()
        } else {
            base
        }
    }

    /// 單人人臉上傳的確認彈窗遮罩。
    fn face_prompt_overlay(&self, prompt: &FaceUploadPrompt) -> UiElement<'_> {
        let (message, confirm_label, confirm_msg) = match prompt {
            FaceUploadPrompt::Confirm { addr, name } => (
                format!("確定要上傳「{name}」（位址 {addr}）的臉部特徵到雲端嗎？"),
                "確定",
                Message::FacePromptConfirm,
            ),
            FaceUploadPrompt::NoFace { addr, name } => (
                format!("「{name}」（位址 {addr}）沒有註冊臉部特徵，是否重新存取？"),
                "重新存取",
                Message::FacePromptRetry,
            ),
        };
        let card = container(
            column![
                text(message).size(17),
                row![
                    button(text("取消").size(13))
                        .padding([8, 14])
                        .style(styles::secondary)
                        .on_press(Message::FacePromptCancel),
                    button(text(confirm_label).size(13))
                        .padding([8, 14])
                        .style(styles::primary)
                        .on_press(confirm_msg),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            ]
            .spacing(16)
            .align_x(Alignment::Center),
        )
        .padding(24)
        .max_width(560.0)
        .style(styles::modal);

        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .style(styles::scrim)
            .into()
    }

    /// 卡鐘操作中的遮罩：擋住所有點擊，顯示目前進度。
    fn busy_overlay(&self) -> UiElement<'_> {
        let card = container(
            column![
                text("Loading...").size(26),
                text(&self.status_line).size(14),
            ]
            .spacing(10)
            .align_x(Alignment::Center),
        )
        .padding(24)
        .max_width(560.0)
        .style(styles::modal);

        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .style(styles::scrim)
            .into()
    }

    fn tab_button(&self, label: &'static str, tab: Tab) -> UiElement<'_> {
        let selected = self.tab == tab;
        button(text(label).size(14))
            .padding([8, 16])
            .style(styles::tab(selected))
            .on_press(Message::TabSelected(tab))
            .into()
    }

    /// 人員管理頁的次要按鈕：處理中時不綁 on_press，自動變灰。
    fn action_button_with(
        &self,
        label: &'static str,
        msg: Message,
        style: fn(&Theme, button::Status) -> button::Style,
    ) -> UiElement<'_> {
        let btn = button(text(label).size(13))
            .padding([8, 14])
            .style(style);
        if self.people_busy {
            btn.into()
        } else {
            btn.on_press(msg).into()
        }
    }

    fn action_button(&self, label: &'static str, msg: Message) -> UiElement<'_> {
        self.action_button_with(label, msg, styles::secondary)
    }

    fn primary_button(&self, label: &'static str, msg: Message) -> UiElement<'_> {
        self.action_button_with(label, msg, styles::primary)
    }

    fn danger_button(&self, label: &'static str, msg: Message) -> UiElement<'_> {
        self.action_button_with(label, msg, styles::danger)
    }

    /// 刪除鈕：雲端刪除提示未回答前停用，避免下一次刪除把提示清掉。
    fn delete_button(&self, label: &'static str, msg: Message) -> UiElement<'_> {
        if self.cloud_delete_prompt.is_some() {
            button(text(label).size(13))
                .padding([8, 14])
                .style(styles::danger)
                .into()
        } else {
            self.danger_button(label, msg)
        }
    }

    fn disabled_button(
        &self,
        label: &'static str,
        style: fn(&Theme, button::Status) -> button::Style,
    ) -> UiElement<'_> {
        button(text(label).size(13))
            .padding([8, 14])
            .style(style)
            .into()
    }

    /// 監控頁：KPI 指標列 + 左欄系統與通道 + 右欄即時紀錄。
    fn monitor_view(&self) -> UiElement<'_> {
        let connected = self.clock_online
            || self
                .active_devices
                .lock()
                .map(|m| !m.is_empty())
                .unwrap_or(false);

        let local_ips = if self.local_ips.is_empty() {
            "（無）".to_string()
        } else {
            self.local_ips.join("、")
        };

        let connected_text = {
            let mut parts: Vec<String> = Vec::new();
            if self.clock_online && !self.clock_ip.is_empty() {
                parts.push(format!("{}（RTC 輪詢）", self.clock_ip));
            }
            if let Ok(set) = self
                .active_devices
                .lock()
                .map(|m| m.keys().cloned().collect::<Vec<_>>())
            {
                for ip in set {
                    parts.push(format!("{ip}（訊息埠）"));
                }
            }
            if parts.is_empty() {
                "（目前無卡鐘連線）".to_string()
            } else {
                parts.join(", ")
            }
        };

        let delivery_line = |label: &'static str| match self.delivery_status.get(label) {
            Some((true, d)) => format!("{label} 送達成功：{d}"),
            Some((false, d)) => format!("{label} 送達失敗：{d}"),
            None => format!("{label}：尚未送出任何事件"),
        };
        let channel = |label: &'static str| -> (String, iced::Color) {
            match self.delivery_status.get(label) {
                Some((true, _)) => ("傳送正常".to_string(), theme::STATUS_OK),
                Some((false, _)) => ("傳送失敗".to_string(), theme::STATUS_ERR),
                None => ("尚未送出".to_string(), theme::TEXT_MUTED),
            }
        };
        let (gcp_text, gcp_color) = channel("GCP");
        let (hr_text, hr_color) = channel("人資");
        let (clock_text, clock_color) = if connected {
            ("已連線".to_string(), theme::STATUS_OK)
        } else {
            ("離線".to_string(), theme::STATUS_WARN)
        };
        let last_punch = self
            .last_events
            .first()
            .map(|(time, ..)| time.clone())
            .unwrap_or_else(|| "尚無".to_string());
        let last_color = if self.last_events.is_empty() {
            theme::TEXT_MUTED
        } else {
            theme::TEXT_PRIMARY
        };

        let kpi = |label: &'static str,
                   value: String,
                   value_size: u32,
                   color: iced::Color|
         -> UiElement<'static> {
            container(
                column![
                    text(label).size(12).color(theme::TEXT_SECONDARY),
                    text(value).size(value_size).color(color),
                ]
                .spacing(4),
            )
            .padding(14)
            .width(Length::Fill)
            .style(styles::card)
            .into()
        };

        let kv = |label: &'static str, value: String, color: iced::Color| -> UiElement<'static> {
            row![
                text(label)
                    .size(13)
                    .color(theme::TEXT_SECONDARY)
                    .width(Length::Fixed(110.0)),
                text(value)
                    .size(13)
                    .color(color)
                    .width(Length::Fill),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
        };

        let system_card = container(
            column![
                text("系統與通道").size(16),
                kv("目前狀態", self.status_line.clone(), theme::TEXT_PRIMARY),
                kv("本機 IPv4", local_ips, theme::TEXT_PRIMARY),
                kv("卡鐘 RTC", self.clock_rtc.clone(), theme::TEXT_PRIMARY),
                kv("監聽位址", self.listen_addr.clone(), theme::TEXT_PRIMARY),
                kv("已連線卡鐘", connected_text, theme::TEXT_PRIMARY),
                kv("GCP 通道", delivery_line("GCP"), gcp_color),
                kv("人資通道", delivery_line("人資"), hr_color),
            ]
            .spacing(10),
        )
        .padding(16)
        .width(Length::FillPortion(2))
        .height(Length::Fill)
        .style(styles::card);

        let events_card = container(
            column![
                row![
                    text("即時紀錄").size(16),
                    text("").width(Length::Fill),
                    button(text("重新整理姓名").size(13))
                        .padding([6, 12])
                        .style(styles::secondary)
                        .on_press(Message::RefreshNames),
                ]
                .align_y(Alignment::Center)
                .spacing(8),
                text("最近刷卡（可用滑鼠選取後 Ctrl+C 複製卡號，再到「人員管理」貼上新增）")
                    .size(12)
                    .color(theme::TEXT_MUTED),
                text_editor(&self.recent_text)
                    .on_action(Message::RecentAction)
                    .size(13)
                    .padding(10)
                    .height(Length::Fill)
                    .style(styles::text_editor),
            ]
            .spacing(8)
            .height(Length::Fill),
        )
        .padding(16)
        .width(Length::FillPortion(3))
        .height(Length::Fill)
        .style(styles::card);

        column![
            row![
                kpi("卡鐘連線", clock_text, 18, clock_color),
                kpi("GCP 通道", gcp_text, 18, gcp_color),
                kpi("人資通道", hr_text, 18, hr_color),
                kpi("最後刷卡", last_punch, 15, last_color),
            ]
            .spacing(12),
            row![system_card, events_card]
                .spacing(12)
                .height(Length::Fill),
        ]
        .spacing(12)
        .height(Length::Fill)
        .into()
    }

    /// 人員管理頁：上方表單／批次同步兩欄 + 下方全寬清單 + 寫入紀錄。
    fn people_view(&self) -> UiElement<'_> {
        let title = match &self.editing {
            Some(u) => format!("編輯人員（位址 {}）", u.addr),
            None => "新增人員".to_string(),
        };
        let addr_hint = if self.editing.is_some() {
            "更新時位址固定"
        } else {
            "留空＝自動找下一個空位"
        };

        let form_card = container(
            column![
                text(title).size(16),
                row![
                    text("卡號")
                        .size(13)
                        .color(theme::TEXT_SECONDARY)
                        .width(Length::Fixed(56.0)),
                    text_input("64867:29942 或 16碼HEX", &self.edit_card)
                        .on_input(Message::EditCard)
                        .padding(10)
                        .size(13)
                        .style(styles::text_input)
                        .width(Length::Fill),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                row![
                    text("姓名")
                        .size(13)
                        .color(theme::TEXT_SECONDARY)
                        .width(Length::Fixed(56.0)),
                    text_input("選填，寫入卡鐘姓名（Big5，至多 8 字）", &self.edit_name)
                        .on_input(Message::EditName)
                        .padding(10)
                        .size(13)
                        .style(styles::text_input)
                        .width(Length::Fill),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                row![
                    text("位址")
                        .size(13)
                        .color(theme::TEXT_SECONDARY)
                        .width(Length::Fixed(56.0)),
                    text_input(addr_hint, &self.edit_addr)
                        .on_input(Message::EditAddr)
                        .padding(10)
                        .size(13)
                        .style(styles::text_input)
                        .width(Length::Fill),
                    self.action_button("依位址載入", Message::LoadByAddr),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                row![
                    text("通行模式")
                        .size(13)
                        .color(theme::TEXT_SECONDARY)
                        .width(Length::Fixed(56.0)),
                    pick_list(MODE_OPTIONS, Some(self.access_mode.label()), |s| {
                        Message::AccessModeSelected(s.to_string())
                    })
                    .padding(10)
                    .text_size(13)
                    .style(styles::pick_list)
                    .menu_style(styles::menu)
                    .width(Length::Fill),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                row![
                    self.primary_button("新增人員", Message::AddPerson),
                    if self.editing.is_some() {
                        self.primary_button("更新人員", Message::UpdatePerson)
                    } else {
                        self.disabled_button("更新人員", styles::primary)
                    },
                    if self.editing.is_some() {
                        self.action_button("清除選取", Message::NewPerson)
                    } else {
                        self.disabled_button("清除選取", styles::secondary)
                    },
                    text("").width(Length::Fill),
                    if self.editing.is_some() {
                        self.delete_button(
                            if self.delete_armed {
                                "確認刪除"
                            } else {
                                "刪除人員"
                            },
                            Message::DeletePerson,
                        )
                    } else {
                        self.disabled_button("刪除人員", styles::danger)
                    },
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ]
            .spacing(10),
        )
        .padding(16)
        .width(Length::FillPortion(9))
        .style(styles::card);

        let batch_group = column![
            text("檔案批次").size(13).color(theme::TEXT_SECONDARY),
            row![
                self.action_button("匯入 CSV", Message::ImportCsv),
                self.action_button("匯出 CSV", Message::ExportUsers),
                self.action_button("重新整理清單", Message::RefreshPeople),
            ]
            .spacing(8),
            text("匯入格式：每行「卡號,姓名」（姓名可省略）；卡號為 site:card 或 16碼 HEX；支援 UTF-8 / Big5")
                .size(12)
                .color(theme::TEXT_MUTED),
        ]
        .spacing(6);

        let sync_group = column![
            text("整機同步").size(13).color(theme::TEXT_SECONDARY),
            row![
                self.action_button("上傳卡鐘 → 雲端", Message::CloudUpload),
                self.action_button_with("下載雲端 → 卡鐘", Message::CloudDownload, styles::danger),
            ]
            .spacing(8),
            text("上傳一律以本機為準（覆蓋雲端）；下載只新增／更新，不刪卡鐘多出的人")
                .size(12)
                .color(theme::TEXT_MUTED),
        ]
        .spacing(6);

        let face_group = column![
            text("單人人臉").size(13).color(theme::TEXT_SECONDARY),
            row![
                text("位址").size(13).color(theme::TEXT_SECONDARY),
                text_input("例：17", &self.edit_upload_addr)
                    .on_input(Message::EditUploadAddr)
                    .padding(10)
                    .size(13)
                    .style(styles::text_input)
                    .width(Length::Fixed(90.0)),
                self.action_button("只上傳此人（含人臉）", Message::UploadFaceOne),
                self.action_button("收集診斷", Message::CollectDiag),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            text("只讀該位址＋人臉，以本機為準覆蓋雲端")
                .size(12)
                .color(theme::TEXT_MUTED),
        ]
        .spacing(6);

        let sync_card = container(column![batch_group, sync_group, face_group].spacing(14))
            .padding(16)
            .width(Length::FillPortion(11))
            .style(styles::card);

        let header = container(
            row![
                text("#")
                    .size(12)
                    .color(theme::TEXT_SECONDARY)
                    .width(Length::Fixed(48.0)),
                text("姓名")
                    .size(12)
                    .color(theme::TEXT_SECONDARY)
                    .width(Length::Fixed(140.0)),
                text("卡號")
                    .size(12)
                    .color(theme::TEXT_SECONDARY)
                    .width(Length::Fixed(190.0)),
                text("通行模式")
                    .size(12)
                    .color(theme::TEXT_SECONDARY)
                    .width(Length::Fixed(110.0)),
                text("人臉狀態")
                    .size(12)
                    .color(theme::TEXT_SECONDARY)
                    .width(Length::Fixed(96.0)),
                text("操作")
                    .size(12)
                    .color(theme::TEXT_SECONDARY)
                    .width(Length::Fill),
            ]
            .spacing(8),
        )
        .padding([8, 10])
        .width(Length::Fill)
        .style(styles::table_header);

        let rows = self.known_users.iter().enumerate().fold(
            column![].spacing(2),
            |col, (i, (u, has_face))| {
                col.push(
                    container(
                        row![
                            text(format!("{:>4}", u.addr))
                                .size(13)
                                .width(Length::Fixed(48.0)),
                            text(u.name.as_deref().unwrap_or("－"))
                                .size(13)
                                .width(Length::Fixed(140.0)),
                            text(u.uid_hex.as_str())
                                .size(13)
                                .width(Length::Fixed(190.0)),
                            text(u.mode.label())
                                .size(12)
                                .color(theme::TEXT_SECONDARY)
                                .width(Length::Fixed(110.0)),
                            text(if *has_face { "Face=true" } else { "Face=false" })
                                .size(12)
                                .color(if *has_face {
                                    theme::STATUS_OK
                                } else {
                                    theme::TEXT_MUTED
                                })
                                .width(Length::Fixed(96.0)),
                            row![
                                self.action_button("編輯", Message::LoadUser(i)),
                                self.delete_button(
                                    if self.row_delete == Some(u.addr) {
                                        "確認刪除"
                                    } else {
                                        "刪除"
                                    },
                                    Message::DeleteRow(u.addr),
                                ),
                            ]
                            .spacing(6)
                            .width(Length::Fill),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                    )
                    .padding([6, 10])
                    .width(Length::Fill),
                )
            },
        );

        let list_body: UiElement<'_> = if self.known_users.is_empty() {
            container(
                text("尚未載入，按「重新整理清單」")
                    .size(13)
                    .color(theme::TEXT_MUTED),
            )
            .padding(12)
            .into()
        } else {
            rows.into()
        };

        let list_card = container(
            column![
                row![
                    text("已註冊人員").size(16),
                    text(if self.known_users.is_empty() {
                        String::new()
                    } else {
                        format!("共 {} 人", self.known_users.len())
                    })
                    .size(12)
                    .color(theme::TEXT_MUTED),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                scrollable(column![header, list_body].spacing(2)).height(Length::Fixed(230.0)),
            ]
            .spacing(8),
        )
        .padding(16)
        .width(Length::Fill)
        .style(styles::card);

        let log_rows = self
            .people_log
            .iter()
            .fold(column![].spacing(2), |col, line| {
                col.push(text(line).size(12).color(theme::TEXT_SECONDARY))
            });
        let log_card = container(
            column![
                text("寫入紀錄").size(16),
                scrollable(if self.people_log.is_empty() {
                    column![text("（尚無）").size(13).color(theme::TEXT_MUTED)]
                } else {
                    log_rows
                })
                .height(Length::Fixed(84.0)),
            ]
            .spacing(8),
        )
        .padding(16)
        .width(Length::Fill)
        .style(styles::card);

        let mut page = column![container(
            row![
                text("狀態").size(12).color(theme::TEXT_SECONDARY),
                text(&self.status_line).size(13),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .padding([10, 14])
        .width(Length::Fill)
        .style(styles::banner)]
        .spacing(12);

        if let Some((_, name)) = &self.cloud_delete_prompt {
            let label = if name.is_empty() {
                "（無姓名）"
            } else {
                name.as_str()
            };
            page = page.push(
                container(
                    row![
                        text(format!(
                            "已從卡鐘刪除「{label}」。要一併從雲端名冊刪除嗎？（其他教室卡鐘若還有此人，下次同步會再上傳回來）"
                        ))
                        .size(13)
                        .width(Length::Fill),
                        self.action_button("是，同步刪除雲端", Message::CloudDeleteConfirm),
                        self.action_button("否，只刪本機", Message::CloudDeleteDismiss),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                )
                .padding(12)
                .width(Length::Fill)
                .style(styles::warning_banner),
            );
        }

        page = page
            .push(row![form_card, sync_card].spacing(12))
            .push(list_card)
            .push(log_card);

        scrollable(page).height(Length::Fill).into()
    }

    fn settings_tab_button(&self, label: &'static str, tab: SettingsTab) -> UiElement<'_> {
        let selected = self.settings_tab == tab;
        button(text(label).size(13))
            .padding([8, 14])
            .style(styles::tab(selected))
            .on_press(Message::SettingsTabSelected(tab))
            .into()
    }

    /// 設定頁：三個子分頁 + 固定底部儲存列。
    fn settings_view(&self) -> UiElement<'_> {
        let body: UiElement<'_> = match self.settings_tab {
            SettingsTab::Clock => {
                let clock_card = card_box(column![
                    text("連線與卡鐘").size(16),
                    row![
                        field(
                            "卡鐘 IP",
                            text_input("192.168.1.127", &self.edit_punch_clock_ip)
                                .on_input(Message::EditPunchClockIp)
                                .padding(10)
                                .size(13)
                                .style(styles::text_input)
                                .width(Length::Fill)
                                .into(),
                            Length::FillPortion(1),
                        ),
                        field(
                            "指令埠",
                            text_input("1621", &self.edit_port)
                                .on_input(Message::EditPort)
                                .padding(10)
                                .size(13)
                                .style(styles::text_input)
                                .width(Length::Fill)
                                .into(),
                            Length::FillPortion(1),
                        ),
                    ]
                    .spacing(12),
                    row![
                        field(
                            "教室名稱",
                            text_input("例：中和教室", &self.edit_classroom)
                                .on_input(Message::EditClassroom)
                                .padding(10)
                                .size(13)
                                .style(styles::text_input)
                                .width(Length::Fill)
                                .into(),
                            Length::FillPortion(1),
                        ),
                        field(
                            "卡鐘操作",
                            row![
                                button(text("測試連線").size(13))
                                    .padding([8, 14])
                                    .style(styles::secondary)
                                    .on_press(Message::TestConnect),
                                button(text("卡鐘校時").size(13))
                                    .padding([8, 14])
                                    .style(styles::secondary)
                                    .on_press(Message::ClockSyncNow),
                            ]
                            .spacing(8)
                            .into(),
                            Length::FillPortion(1),
                        ),
                    ]
                    .spacing(12),
                    match &self.test_status {
                        Some(s) => text(s).size(13).color(theme::TEXT_PRIMARY),
                        None => text("連線測試結果會顯示在這裡")
                            .size(12)
                            .color(theme::TEXT_MUTED),
                    },
                    text("在「人員管理」新增的人員是直接寫入卡鐘（84H 新增 + 2EH 姓名）。")
                        .size(12)
                        .color(theme::TEXT_MUTED),
                ]
                .spacing(12));
                column![clock_card].spacing(12).into()
            }
            SettingsTab::Cloud => {
                let gcp_card = card_box(
                    column![
                        text("GCP 後台").size(16),
                        field(
                            "Endpoint",
                            text_input("https://.../api/punch-events", &self.edit_endpoint)
                                .on_input(Message::EditEndpoint)
                                .padding(10)
                                .size(13)
                                .style(styles::text_input)
                                .width(Length::Fill)
                                .into(),
                            Length::Fill,
                        ),
                        field(
                            "API Key",
                            text_input("X-Api-Key 的值", &self.edit_api_key)
                                .on_input(Message::EditApiKey)
                                .padding(10)
                                .size(13)
                                .style(styles::text_input)
                                .width(Length::Fill)
                                .into(),
                            Length::Fill,
                        ),
                    ]
                    .spacing(10),
                );
                let hr_card = card_box(
                    column![
                        text("人資系統").size(16),
                        field(
                            "Endpoint",
                            text_input("http://.../api/v1/punch-events", &self.edit_hr_endpoint)
                                .on_input(Message::EditHrEndpoint)
                                .padding(10)
                                .size(13)
                                .style(styles::text_input)
                                .width(Length::Fill)
                                .into(),
                            Length::Fill,
                        ),
                        field(
                            "API Key",
                            text_input("X-Api-Key 的值", &self.edit_hr_api_key)
                                .on_input(Message::EditHrApiKey)
                                .padding(10)
                                .size(13)
                                .style(styles::text_input)
                                .width(Length::Fill)
                                .into(),
                            Length::Fill,
                        ),
                    ]
                    .spacing(10),
                );
                let cloud_card = card_box(
                    column![
                        text("卡鐘雲端服務（人員／人臉上傳與下載）").size(16),
                        field(
                            "Endpoint",
                            text_input("https://api.hsedu.com.tw/clock", &self.edit_cloud_endpoint)
                                .on_input(Message::EditCloudEndpoint)
                                .padding(10)
                                .size(13)
                                .style(styles::text_input)
                                .width(Length::Fill)
                                .into(),
                            Length::Fill,
                        ),
                        field(
                            "API Key",
                            text_input("X-Api-Key 的值", &self.edit_cloud_api_key)
                                .on_input(Message::EditCloudApiKey)
                                .padding(10)
                                .size(13)
                                .style(styles::text_input)
                                .width(Length::Fill)
                                .into(),
                            Length::Fill,
                        ),
                        field(
                            "Agent ID",
                            text_input("例：nangong-01", &self.edit_cloud_agent_id)
                                .on_input(Message::EditCloudAgentId)
                                .padding(10)
                                .size(13)
                                .style(styles::text_input)
                                .width(Length::Fill)
                                .into(),
                            Length::Fixed(280.0),
                        ),
                    ]
                    .spacing(10),
                );
                column![gcp_card, hr_card, cloud_card].spacing(12).into()
            }
            SettingsTab::Schedule => {
                let schedule_card = card_box(
                    column![
                        text("排程與開機").size(16),
                        row![
                            checkbox(self.auto_upload)
                                .on_toggle(Message::ToggleAutoUpload)
                                .style(styles::checkbox)
                                .size(18),
                            text("定期上傳（卡鐘→雲端）每日").size(13),
                            text_input("00", &self.edit_auto_upload_hour)
                                .on_input(Message::EditAutoUploadHour)
                                .padding(8)
                                .size(13)
                                .style(styles::text_input)
                                .width(Length::Fixed(48.0)),
                            text("時").size(13),
                            text_input("00", &self.edit_auto_upload_min)
                                .on_input(Message::EditAutoUploadMin)
                                .padding(8)
                                .size(13)
                                .style(styles::text_input)
                                .width(Length::Fixed(48.0)),
                            text("分").size(13),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                        text("錯過不補跑；預設不啟用。")
                            .size(12)
                            .color(theme::TEXT_MUTED),
                        row![
                            checkbox(self.auto_download)
                                .on_toggle(Message::ToggleAutoDownload)
                                .style(styles::checkbox)
                                .size(18),
                            text("定期下載（雲端→卡鐘）每日").size(13),
                            text_input("23", &self.edit_auto_download_hour)
                                .on_input(Message::EditAutoDownloadHour)
                                .padding(8)
                                .size(13)
                                .style(styles::text_input)
                                .width(Length::Fixed(48.0)),
                            text("時").size(13),
                            text_input("00", &self.edit_auto_download_min)
                                .on_input(Message::EditAutoDownloadMin)
                                .padding(8)
                                .size(13)
                                .style(styles::text_input)
                                .width(Length::Fixed(48.0)),
                            text("分").size(13),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                        text("錯過不補跑；預設不啟用。")
                            .size(12)
                            .color(theme::TEXT_MUTED),
                        row![
                            checkbox(self.autostart)
                                .on_toggle(Message::ToggleAutostart)
                                .style(styles::checkbox)
                                .size(18),
                            text("開機自動啟動（登入 Windows 後自動開啟本程式；勾選後立即生效）")
                                .size(13),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                    ]
                    .spacing(12),
                );
                column![schedule_card].spacing(12).into()
            }
        };

        let sub_tab_bar = row![
            self.settings_tab_button("連線與卡鐘", SettingsTab::Clock),
            self.settings_tab_button("雲端與人資端點", SettingsTab::Cloud),
            self.settings_tab_button("排程與開機", SettingsTab::Schedule),
        ]
        .spacing(6);

        let save_bar = container(
            row![
                text(&self.status_line)
                    .size(13)
                    .color(theme::TEXT_SECONDARY)
                    .width(Length::Fill),
                button(text("儲存設定（寫入 config.json）").size(13))
                    .padding([8, 16])
                    .style(styles::primary)
                    .on_press(Message::Save),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .padding([12, 16])
        .width(Length::Fill)
        .style(styles::footer_bar);

        column![
            sub_tab_bar,
            scrollable(body).height(Length::Fill),
            save_bar,
        ]
        .spacing(12)
        .height(Length::Fill)
        .into()
    }
}

fn field<'a>(label: &'static str, control: UiElement<'a>, width: Length) -> UiElement<'a> {
    column![text(label).size(12).color(theme::TEXT_SECONDARY), control]
        .spacing(6)
        .width(width)
        .into()
}

fn card_box<'a>(content: impl Into<UiElement<'a>>) -> UiElement<'a> {
    container(content)
        .padding(18)
        .width(Length::Fill)
        .style(styles::card)
        .into()
}

// ---------------------------------------------------------------------------
// Helpers used by async Tasks
// ---------------------------------------------------------------------------

/// 只挑「寫入成功且有姓名」的筆數上傳雲端。
fn added_people(outcomes: &[punch_writer::WriteOutcome]) -> Vec<crate::cloud::SnapshotUser> {
    outcomes
        .iter()
        .filter(|o| o.ok)
        .filter_map(|o| {
            let name = o.name.as_deref()?.trim();
            if name.is_empty() {
                return None;
            }
            Some(crate::cloud::SnapshotUser {
                addr: o.addr,
                uid_hex: o.uid_hex.clone(),
                name: Some(name.to_string()),
                face: None,
                face_sha256: None,
                clear_face: o.clear_face,
            })
        })
        .collect()
}

/// 監控頁單筆刷卡文字：有姓名時 `時間  姓名 (UID)  事件  來自 IP`。
/// 時／分輸入防呆：只留數字並最多 2 碼。
fn digits_2(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).take(2).collect()
}

/// 把時／分欄位組成 HH:MM（單碼自動補零）；空白或超出範圍回 None。
fn compose_hhmm(hour: &str, min: &str) -> Option<String> {
    let hd = digits_2(hour);
    let md = digits_2(min);
    if hd.is_empty() || md.is_empty() {
        return None;
    }
    let h: u32 = hd.parse().ok()?;
    let m: u32 = md.parse().ok()?;
    (h <= 23 && m <= 59).then(|| format!("{h:02}:{m:02}"))
}

/// 讀取設定中的 HH:MM 並拆成時／分欄位。
fn split_hhmm(time: &str, def_hour: &str, def_min: &str) -> (String, String) {
    match time.split_once(':') {
        Some((h, m)) => {
            let (h, m) = (digits_2(h), digits_2(m));
            (
                if h.is_empty() { def_hour.to_string() } else { h },
                if m.is_empty() { def_min.to_string() } else { m },
            )
        }
        None => (def_hour.to_string(), def_min.to_string()),
    }
}

/// 排程時間格式：嚴格 HH:MM（00:00～23:59）。
fn valid_hhmm(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 5
        && b[2] == b':'
        && b[..2].iter().all(u8::is_ascii_digit)
        && b[3..].iter().all(u8::is_ascii_digit)
        && s[..2].parse::<u32>().is_ok_and(|h| h <= 23)
        && s[3..].parse::<u32>().is_ok_and(|m| m <= 59)
}

/// 位址欄（單人上傳／依位址載入）：只接受 1~16383 的數字。
fn parse_upload_addr(s: &str) -> Result<u16, String> {
    match s.trim().parse::<u16>() {
        Ok(a) if (1..=0x3FFF).contains(&a) => Ok(a),
        Ok(a) => Err(format!("錯誤：人員位址需為 1~16383，收到 {a}")),
        Err(_) => Err("錯誤：請填寫人員位址（1~16383 的數字）".to_string()),
    }
}

fn format_event(name: Option<&str>, time: &str, uid: &str, event: &str, ip: &str) -> String {
    match name {
        Some(n) => format!("{time}  {n} ({uid})  {event}  來自 {ip}"),
        None => format!("{time}  {uid}  {event}  來自 {ip}"),
    }
}

#[allow(clippy::too_many_arguments)]
async fn save_config(
    external: Arc<tokio::sync::RwLock<Config>>,
    cfg_path: Option<PathBuf>,
    punch_ip: String,
    port: String,
    classroom: String,
    endpoint: String,
    api_key: String,
    hr_endpoint: String,
    hr_api_key: String,
    cloud_endpoint: String,
    cloud_api_key: String,
    cloud_agent_id: String,
    auto_upload: bool,
    auto_upload_time: String,
    auto_download: bool,
    auto_download_time: String,
) -> Result<(), String> {
    for (label, t) in [("定期上傳", &auto_upload_time), ("定期下載", &auto_download_time)] {
        if !valid_hhmm(t) {
            return Err(format!(
                "{label} 時間格式需為 HH:MM（例如 00:00），收到 {t:?}"
            ));
        }
    }
    let mut cfg = external.write().await;

    cfg.punch_clock.ip = Some(punch_ip.clone());
    if let Ok(p) = port.parse::<u16>() {
        cfg.punch_clock.command_port = p;
    }
    cfg.device.classroom = if classroom.is_empty() {
        None
    } else {
        Some(classroom)
    };
    cfg.gcp.endpoint_url = if endpoint.is_empty() {
        None
    } else {
        Some(endpoint.clone())
    };
    cfg.gcp.api_key_value = if api_key.is_empty() {
        None
    } else {
        Some(api_key.clone())
    };
    cfg.gcp.api_key_header = Some("X-Api-Key".to_string());
    cfg.hr.endpoint_url = if hr_endpoint.is_empty() {
        None
    } else {
        Some(hr_endpoint.clone())
    };
    cfg.hr.api_key_value = if hr_api_key.is_empty() {
        None
    } else {
        Some(hr_api_key.clone())
    };
    cfg.hr.api_key_header = Some("X-Api-Key".to_string());
    cfg.cloud.endpoint_url = if cloud_endpoint.is_empty() {
        None
    } else {
        Some(cloud_endpoint)
    };
    cfg.cloud.api_key = if cloud_api_key.is_empty() {
        None
    } else {
        Some(cloud_api_key)
    };
    if !cloud_agent_id.is_empty() {
        cfg.cloud.agent_id = cloud_agent_id;
    }
    cfg.cloud.auto_upload = crate::config::ScheduleConfig {
        enabled: auto_upload,
        time: auto_upload_time,
    };
    cfg.cloud.auto_download = crate::config::ScheduleConfig {
        enabled: auto_download,
        time: auto_download_time,
    };
    drop(cfg);

    // persist to disk
    let cfg = external.read().await;
    let json = serde_json::to_string_pretty(&*cfg).map_err(|e| e.to_string())?;
    drop(cfg);

    let path = match &cfg_path {
        Some(p) => p.clone(),
        None => PathBuf::from("config.json"),
    };
    std::fs::write(&path, json).map_err(|e| e.to_string())?;
    Ok(())
}

async fn test_tcp(ip: String, port: u16) -> Result<String, String> {
    if ip.is_empty() {
        return Err("請先輸入卡鐘 IP".to_string());
    }
    let addr = format!("{ip}:{port}");
    match TcpStream::connect_timeout(
        &addr
            .parse::<std::net::SocketAddr>()
            .map_err(|e| e.to_string())?,
        Duration::from_secs(3),
    ) {
        Ok(_) => Ok(format!("{addr} 連線成功（卡鐘應已連上網路後台）")),
        Err(e) => Err(format!("{addr} 連線失敗：{e}")),
    }
}

// ---------------------------------------------------------------------------
// Event line formatting
// ---------------------------------------------------------------------------

#[cfg(test)]
mod event_format_tests {
    use super::format_event;

    #[test]
    fn shows_name_when_known_and_uid_when_not() {
        assert_eq!(
            format_event(Some("王小明"), "2026-11-08 08:01:23", "00000000FD6374F6", "M11", "192.168.1.127"),
            "2026-11-08 08:01:23  王小明 (00000000FD6374F6)  M11  來自 192.168.1.127"
        );
        assert_eq!(
            format_event(None, "2026-11-08 08:01:23", "00000000FD6374F6", "M11", "192.168.1.127"),
            "2026-11-08 08:01:23  00000000FD6374F6  M11  來自 192.168.1.127"
        );
    }
}

#[cfg(test)]
mod added_people_tests {
    use super::added_people;
    use crate::punch_writer::WriteOutcome;

    fn outcome(addr: u16, uid: &str, name: Option<&str>, ok: bool) -> WriteOutcome {
        WriteOutcome {
            addr,
            uid_hex: uid.to_string(),
            name: name.map(str::to_string),
            ok,
            detail: String::new(),
            clear_face: false,
        }
    }

    #[test]
    fn keeps_only_successful_and_named() {
        let outcomes = vec![
            outcome(1, "AA", Some("王小明"), true),
            outcome(2, "BB", None, true),
            outcome(3, "CC", Some("   "), true),
            outcome(4, "DD", Some("失敗"), false),
        ];
        let people = added_people(&outcomes);
        assert_eq!(people.len(), 1);
        assert_eq!(people[0].uid_hex, "AA");
        assert_eq!(people[0].name.as_deref(), Some("王小明"));
        assert!(people[0].face.is_none());
        assert!(!people[0].clear_face);
    }

    #[test]
    fn carries_clear_face_flag() {
        let mut o = outcome(1, "AA", Some("王小明"), true);
        o.clear_face = true;
        let people = added_people(&[o]);
        assert!(people[0].clear_face);
    }
}

#[cfg(test)]
mod schedule_time_tests {
    use super::{compose_hhmm, digits_2, split_hhmm, valid_hhmm};

    #[test]
    fn accepts_only_strict_hhmm() {
        assert!(valid_hhmm("00:00"));
        assert!(valid_hhmm("23:59"));
        assert!(!valid_hhmm("24:00"));
        assert!(!valid_hhmm("0:00"));
        assert!(!valid_hhmm("23:60"));
        assert!(!valid_hhmm(""));
        assert!(!valid_hhmm("ab:cd"));
    }

    #[test]
    fn filters_non_digits_and_composes_time() {
        assert_eq!(digits_2("a1b2c3"), "12");
        assert_eq!(digits_2("０９"), "");
        assert_eq!(digits_2("12:34"), "12");
        assert_eq!(compose_hhmm("9", "5").as_deref(), Some("09:05"));
        assert_eq!(compose_hhmm("23", "59").as_deref(), Some("23:59"));
        assert_eq!(compose_hhmm("24", "00"), None);
        assert_eq!(compose_hhmm("", "00"), None);
        assert_eq!(compose_hhmm("00", "60"), None);
        assert_eq!(split_hhmm("07:30", "00", "00"), ("07".into(), "30".into()));
        assert_eq!(split_hhmm("", "23", "00"), ("23".into(), "00".into()));
    }
}

#[cfg(test)]
mod upload_addr_tests {
    use super::parse_upload_addr;

    #[test]
    fn parses_only_valid_addr() {
        assert_eq!(parse_upload_addr(" 17 "), Ok(17));
        assert_eq!(parse_upload_addr("16383"), Ok(16383));
        assert!(parse_upload_addr("").is_err());
        assert!(parse_upload_addr("0").is_err());
        assert!(parse_upload_addr("16384").is_err());
        assert!(parse_upload_addr("abc").is_err());
    }
}

#[cfg(test)]
mod duplicate_check_tests {
    use super::{card_dup, name_dup};
    use crate::punch_writer::{AccessMode, ReadUser};

    fn user(addr: u16, uid: &str, name: Option<&str>) -> ReadUser {
        ReadUser {
            addr,
            uid_hex: uid.to_string(),
            site: 0,
            card: 0,
            mode: AccessMode::Card,
            zone: 0,
            group1: 0xFF,
            group2: 0xFF,
            expire: None,
            level: 0,
            name: name.map(str::to_string),
            raw: [0u8; 24],
        }
    }

    #[test]
    fn card_match_is_case_insensitive() {
        let users = vec![user(7, "00000000FD6374F6", Some("王小明"))];
        assert_eq!(
            card_dup(&users, "00000000fd6374f6").map(|u| u.addr),
            Some(7)
        );
        assert!(card_dup(&users, "0000000000000001").is_none());
    }

    #[test]
    fn name_match_trims_and_ignores_missing() {
        let users = vec![user(7, "AA", Some(" 王小明 ")), user(8, "BB", None)];
        assert_eq!(name_dup(&users, "王小明").map(|u| u.addr), Some(7));
        assert!(name_dup(&users, "陳大文").is_none());
    }
}

// ---------------------------------------------------------------------------
// CJK font regression guard
// ---------------------------------------------------------------------------
//
// iced 0.14 renders text through cosmic-text, which loads the OS font set on
// startup. This test pins down, on this machine, that:
//   1. the system font set is actually loaded (Microsoft JhengHei appears), and
//   2. that face covers every CJK character used anywhere in the UI.
// If a future upgrade regresses the font loading, this test fails.

#[cfg(all(test, target_os = "windows"))]
mod ui_font_tests {
    use iced_graphics::text::cosmic_text;

    const CJK_SAMPLE: &str =
        "打卡機中轉程式等待卡鐘連線轉拋儲存設定已連線離線最近刷卡命令埠測試錯誤GCP送達成功尚無本機位址填入後台人資系統重新整理姓名載入個回讀失敗不影響";

    fn face_covers_all(face: &ttf_parser::Face) -> bool {
        CJK_SAMPLE.chars().all(|c| face.glyph_index(c).is_some())
    }

    #[test]
    fn system_fonts_loaded_and_cover_ui_text() {
        let font_system = cosmic_text::FontSystem::new();
        let (_locale, db) = font_system.into_locale_and_db();

        let sample = std::fs::read_to_string("C:\\Windows\\Fonts\\msjh.ttc").unwrap_or_default();
        if db.faces().next().is_none() && sample.is_empty() {
            panic!("no system fonts loaded and msjh.ttc missing - system fonts not loaded");
        }

        let jhenghei: Vec<_> = db
            .faces()
            .filter(|f| {
                f.families
                    .iter()
                    .any(|(name, _)| name == "Microsoft JhengHei")
            })
            .map(|f| f.id)
            .collect();

        assert!(
            !jhenghei.is_empty(),
            "system font set did not load 'Microsoft JhengHei' (fonts ignored?)"
        );

        for id in jhenghei {
            if db
                .with_face_data(id, |data, index| {
                    ttf_parser::Face::parse(data, index)
                        .map(|face| face_covers_all(&face))
                        .unwrap_or(false)
                })
                .unwrap_or(false)
            {
                return;
            }
        }

        panic!(
            "no 'Microsoft JhengHei' face covers all CJK chars: {CJK_SAMPLE}"
        );
    }
}
