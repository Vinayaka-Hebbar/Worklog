use gpui_kit::{
    component::{ActiveTheme, Theme, ThemeMode},
    *,
};

use crate::store::ThemePreference;

struct Palette {
    content: u32,
    foreground: u32,
    muted: u32,
    chrome: u32,
    border: u32,
    sidebar_rule: u32,
    input_border: u32,
    primary: u32,
    on_primary: u32,
    primary_hover: u32,
    primary_active: u32,
    selected: u32,
    on_selected: u32,
    header: u32,
    on_header: u32,
    selected_row: u32,
    hover: u32,
    alternate_row: u32,
    row_rule: u32,
    scroll_thumb: u32,
    scroll_thumb_hover: u32,
}

const LIGHT: Palette = Palette {
    content: 0xffffff,
    foreground: 0x1e2733,
    muted: 0x526071,
    chrome: 0xf3f6fa,
    border: 0xdce3eb,
    sidebar_rule: 0xc7d3e0,
    input_border: 0x7b8da4,
    primary: 0x2351b7,
    on_primary: 0xffffff,
    primary_hover: 0x18449f,
    primary_active: 0x163e96,
    selected: 0xdce7ff,
    on_selected: 0x163e96,
    header: 0xeaf0f6,
    on_header: 0x405267,
    selected_row: 0xe5eeff,
    hover: 0xedf3ff,
    alternate_row: 0xf8fafc,
    row_rule: 0xe9eef3,
    scroll_thumb: 0x92a3b7,
    scroll_thumb_hover: 0x687e98,
};

const DARK: Palette = Palette {
    content: 0x161e29,
    foreground: 0xe7edf6,
    muted: 0xaebdd0,
    chrome: 0x202b39,
    border: 0x3a4b60,
    sidebar_rule: 0x50647a,
    input_border: 0x697f99,
    primary: 0x9cbbff,
    on_primary: 0x101b2b,
    primary_hover: 0xb6cdff,
    primary_active: 0x86a8f6,
    selected: 0x2b4162,
    on_selected: 0xd5e4ff,
    header: 0x273546,
    on_header: 0xc5d1e1,
    selected_row: 0x263b57,
    hover: 0x223247,
    alternate_row: 0x1a2431,
    row_rule: 0x2a3849,
    scroll_thumb: 0x7288a3,
    scroll_thumb_hover: 0x9bb0ca,
};

pub(super) fn apply(preference: ThemePreference, window: &Window, cx: &mut App) {
    let native = match preference {
        ThemePreference::System => None,
        ThemePreference::Light => Some(WindowAppearance::Light),
        ThemePreference::Dark => Some(WindowAppearance::Dark),
    };
    cx.set_window_appearance(native);
    let mode = ThemeMode::from(native.unwrap_or_else(|| window.appearance()));
    install(mode, cx);
    apply_caption(window, mode);
}

pub(super) fn system_changed(preference: ThemePreference, window: &Window, cx: &mut App) {
    let mode = match preference {
        ThemePreference::System => ThemeMode::from(window.appearance()),
        ThemePreference::Light => ThemeMode::Light,
        ThemePreference::Dark => ThemeMode::Dark,
    };
    if cx.theme().mode != mode {
        install(mode, cx);
    }
    apply_caption(window, mode);
}

fn palette(mode: ThemeMode) -> &'static Palette {
    if mode.is_dark() { &DARK } else { &LIGHT }
}

pub(super) fn refresh_caption(window: &Window, cx: &App) {
    apply_caption(window, cx.theme().mode);
}

