#![windows_subsystem = "windows"]

mod autostart;
mod cloud;
mod config;
mod dedup;
mod forwarder;
mod function_codes;
mod model;
mod parser;
mod progress;
mod punch_writer;
mod server;
mod styles;
mod theme;
mod tray;
mod ua;
mod ui;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::sync::RwLock;
use tokio::time::MissedTickBehavior;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

use config::Config;
use forwarder::{Delivery, Target};
use model::GcpPunchEvent;
use ui::{UiBus, UiEvent};

fn main() {
    if let Err(e) = run() {
        // 沒有主控台（windows_subsystem），啟動失敗時留下檔案才查得出來。
        let dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_default()
            .join("logs");
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("startup-error.log"), format!("{e:?}\n"));
        std::process::exit(1);
    }
}

fn run() -> anyhow::Result<()> {
    // wgpu's DX12 backend segfaults (0xC0000005) during adapter enumeration on
    // multi-GPU machines (RTX + AMD + Basic Render Driver). Force the GL
    // backend by default on Windows unless the caller set WGPU_BACKEND.
    #[cfg(target_os = "windows")]
    if std::env::var_os("WGPU_BACKEND").is_none() {
        std::env::set_var("WGPU_BACKEND", "gl");
    }

    // 由 Run 登錄值啟動時工作目錄是 C:\Windows\System32，./spool、logs、config.json
    // 都會寫不進去（程式靜默結束）。一律以 exe 所在目錄為工作目錄。
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
    {
        let _ = std::env::set_current_dir(dir);
    }

    if !ensure_single_instance() {
        // 同時只允許一個接收程式實例，否則併發實例會互搶 1621/8031 埠
        // 並造成重複刷卡事件。
        #[cfg(target_os = "windows")]
        show_blocked_message();
        std::process::exit(1);
    }

    let cfg_path = resolve_cfg_path();
    let cfg = config::load(cfg_path.as_deref())?;
    init_tracing(&cfg.log_level)?;
    info!(
        port = cfg.listen.port,
        mode = ?cfg.listen.mode,
        receiver_id = %cfg.receiver_id,
        ui_enabled = cfg.ui.enabled,
        "punch-clock tcp receiver starting"
    );

    // Award server / delivery tasks onto a dedicated background tokio runtime.
    // The iced window must run on the *main* thread outside any runtime: iced's
    // tokio executor builds its own runtime via `Executor::new()`, which panics
    // if it is called while a runtime is already driving the current thread.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    // Single shared config: the desktop UI can change fields (punch clock IP,
    // GCP endpoint / API key) and they take effect without a restart.
    let shared = Arc::new(RwLock::new(cfg));
    let (tx, rx) = mpsc::unbounded_channel();
    let dedup = Arc::new(std::sync::Mutex::new(dedup::PunchDedup::new(600)));

    let (ui_tx, ui_rx) = std::sync::mpsc::channel::<UiEvent>();
    let ui = UiBus::new(ui_tx);
    let devices: server::DeviceTable = Arc::new(Mutex::new(Default::default()));
    let (sync_tx, sync_rx) = mpsc::unbounded_channel::<ua::ClockSyncCmd>();

    let server_task = {
        let shared = shared.clone();
        let ui = ui.clone();
        let devices = devices.clone();
        let tx = tx.clone();
        let dedup = dedup.clone();
        rt.spawn(async move { server::run(shared, tx, Some(ui), devices, dedup).await })
    };

    let (spool_dir, hr_spool_dir) = rt.block_on(async {
        let d = spool_dir_from(&shared).await;
        (d.clone(), d.join("hr"))
    });
    let delivery = Arc::new(rt.block_on(Delivery::new(
        shared.clone(),
        spool_dir,
        Target::Gcp,
    ))?);
    // 人資後台獨立 spool，一邊送失敗不會影響另一邊。
    let hr_delivery = Arc::new(rt.block_on(Delivery::new(
        shared.clone(),
        hr_spool_dir,
        Target::Hr,
    ))?);
    let delivery_task = {
        let shared = shared.clone();
        let ui = ui.clone();
        rt.spawn(run_delivery(
            vec![delivery, hr_delivery],
            shared,
            Some(ui),
            rx,
        ))
    };

    // Poll the card clock RTC periodically and auto-correct drift; also handles
    // the GUI "卡鐘校時" button and pulls 25H/37H punch events into the UI /
    // delivery pipeline. Runs on the background runtime alongside the message
    // server.
    let sync_task = {
        let shared = shared.clone();
        let ui = ui.clone();
        let tx = tx.clone();
        let dedup = dedup.clone();
        rt.spawn(async move {
            if let Err(e) = ua::run_clock_sync(shared, Some(ui), sync_rx, tx, dedup).await {
                error!(err = %e, "clock sync worker exited");
            }
        })
    };

    match rt.block_on(ui_enabled_from(&shared)) {
        true => {
            info!("starting desktop UI");
            let flags = rt.block_on(async {
                let g = shared.read().await;
                ui::Flags {
                    ui_rx,
                    config: shared.clone(),
                    cfg_path: cfg_path.map(std::path::PathBuf::from),
                    active_devices: devices,
                    listen_addr: format!("{}:{}", g.listen.bind, g.listen.port),
                    clock_sync_tx: sync_tx,
                    initial: ui::InitialSettings {
                        punch_clock_ip: g.punch_clock.ip.clone().unwrap_or_default(),
                        command_port: g.punch_clock.command_port.to_string(),
                        classroom: g.device.classroom.clone().unwrap_or_default(),
                        endpoint: g.gcp.endpoint_url.clone().unwrap_or_default(),
                        api_key: g.gcp.api_key_value.clone().unwrap_or_default(),
                        hr_endpoint: g.hr.endpoint_url.clone().unwrap_or_default(),
                        hr_api_key: g.hr.api_key_value.clone().unwrap_or_default(),
                        cloud_endpoint: g.cloud.endpoint_url.clone().unwrap_or_default(),
                        cloud_api_key: g.cloud.api_key.clone().unwrap_or_default(),
                        cloud_agent_id: g.cloud.agent_id.clone(),
                        cloud_auto_upload_enabled: g.cloud.auto_upload.enabled,
                        cloud_auto_upload_time: g.cloud.auto_upload.time.clone(),
                        cloud_auto_download_enabled: g.cloud.auto_download.enabled,
                        cloud_auto_download_time: g.cloud.auto_download.time.clone(),
                        status_line: format!(
                            "就緒。本機監聽 {}:{}，GCP {}、人資 {}。",
                            g.listen.bind,
                            g.listen.port,
                            if g.gcp.endpoint_url.is_some() {
                                "已設定"
                            } else {
                                "未設定"
                            },
                            if g.hr.endpoint_url.is_some() {
                                "已設定"
                            } else {
                                "未設定"
                            }
                        ),
                    },
                    ..Default::default()
                }
            });
            ui::run(flags)?;
        }
        false => {
            rt.block_on(shutdown_signal());
        }
    }

    info!("shutting down");
    rt.block_on(async {
        server_task.abort();
        let _ = server_task.await;
        let _ = delivery_task.await;
        sync_task.abort();
        let _ = sync_task.await;
    });
    info!("shutdown complete");
    Ok(())
}

