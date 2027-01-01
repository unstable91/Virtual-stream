//! Slint App Dock UI, QR code image renderer, icon loader, and Windows 11 System Tray icon.

use std::path::Path;

use qrcode::QrCode;
use slint::{Color, Image, Rgba8Pixel, SharedPixelBuffer};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

slint::include_modules!();

/// Render a QR code payload into a crisp black-on-white `slint::Image`.
pub fn qr_to_slint_image(payload: &str) -> Option<Image> {
    let code = QrCode::new(payload.as_bytes()).ok()?;
    let width = code.width();
    let quiet = 2usize;
    let total = width + quiet * 2;
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(total as u32, total as u32);
    let pixels = buf.make_mut_slice();
    for p in pixels.iter_mut() {
        *p = Rgba8Pixel::new(255, 255, 255, 255);
    }
    for y in 0..width {
        for x in 0..width {
            if code[(x, y)] == qrcode::Color::Dark {
                let idx = (y + quiet) * total + (x + quiet);
                pixels[idx] = Rgba8Pixel::new(15, 18, 25, 255);
            }
        }
    }
    Some(Image::from_rgba8(buf))
}

/// Convert raw RGBA8 pixel bytes into a `slint::Image`.
pub fn rgba_to_slint_image(rgba: &[u8], width: u32, height: u32) -> Image {
    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(rgba, width, height);
    Image::from_rgba8(buf)
}

/// Load a cached PNG icon into a `slint::Image`.
pub fn png_path_to_slint_image(path: &Path) -> Option<Image> {
    let img = image::open(path).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(img.as_raw(), w, h);
    Some(Image::from_rgba8(buf))
}

/// Deterministic pleasant badge color for apps whose icon hasn't loaded yet.
pub fn badge_color_for_package(pkg: &str) -> Color {
    const PALETTE: [(u8, u8, u8); 8] = [
        (37, 99, 235),  // blue
        (16, 185, 129), // emerald
        (139, 92, 246), // violet
        (245, 158, 11), // amber
        (236, 72, 153), // pink
        (6, 182, 212),  // cyan
        (239, 68, 68),  // red
        (99, 102, 241), // indigo
    ];
    let hash = pkg.bytes().fold(0usize, |acc, b| {
        acc.wrapping_mul(31).wrapping_add(b as usize)
    });
    let (r, g, b) = PALETTE[hash % PALETTE.len()];
    Color::from_rgb_u8(r, g, b)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ToggleDock,
    ShowPairing,
    LaunchPhoneScreen,
    Quit,
}

pub struct SystemTray {
    _tray: TrayIcon,
    open_id: String,
    phone_id: String,
    pair_id: String,
    quit_id: String,
}

impl SystemTray {
    /// Create the Windows 11 system tray icon & context menu using a custom RGBA logo.
    pub fn new_with_icon(rgba: Vec<u8>, size: u32) -> Result<Self, String> {
        let icon = Icon::from_rgba(rgba, size, size).map_err(|e| e.to_string())?;
        Self::build_with_icon(icon)
    }

    /// Create the Windows 11 system tray icon & context menu.
    pub fn new() -> Result<Self, String> {
        let icon = build_tray_icon_rgba()?;
        Self::build_with_icon(icon)
    }

    fn build_with_icon(icon: Icon) -> Result<Self, String> {
        let menu = Menu::new();
        let open_item = MenuItem::new("Open App Dock", true, None);
        let phone_item = MenuItem::new("Open Phone Screen", true, None);
        let pair_item = MenuItem::new("Pair Android Phone...", true, None);
        let quit_item = MenuItem::new("Quit Virtual Stream", true, None);

        let open_id = open_item.id().0.clone();
        let phone_id = phone_item.id().0.clone();
        let pair_id = pair_item.id().0.clone();
        let quit_id = quit_item.id().0.clone();

        let _ = menu.append(&open_item);
        let _ = menu.append(&phone_item);
        let _ = menu.append(&pair_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&quit_item);

        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Virtual Stream — Mirror & Control Phone")
            .with_icon(icon)
            .build()
            .map_err(|e| e.to_string())?;

        Ok(Self {
            _tray: tray,
            open_id,
            phone_id,
            pair_id,
            quit_id,
        })
    }

    /// Non-blocking poll for tray click or context-menu actions.
    pub fn poll_action(&self) -> Option<TrayAction> {
        if let Ok(ev) = MenuEvent::receiver().try_recv() {
            let id = &ev.id.0;
            if id == &self.open_id {
                return Some(TrayAction::ToggleDock);
            } else if id == &self.phone_id {
                return Some(TrayAction::LaunchPhoneScreen);
            } else if id == &self.pair_id {
                return Some(TrayAction::ShowPairing);
            } else if id == &self.quit_id {
                return Some(TrayAction::Quit);
            }
        }
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                return Some(TrayAction::ToggleDock);
            }
        }
        None
    }
}

/// Generate a crisp 32x32 RGBA rounded-phone icon in memory for the Windows system tray.
fn build_tray_icon_rgba() -> Result<Icon, String> {
    const S: usize = 32;
    let mut rgba = vec![0u8; S * S * 4];
    for y in 0..S {
        for x in 0..S {
            let idx = (y * S + x) * 4;
            // Rounded blue tile background (2..30)
            let in_tile = (2..30).contains(&x) && (2..30).contains(&y);
            let corner_cut = !(5..27).contains(&x) && !(5..27).contains(&y);
            if in_tile && !corner_cut {
                // Smooth indigo-to-cyan gradient
                let r = (37 + (x * 22 / S)) as u8;
                let g = (99 + (y * 90 / S)) as u8;
                let b = 235u8;
                rgba[idx] = r;
                rgba[idx + 1] = g;
                rgba[idx + 2] = b;
                rgba[idx + 3] = 255;

                // White stylized phone outline inside (x: 10..22, y: 6..26)
                let on_frame = ((x == 10 || x == 21) && (6..=25).contains(&y))
                    || ((y == 6 || y == 25) && (10..=21).contains(&x));
                let home_pill = y == 23 && (14..=17).contains(&x);
                if on_frame || home_pill {
                    rgba[idx] = 255;
                    rgba[idx + 1] = 255;
                    rgba[idx + 2] = 255;
                    rgba[idx + 3] = 255;
                }
            }
        }
    }
    Icon::from_rgba(rgba, S as u32, S as u32).map_err(|e| e.to_string())
}
