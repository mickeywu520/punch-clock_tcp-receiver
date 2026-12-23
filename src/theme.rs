//! 共用設計 tokens（依 `問題與討論/style_layout調整_261223.md`）：
//! 深色 Slate 工業／SaaS 控制台 + Indigo 強調色 + 語意狀態色。
//! 所有色碼只放在這個檔案，其他 UI 程式一律引用這裡的常數。

use iced::theme::Palette;
use iced::{Color, Theme};

pub const BG_APP: Color = Color::from_rgb8(0x0B, 0x0F, 0x17);
pub const BG_SURFACE: Color = Color::from_rgb8(0x11, 0x18, 0x27);
pub const BG_SURFACE_ELEVATED: Color = Color::from_rgb8(0x17, 0x20, 0x33);
pub const BG_INPUT: Color = Color::from_rgb8(0x0D, 0x13, 0x20);
pub const BORDER_SUBTLE: Color = Color::from_rgba8(0x94, 0xA3, 0xB8, 0.16);
pub const BORDER_FOCUS: Color = Color::from_rgb8(0x63, 0x66, 0xF1);
pub const TEXT_PRIMARY: Color = Color::from_rgb8(0xF8, 0xFA, 0xFC);
pub const TEXT_SECONDARY: Color = Color::from_rgb8(0x94, 0xA3, 0xB8);
pub const TEXT_MUTED: Color = Color::from_rgb8(0x64, 0x74, 0x8B);
pub const ACCENT_PRIMARY: Color = Color::from_rgb8(0x4F, 0x46, 0xE5);
pub const ACCENT_HOVER: Color = Color::from_rgb8(0x63, 0x66, 0xF1);
pub const ACCENT_PRESSED: Color = Color::from_rgb8(0x43, 0x38, 0xCA);
pub const STATUS_OK: Color = Color::from_rgb8(0x10, 0xB9, 0x81);
pub const STATUS_WARN: Color = Color::from_rgb8(0xF5, 0x9E, 0x0B);
pub const STATUS_ERR: Color = Color::from_rgb8(0xEF, 0x44, 0x44);

pub const RADIUS_CARD: f32 = 12.0;
pub const RADIUS_CONTROL: f32 = 8.0;

/// 全域自訂 Theme：讓未個別指定樣式的元件（下拉選單、捲軸等）也沿用此色票。
pub fn app_theme() -> Theme {
    Theme::custom(
        "Punch Clock Slate",
        Palette {
            background: BG_APP,
            text: TEXT_PRIMARY,
            primary: ACCENT_PRIMARY,
            success: STATUS_OK,
            warning: STATUS_WARN,
            danger: STATUS_ERR,
        },
    )
}
