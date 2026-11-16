//! sseva theme: gray/white + teal (light), black + teal (dark).
//! Maps the palette in AGENTS.md onto gpui-kit `ThemeColor`.

use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{Anchor, App, Window, px, rgb, rgba};
use sseva::core::settings::ThemeChoice;

struct Palette {
    accent: u32,
    accent_hover: u32,
    accent_active: u32,
    accent_fg: u32,
    background: u32,
    surface: u32,
    elevated: u32,
    border: u32,
    foreground: u32,
    secondary: u32,
    success: u32,
    warning: u32,
    danger: u32,
    /// RRGGBBAA — accent at low alpha for selection/hover washes.
    selection: u32,
}

const LIGHT: Palette = Palette {
    accent: 0x009689,
    accent_hover: 0x00AC9E,
    accent_active: 0x007D72,
    accent_fg: 0xFFFFFF,
    background: 0xFFFFFF,
    surface: 0xF5F6F7,
    elevated: 0xFFFFFF,
    border: 0xE3E6E8,
    foreground: 0x1A1D20,
    secondary: 0x6B7280,
    success: 0x3E9B6C,
    warning: 0xC98A1E,
    danger: 0xD25549,
    selection: 0x0096892E, // 18%
};

const DARK: Palette = Palette {
    accent: 0x5BC8C2,
    accent_hover: 0x6FD4CE,
    accent_active: 0x4FB3AD,
    accent_fg: 0x04110F,
    background: 0x0A0C0D,
    surface: 0x141718,
    elevated: 0x1B1F21,
    border: 0x262C2F,
    foreground: 0xF2F4F5,
    secondary: 0x9AA3A9,
    success: 0x4CBF87,
    warning: 0xE0A64A,
    danger: 0xE06B60,
    selection: 0x52B5B747, // 28%
};

fn apply(theme: &mut Theme, p: &Palette) {
    let colors = &mut theme.colors;
    colors.accent = rgb(p.accent).into();
    colors.primary = rgb(p.accent).into();
    colors.primary_hover = rgb(p.accent_hover).into();
    colors.primary_active = rgb(p.accent_active).into();
    colors.primary_foreground = rgb(p.accent_fg).into();
    colors.background = rgb(p.background).into();
    colors.popover = rgb(p.elevated).into();
    colors.secondary = rgb(p.surface).into();
    colors.secondary_foreground = rgb(p.secondary).into();
    colors.status_bar = rgb(p.surface).into();
    colors.sidebar = rgb(p.surface).into();
    colors.sidebar_border = rgb(p.border).into();
    colors.sidebar_accent = rgba(p.selection).into();
    colors.title_bar = rgb(p.surface).into();
    colors.border = rgb(p.border).into();
    colors.foreground = rgb(p.foreground).into();
    colors.muted_foreground = rgb(p.secondary).into();
    colors.success = rgb(p.success).into();
    colors.warning = rgb(p.warning).into();
    colors.danger = rgb(p.danger).into();
    colors.link = rgb(p.accent).into();
    colors.ring = rgb(p.accent).into();
    colors.selection = rgba(p.selection).into();
    // Toasts: bottom-right, lifted over the 26px status bar (16px gap).
    theme.notification.placement = Anchor::BottomRight;
    theme.notification.margins.bottom = px(42.);
}

/// Startup: follow the system appearance, then lay our palette on top.
pub fn init(window: Option<&mut Window>, cx: &mut App) {
    Theme::sync_system_appearance(window, cx);
    Theme::update(cx, |t| {
        let p = if t.mode.is_dark() { &DARK } else { &LIGHT };
        apply(t, p);
    });
}

/// Manual switch: load the mode's base theme, then re-apply our palette.
pub fn set(mode: ThemeMode, window: Option<&mut Window>, cx: &mut App) {
    Theme::change(mode, window, cx);
    Theme::update(cx, |t| {
        let p = if t.mode.is_dark() { &DARK } else { &LIGHT };
        apply(t, p);
    });
}

/// Apply the persisted user choice (system = follow OS appearance).
pub fn apply_choice(choice: ThemeChoice, window: Option<&mut Window>, cx: &mut App) {
    match choice {
        ThemeChoice::System => init(window, cx),
        ThemeChoice::Light => set(ThemeMode::Light, window, cx),
        ThemeChoice::Dark => set(ThemeMode::Dark, window, cx),
    }
}