/// Windows named mutex 單一實例鎖：回 `true` 表示目前是唯一實例。
///
/// 持鎖 handle 故意留在 process 生命週期（`mem::forget`），否則函式結束時
/// release 掉鎖就又會允許第二個實例啟動。
fn ensure_single_instance() -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::CreateMutexW;

        let name: Vec<u16> = "Local\\punch-clock-tcp-receiver"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            // 建立失敗時放行，避免誤擋正常啟動
            return true;
        }
        std::mem::forget(Box::new(handle));
        return unsafe { GetLastError() != ERROR_ALREADY_EXISTS };
    }
    #[cfg(not(target_os = "windows"))]
    {
        true
    }
}

/// 第二實例被擋下時顯示給使用者看的訊息視窗。
#[cfg(target_os = "windows")]
fn show_blocked_message() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING, MB_OK};
    let text: Vec<u16> = "打卡機中轉程式已在執行中（工作匣亦有圖示）。\n請勿重複開啟。"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let title: Vec<u16> = "打卡機中轉程式"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONWARNING,
        );
    }
}

async fn spool_dir_from(shared: &Arc<RwLock<Config>>) -> std::path::PathBuf {
    shared.read().await.spool_dir.clone()
}

async fn ui_enabled_from(shared: &Arc<RwLock<Config>>) -> bool {
    shared.read().await.ui.enabled
}

async fn listen_addr_from(shared: &Arc<RwLock<Config>>) -> String {
    let g = shared.read().await;
    format!("{}:{}", g.listen.bind, g.listen.port)
}

