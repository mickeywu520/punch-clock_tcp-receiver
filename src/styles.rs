//! 依 `theme` tokens 製作的共用元件樣式（卡片、按鈕、輸入框、勾選框、下拉選單）。

use iced::overlay::menu;
use iced::widget::{
    button, checkbox as checkbox_widget, container, pick_list as pick_list_widget,
    text_editor as text_editor_widget, text_input as text_input_widget,
};
use iced::{Background, Border, Color, Shadow, Theme, Vector};

use crate::theme;

fn border(color: Color, width: f32, radius: f32) -> Border {
    Border {
        color,
        width,
        radius: radius.into(),
    }
}

fn card_shadow() -> Shadow {
    Shadow {
        color: Color::from_rgba(0.0, 0.0, 0.0, 0.35),
        offset: Vector::new(0.0, 6.0),
        blur_radius: 18.0,
    }
}

pub fn app_root(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(theme::BG_APP)),
        text_color: Some(theme::TEXT_PRIMARY),
        ..container::Style::default()
    }
}

/// 標準卡片：bg_surface、1px 外框、12px 圓角、輕量陰影。
pub fn card(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(theme::BG_SURFACE)),
        border: border(theme::BORDER_SUBTLE, 1.0, theme::RADIUS_CARD),
        shadow: card_shadow(),
        text_color: Some(theme::TEXT_PRIMARY),
        ..container::Style::default()
    }
}

/// 彈窗卡片。
pub fn modal(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(theme::BG_SURFACE_ELEVATED)),
        border: border(theme::BORDER_SUBTLE, 1.0, theme::RADIUS_CARD),
        shadow: card_shadow(),
        text_color: Some(theme::TEXT_PRIMARY),
        ..container::Style::default()
    }
}

/// 系統狀態條。
pub fn banner(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(theme::BG_SURFACE)),
        border: border(theme::BORDER_SUBTLE, 1.0, theme::RADIUS_CONTROL),
        text_color: Some(theme::TEXT_PRIMARY),
        ..container::Style::default()
    }
}

/// 需要操作者注意的提示（例如雲端刪除確認）。
pub fn warning_banner(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(theme::BG_SURFACE_ELEVATED)),
        border: border(theme::STATUS_WARN, 1.0, theme::RADIUS_CONTROL),
        text_color: Some(theme::TEXT_PRIMARY),
        ..container::Style::default()
    }
}

/// 表格表頭。
pub fn table_header(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(theme::BG_SURFACE_ELEVATED)),
        border: border(theme::BORDER_SUBTLE, 1.0, theme::RADIUS_CONTROL),
        text_color: Some(theme::TEXT_SECONDARY),
        ..container::Style::default()
    }
}

/// 固定底部儲存列。
pub fn footer_bar(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(theme::BG_SURFACE_ELEVATED)),
        border: border(theme::BORDER_SUBTLE, 1.0, theme::RADIUS_CARD),
        shadow: card_shadow(),
        text_color: Some(theme::TEXT_PRIMARY),
        ..container::Style::default()
    }
}

/// 遮罩底層（彈窗／Loading）。
pub fn scrim(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.55))),
        ..container::Style::default()
    }
}

fn button_style(background: Option<Color>, text_color: Color, border_color: Color) -> button::Style {
    button::Style {
        background: background.map(Background::Color),
        text_color,
        border: border(border_color, 1.0, theme::RADIUS_CONTROL),
        shadow: Shadow::default(),
        snap: true,
    }
}

/// 主操作：實心 Indigo。
pub fn primary(_theme: &Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Active => {
            button_style(Some(theme::ACCENT_PRIMARY), theme::TEXT_PRIMARY, theme::ACCENT_PRIMARY)
        }
        button::Status::Hovered => {
            button_style(Some(theme::ACCENT_HOVER), theme::TEXT_PRIMARY, theme::ACCENT_HOVER)
        }
        button::Status::Pressed => {
            button_style(Some(theme::ACCENT_PRESSED), theme::TEXT_PRIMARY, theme::ACCENT_PRESSED)
        }
        button::Status::Disabled => {
            button_style(Some(theme::BG_SURFACE_ELEVATED), theme::TEXT_MUTED, theme::BORDER_SUBTLE)
        }
    }
}

/// 次要／同步操作：深色底 + 外框，hover 提亮。
pub fn secondary(_theme: &Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Active => {
            button_style(Some(theme::BG_SURFACE), theme::TEXT_PRIMARY, theme::BORDER_SUBTLE)
        }
        button::Status::Hovered => {
            button_style(Some(theme::BG_SURFACE_ELEVATED), theme::TEXT_PRIMARY, theme::TEXT_MUTED)
        }
        button::Status::Pressed => {
            button_style(Some(theme::BG_INPUT), theme::TEXT_PRIMARY, theme::BORDER_FOCUS)
        }
        button::Status::Disabled => {
            button_style(Some(theme::BG_SURFACE), theme::TEXT_MUTED, theme::BORDER_SUBTLE)
        }
    }
}

/// 高風險／破壞性操作：Rose 外框，hover 帶淡紅底。
pub fn danger(_theme: &Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Active => {
            button_style(Some(theme::BG_SURFACE), theme::STATUS_ERR, theme::STATUS_ERR)
        }
        button::Status::Hovered => button_style(
            Some(Color::from_rgba8(0xEF, 0x44, 0x44, 0.18)),
            theme::TEXT_PRIMARY,
            theme::STATUS_ERR,
        ),
        button::Status::Pressed => button_style(
            Some(Color::from_rgba8(0xEF, 0x44, 0x44, 0.30)),
            theme::TEXT_PRIMARY,
            theme::STATUS_ERR,
        ),
        button::Status::Disabled => {
            button_style(Some(theme::BG_SURFACE), theme::TEXT_MUTED, theme::BORDER_SUBTLE)
        }
    }
}