fn install(mode: ThemeMode, cx: &mut App) {
    let palette = palette(mode);
    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| {
        theme.radius = px(5.);
        if cfg!(target_os = "windows") {
            theme.font_family = "Segoe UI".into();
        }
        let colors = &mut theme.colors;
        colors.background = rgb(palette.content).into();
        colors.foreground = rgb(palette.foreground).into();
        colors.muted_foreground = rgb(palette.muted).into();
        colors.border = rgb(palette.border).into();
        colors.primary = rgb(palette.primary).into();
        colors.primary_foreground = rgb(palette.on_primary).into();
        colors.primary_hover = rgb(palette.primary_hover).into();
        colors.primary_active = rgb(palette.primary_active).into();
        colors.button_primary = colors.primary;
        colors.button_primary_foreground = colors.primary_foreground;
        colors.button_primary_hover = colors.primary_hover;
        colors.button_primary_active = colors.primary_active;
        colors.button = colors.background;
        colors.button_foreground = colors.foreground;
        colors.button_hover = rgb(palette.hover).into();
        colors.button_active = rgb(palette.selected).into();
        colors.secondary = rgb(palette.chrome).into();
        colors.secondary_foreground = colors.foreground;
        colors.popover = colors.secondary;
        colors.popover_foreground = colors.foreground;
        colors.accent = rgb(palette.selected).into();
        colors.accent_foreground = rgb(palette.on_selected).into();
        colors.sidebar = colors.secondary;
        colors.sidebar_border = rgb(palette.sidebar_rule).into();
        colors.sidebar_foreground = colors.foreground;
        colors.sidebar_primary = colors.primary;
        colors.sidebar_primary_foreground = colors.primary_foreground;
        colors.sidebar_accent = colors.accent;
        colors.sidebar_accent_foreground = colors.accent_foreground;
        colors.input = rgb(palette.input_border).into();
        colors.ring = colors.primary;
        colors.scrollbar = colors.secondary;
        colors.scrollbar_thumb = rgb(palette.scroll_thumb).into();
        colors.scrollbar_thumb_hover = rgb(palette.scroll_thumb_hover).into();
        colors.list_active = colors.accent;
        colors.list_hover = colors.button_hover;
        colors.table_head = rgb(palette.header).into();
        colors.table_head_foreground = rgb(palette.on_header).into();
        colors.table_active = rgb(palette.selected_row).into();
        colors.table_active_border = colors.primary;
        colors.table_hover = colors.button_hover;
        colors.table_even = rgb(palette.alternate_row).into();
        colors.table_row_border = rgb(palette.row_rule).into();
    });
}

#[cfg(windows)]
fn apply_caption(window: &Window, mode: ThemeMode) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::{
        Foundation::HWND,
        Graphics::Dwm::{
            DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
            DwmSetWindowAttribute,
        },
    };

    let Ok(handle) = HasWindowHandle::window_handle(window) else { return; };
    let RawWindowHandle::Win32(raw) = handle.as_raw() else { return; };
    let hwnd = HWND(raw.hwnd.get() as *mut _);
    let palette = palette(mode);
    let frame_color = if window.is_window_active() { palette.input_border } else { palette.sidebar_rule };
    let attributes = [
        (DWMWA_USE_IMMERSIVE_DARK_MODE, u32::from(mode.is_dark())),
        (DWMWA_CAPTION_COLOR, colorref(palette.chrome)),
        (DWMWA_TEXT_COLOR, colorref(palette.foreground)),
        (DWMWA_BORDER_COLOR, colorref(frame_color)),
    ];
    for (attribute, value) in attributes {
        // The borrowed window handle stays valid for the call. Each attribute
        // takes a 32-bit BOOL or COLORREF. Older Windows versions can reject
        // caption colors and keep their native chrome.
        let _ = unsafe {
            DwmSetWindowAttribute(hwnd, attribute, std::ptr::from_ref(&value).cast(), size_of::<u32>() as u32)
        };
    }
}

#[cfg(windows)]
const fn colorref(rgb: u32) -> u32 {
    ((rgb & 0xff) << 16) | (rgb & 0xff00) | ((rgb >> 16) & 0xff)
}

#[cfg(not(windows))]
fn apply_caption(_: &Window, _: ThemeMode) {}

#[cfg(test)]
mod tests {
    use super::{DARK, LIGHT};

    #[test]
    fn text_and_field_outlines_keep_contrast_in_both_palettes() {
        for palette in [&LIGHT, &DARK] {
            assert!(contrast(palette.foreground, palette.chrome) >= 4.5);
            assert!(contrast(palette.on_header, palette.header) >= 4.5);
            assert!(contrast(palette.on_primary, palette.primary) >= 4.5);
            assert!(contrast(palette.input_border, palette.chrome) >= 3.);
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_caption_color_uses_colorref_channel_order() {
        assert_eq!(super::colorref(0x123456), 0x00563412);
    }

    fn contrast(first: u32, second: u32) -> f64 {
        let a = luminance(first);
        let b = luminance(second);
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    fn luminance(rgb: u32) -> f64 {
        [(16, 0.2126), (8, 0.7152), (0, 0.0722)]
            .into_iter()
            .map(|(shift, weight)| {
                let component = f64::from((rgb >> shift) & 0xff) / 255.;
                let linear = if component <= 0.04045 {
                    component / 12.92
                } else {
                    ((component + 0.055) / 1.055).powf(2.4)
                };
                weight * linear
            })
            .sum()
    }
}