/// 解析 config 路徑：優先第一個命令列參數；沒給則依序找 CWD 的
/// `config.json` 與 exe 同目錄的 `config.json`，避免雙擊啟動時讀不到設定。
fn resolve_cfg_path() -> Option<String> {
    if let Some(p) = std::env::args().nth(1) {
        return Some(p);
    }
    let mut candidates = vec![std::path::PathBuf::from("config.json")];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("config.json"));
        }
    }
    candidates
        .into_iter()
        .find(|p| p.exists())
        .map(|p| p.to_string_lossy().into_owned())
}

fn init_tracing(level: &str) -> anyhow::Result<()> {
    let default = if level.is_empty() { "info" } else { level };
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default)))
        .with_target(false)
        .init();
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut terminate = signal(SignalKind::terminate()).expect("install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn run_delivery(
    deliveries: Vec<Arc<Delivery>>,
    shared: Arc<RwLock<Config>>,
    ui: Option<UiBus>,
    rx: UnboundedReceiver<GcpPunchEvent>,
) -> anyhow::Result<()> {
    let batch_enabled = shared.read().await.gcp.batch_enabled;

    for d in &deliveries {
        let label = d.target().label();
        if d.configured().await {
            let (sent, kept) = d.replay_spool().await?;
            info!(target = label, sent, kept, "spool replay finished");
        } else {
            warn!(target = label, "endpoint_url is not configured; events will not be sent");
            if let Some(ui) = &ui {
                ui.send(UiEvent::Error(format!(
                    "尚未設定 {label} Endpoint，該系統不會收到刷卡事件"
                )));
            }
        }
    }

    if batch_enabled {
        run_batched(deliveries, shared, ui, rx).await
    } else {
        run_immediate(deliveries, ui, rx).await
    }
}

async fn run_immediate(
    deliveries: Vec<Arc<Delivery>>,
    ui: Option<UiBus>,
    mut rx: UnboundedReceiver<GcpPunchEvent>,
) -> anyhow::Result<()> {
    while let Some(ev) = rx.recv().await {
        deliver_batch(&deliveries, &ui, &[ev]).await;
    }
    Ok(())
}

async fn run_batched(
    deliveries: Vec<Arc<Delivery>>,
    shared: Arc<RwLock<Config>>,
    ui: Option<UiBus>,
    mut rx: UnboundedReceiver<GcpPunchEvent>,
) -> anyhow::Result<()> {
    let (flush_secs, max_items) = {
        let g = shared.read().await;
        (
            g.gcp.batch_flush_interval_secs.max(1) as u64,
            g.gcp.batch_max_items.max(1),
        )
    };
    let mut buffer: Vec<GcpPunchEvent> = Vec::new();
    let mut tick = tokio::time::interval(Duration::from_secs(flush_secs));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Some(ev) => {
                    buffer.push(ev);
                    if buffer.len() >= max_items {
                        deliver_batch(&deliveries, &ui, &buffer).await;
                        buffer.clear();
                    }
                }
                None => {
                    if !buffer.is_empty() {
                        deliver_batch(&deliveries, &ui, &buffer).await;
                    }
                    return Ok(());
                }
            },
            _ = tick.tick() => {
                if !buffer.is_empty() {
                    deliver_batch(&deliveries, &ui, &buffer).await;
                    buffer.clear();
                }
            }
        }
    }
}

async fn deliver_batch(
    deliveries: &[Arc<Delivery>],
    ui: &Option<UiBus>,
    events: &[GcpPunchEvent],
) {
    if events.is_empty() {
        return;
    }
    let n = events.len();
    let mut any_configured = false;
    // shortcut: 目的地依序送出，GCP 失敗重試會延後人資送達；需獨立節奏時改併發。
    for d in deliveries {
        if !d.configured().await {
            continue;
        }
        any_configured = true;
        let target = d.target().label();
        match d.deliver(events).await {
            Ok(sent) => {
                info!(n, target, "events delivered");
                if let Some(ui) = ui {
                    ui.send(UiEvent::DeliveryStatus {
                        target,
                        ok: true,
                        count: sent as usize,
                        detail: "success".to_string(),
                    });
                }
            }
            Err(msg) => {
                warn!(n, target, %msg, "delivery failed, spooling events");
                if let Some(ui) = ui {
                    ui.send(UiEvent::DeliveryStatus {
                        target,
                        ok: false,
                        count: 0,
                        detail: msg.clone(),
                    });
                }
                if let Err(e) = d.spool(events) {
                    error!(err = %e, n, target, "cannot spool events");
                }
            }
        }
    }
    if !any_configured {
        // 兩邊都沒設定時沿用舊行為：暫存一份，避免事件遺失。
        if let Some(d) = deliveries.first() {
            if let Err(e) = d.spool(events) {
                error!(err = %e, n, "cannot spool events");
            }
        }
    }
}