/// 分頁切換：選中為 Indigo 實心膠囊，未選中透明、hover 提亮。
pub fn tab(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        if selected {
            match status {
                button::Status::Hovered => {
                    button_style(Some(theme::ACCENT_HOVER), theme::TEXT_PRIMARY, theme::ACCENT_HOVER)
                }
                button::Status::Pressed => button_style(
                    Some(theme::ACCENT_PRESSED),
                    theme::TEXT_PRIMARY,
                    theme::ACCENT_PRESSED,
                ),
                _ => button_style(
                    Some(theme::ACCENT_PRIMARY),
                    theme::TEXT_PRIMARY,
                    theme::ACCENT_PRIMARY,
                ),
            }
        } else {
            match status {
                button::Status::Hovered => button_style(
                    Some(theme::BG_SURFACE_ELEVATED),
                    theme::TEXT_PRIMARY,
                    theme::BORDER_SUBTLE,
                ),
                button::Status::Pressed => {
                    button_style(Some(theme::BG_INPUT), theme::TEXT_PRIMARY, theme::BORDER_FOCUS)
                }
                _ => button_style(None, theme::TEXT_SECONDARY, Color::TRANSPARENT),
            }
        }
    }
}

pub fn text_input(_theme: &Theme, status: text_input_widget::Status) -> text_input_widget::Style {
    let (background, border_color, value) = match status {
        text_input_widget::Status::Active => (theme::BG_INPUT, theme::BORDER_SUBTLE, theme::TEXT_PRIMARY),
        text_input_widget::Status::Hovered => (theme::BG_INPUT, theme::TEXT_MUTED, theme::TEXT_PRIMARY),
        text_input_widget::Status::Focused { .. } => (theme::BG_INPUT, theme::BORDER_FOCUS, theme::TEXT_PRIMARY),
        text_input_widget::Status::Disabled => (theme::BG_SURFACE, theme::BORDER_SUBTLE, theme::TEXT_MUTED),
    };
    text_input_widget::Style {
        background: Background::Color(background),
        border: border(border_color, 1.0, theme::RADIUS_CONTROL),
        icon: theme::TEXT_SECONDARY,
        placeholder: theme::TEXT_MUTED,
        value,
        selection: theme::ACCENT_HOVER,
    }
}

pub fn checkbox(_theme: &Theme, status: checkbox_widget::Status) -> checkbox_widget::Style {
    let (checked, hovered, disabled) = match status {
        checkbox_widget::Status::Active { is_checked } => (is_checked, false, false),
        checkbox_widget::Status::Hovered { is_checked } => (is_checked, true, false),
        checkbox_widget::Status::Disabled { is_checked } => (is_checked, false, true),
    };
    let background = match (disabled, checked) {
        (true, true) => theme::BG_SURFACE_ELEVATED,
        (true, false) => theme::BG_SURFACE,
        (false, true) if hovered => theme::ACCENT_HOVER,
        (false, true) => theme::ACCENT_PRIMARY,
        (false, false) => theme::BG_INPUT,
    };
    let border_color = if checked {
        theme::ACCENT_PRIMARY
    } else if hovered {
        theme::BORDER_FOCUS
    } else {
        theme::BORDER_SUBTLE
    };
    checkbox_widget::Style {
        background: Background::Color(background),
        icon_color: if disabled { theme::TEXT_MUTED } else { theme::TEXT_PRIMARY },
        border: border(border_color, 1.0, 4.0),
        text_color: Some(if disabled { theme::TEXT_MUTED } else { theme::TEXT_PRIMARY }),
    }
}

pub fn pick_list(_theme: &Theme, status: pick_list_widget::Status) -> pick_list_widget::Style {
    let border_color = match status {
        pick_list_widget::Status::Active => theme::BORDER_SUBTLE,
        pick_list_widget::Status::Hovered => theme::TEXT_MUTED,
        pick_list_widget::Status::Opened { .. } => theme::BORDER_FOCUS,
    };
    pick_list_widget::Style {
        text_color: theme::TEXT_PRIMARY,
        placeholder_color: theme::TEXT_MUTED,
        handle_color: theme::TEXT_SECONDARY,
        background: Background::Color(theme::BG_INPUT),
        border: border(border_color, 1.0, theme::RADIUS_CONTROL),
    }
}

pub fn menu(_theme: &Theme) -> menu::Style {
    menu::Style {
        background: Background::Color(theme::BG_SURFACE_ELEVATED),
        border: border(theme::BORDER_SUBTLE, 1.0, theme::RADIUS_CONTROL),
        text_color: theme::TEXT_PRIMARY,
        selected_text_color: theme::TEXT_PRIMARY,
        selected_background: Background::Color(theme::ACCENT_PRIMARY),
        shadow: card_shadow(),
    }
}

pub fn text_editor(_theme: &Theme, status: text_editor_widget::Status) -> text_editor_widget::Style {
    let (border_color, value) = match status {
        text_editor_widget::Status::Active => (theme::BORDER_SUBTLE, theme::TEXT_PRIMARY),
        text_editor_widget::Status::Hovered => (theme::TEXT_MUTED, theme::TEXT_PRIMARY),
        text_editor_widget::Status::Focused { .. } => (theme::BORDER_FOCUS, theme::TEXT_PRIMARY),
        text_editor_widget::Status::Disabled => (theme::BORDER_SUBTLE, theme::TEXT_MUTED),
    };
    text_editor_widget::Style {
        background: Background::Color(theme::BG_INPUT),
        border: border(border_color, 1.0, theme::RADIUS_CONTROL),
        placeholder: theme::TEXT_MUTED,
        value,
        selection: theme::ACCENT_HOVER,
    }
}
