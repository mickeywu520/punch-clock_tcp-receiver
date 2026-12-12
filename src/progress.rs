//! 單一操作進度字串：worker 寫入／同步時更新，UI 每 300ms 讀取顯示在 Loading 遮罩。
//! 同一時間只會有一個卡鐘／雲端操作（worker 序列化），所以一個全域欄位就夠。

use std::sync::Mutex;

static PROGRESS: Mutex<Option<String>> = Mutex::new(None);

pub fn set(text: impl Into<String>) {
    *PROGRESS.lock().unwrap() = Some(text.into());
}

pub fn get() -> Option<String> {
    PROGRESS.lock().unwrap().clone()
}

pub fn clear() {
    *PROGRESS.lock().unwrap() = None;
}
