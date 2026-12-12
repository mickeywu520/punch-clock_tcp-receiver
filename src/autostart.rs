//! 開機自動啟動。
//!
//! Windows 後端寫 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`，
//! 也就是「使用者登入後啟動」，不需要管理員權限。

use auto_launch::{AutoLaunch, AutoLaunchBuilder, WindowsEnableMode};

/// 登錄值名稱（同一台機器只會有一筆）。
const APP_NAME: &str = "PunchClockReceiver";

fn launcher() -> Result<AutoLaunch, String> {
    let path = std::env::current_exe()
        .map_err(|e| format!("取得程式路徑失敗：{e}"))?
        .to_string_lossy()
        .to_string();
    let mut builder = AutoLaunchBuilder::new();
    builder
        .set_app_name(APP_NAME)
        .set_app_path(&path)
        .set_windows_enable_mode(WindowsEnableMode::CurrentUser);
    builder
        .build()
        .map_err(|e| format!("無法建立自動啟動設定：{e}"))
}

/// 目前是否已設定開機自動啟動（讀登錄值；讀不到視為未設定）。
pub fn is_enabled() -> bool {
    launcher()
        .and_then(|a| a.is_enabled().map_err(|e| e.to_string()))
        .unwrap_or(false)
}

/// 開啟或關閉自動啟動；失敗回傳可直接顯示的訊息。
pub fn set(enabled: bool) -> Result<(), String> {
    let auto = launcher()?;
    let res = if enabled {
        auto.enable()
    } else {
        auto.disable()
    };
    res.map_err(|e| format!("{}自動啟動失敗：{e}", if enabled { "開啟" } else { "關閉" }))
}

#[cfg(test)]
mod tests {
    /// 會動到真正的 Windows 登錄檔（寫入後立刻刪除），預設不跑。
    /// 手動驗證：`cargo test autostart -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn enable_points_at_this_exe_and_disable_removes_it() {
        super::set(false).expect("先清除舊設定"); // 讓測試可重複執行
        assert!(!super::is_enabled());
        super::set(true).expect("enable");
        assert!(super::is_enabled());

        let out = std::process::Command::new("reg")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                super::APP_NAME,
            ])
            .output()
            .expect("reg query");
        // reg.exe 輸出是主控台編碼（非 UTF-8），只比對 ASCII 的檔案名。
        let text = String::from_utf8_lossy(&out.stdout);
        let exe = std::env::current_exe().unwrap();
        let name = exe.file_name().unwrap().to_string_lossy().to_string();

        let disabled = super::set(false);
        assert!(!super::is_enabled());
        disabled.expect("disable");
        assert!(text.contains(&name), "登錄值沒有指向目前 exe：{text}");
    }
}
