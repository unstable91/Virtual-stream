//! Slint GUI App Dock + Windows 11 System Tray controller.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use crossbeam_channel::unbounded;
use slint::{
    CloseRequestResponse, ComponentHandle, Image, ModelRc, SharedString, Timer, TimerMode, VecModel,
};
use tracing::{info, warn};
use uvs_adb::discovery::{DiscoveryHandle, ServiceKind};
use uvs_adb::{AdbClient, DeviceInfo, DeviceState, PairingSession};
use uvs_proto::server_args::{ServerArgs, VideoCodecArg};
use uvs_ui::{
    AppRow, AppTile, DockWindow, SystemTray, TrayAction, badge_color_for_package,
    png_path_to_slint_image, qr_to_slint_image,
};

use crate::config::AppConfig;
use crate::icons::{
    CachedApp, icon_ico_path, icon_png_path, load_cached_apps, parse_and_cache_apps,
};
use crate::session::{LaunchOptions, SessionHost, run_server_query, run_window_session};

enum UiUpdate {
    DeviceChanged(Option<DeviceInfo>),
    AppsLoaded {
        apps: Vec<CachedApp>,
        icons_done: bool,
    },
    Status(String),
    ActiveChanged,
    PairingStatus {
        text: String,
        done: bool,
    },
}

struct DockState {
    apps: Vec<CachedApp>,
    icon_cache: HashMap<String, Image>,
    pinned: HashSet<String>,
    filter_mode: i32, // 0 = All, 1 = Pinned, 2 = User Apps
    search: String,
    active_serial: Option<String>,
    dock_visible: bool,
    config: AppConfig,
}

impl DockState {
    fn load() -> Self {
        let config = AppConfig::load();
        let pinned: HashSet<String> = config.pinned_apps.iter().cloned().collect();
        let apps = load_cached_apps();
        Self {
            apps,
            icon_cache: HashMap::new(),
            pinned,
            filter_mode: 2, // Default to User Apps so real apps appear first
            search: String::new(),
            active_serial: None,
            dock_visible: true,
            config,
        }
    }

    fn get_icon(&mut self, pkg: &str) -> Option<Image> {
        if let Some(img) = self.icon_cache.get(pkg) {
            return Some(img.clone());
        }
        let path = icon_png_path(pkg);
        if path.exists()
            && let Some(img) = png_path_to_slint_image(&path)
        {
            self.icon_cache.insert(pkg.to_string(), img.clone());
            return Some(img);
        }
        None
    }

    fn invalidate_missing_icons(&mut self) {
        // Keep already-loaded images; newly written PNGs will be picked up lazily in `get_icon`.
    }

    fn build_rows(&mut self, active_keys: &HashSet<String>) -> Vec<AppRow> {
        let q = self.search.trim().to_lowercase();
        let mut filtered: Vec<CachedApp> = self
            .apps
            .iter()
            .filter(|a| match self.filter_mode {
                1 => self.pinned.contains(&a.package_name),
                2 => !a.is_system || self.pinned.contains(&a.package_name),
                _ => true,
            })
            .filter(|a| {
                q.is_empty()
                    || a.name.to_lowercase().contains(&q)
                    || a.package_name.to_lowercase().contains(&q)
            })
            .cloned()
            .collect();

        // Pinned apps always first, then active windows, then alphabetical.
        filtered.sort_by(|a, b| {
            let ap = self.pinned.contains(&a.package_name);
            let bp = self.pinned.contains(&b.package_name);
            let aa = active_keys.contains(&a.package_name);
            let ba = active_keys.contains(&b.package_name);
            bp.cmp(&ap)
                .then_with(|| ba.cmp(&aa))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });

        let mut rows = Vec::with_capacity(filtered.len().div_ceil(4));
        for chunk in filtered.chunks(4) {
            let mut make = |app: Option<&CachedApp>| -> (AppTile, bool) {
                if let Some(a) = app {
                    let icon = self.get_icon(&a.package_name);
                    let initial = a
                        .name
                        .chars()
                        .next()
                        .unwrap_or('?')
                        .to_uppercase()
                        .to_string();
                    (
                        AppTile {
                            name: SharedString::from(&a.name),
                            package_name: SharedString::from(&a.package_name),
                            initial: SharedString::from(initial),
                            has_icon: icon.is_some(),
                            icon: icon.unwrap_or_default(),
                            pinned: self.pinned.contains(&a.package_name),
                            active: active_keys.contains(&a.package_name),
                            is_system: a.is_system,
                            badge_color: badge_color_for_package(&a.package_name),
                        },
                        true,
                    )
                } else {
                    (AppTile::default(), false)
                }
            };
            let (c0, has_c0) = make(chunk.first());
            let (c1, has_c1) = make(chunk.get(1));
            let (c2, has_c2) = make(chunk.get(2));
            let (c3, has_c3) = make(chunk.get(3));
            rows.push(AppRow {
                c0,
                has_c0,
                c1,
                has_c1,
                c2,
                has_c2,
                c3,
                has_c3,
            });
        }
        rows
    }
}

/// Run the full Windows 11 GUI App Dock + System Tray on the main thread.
pub fn run_gui(adb: AdbClient) -> Result<()> {
    let rt = Arc::new(tokio::runtime::Runtime::new()?);
    let host = SessionHost::new()?;
    let tray = match SystemTray::new() {
        Ok(t) => Some(t),
        Err(e) => {
            warn!(error = %e, "System tray icon unavailable; running standalone dock window");
            None
        }
    };

    let dock = DockWindow::new()?;
    let state = Rc::new(RefCell::new(DockState::load()));
    let (ui_tx, ui_rx) = unbounded::<UiUpdate>();

    // Populate any cached apps immediately (<50 ms startup!).
    {
        let mut st = state.borrow_mut();
        dock.set_filter_mode(st.filter_mode);
        dock.set_total_apps(st.apps.len() as i32);
        let active: HashSet<String> = host.active_keys().into_iter().collect();
        let rows = st.build_rows(&active);
        dock.set_app_rows(ModelRc::new(VecModel::from(rows)));
    }

    // Helper closure to refresh the Slint grid from DockState.
    let refresh_grid = {
        let dock_weak = dock.as_weak();
        let state = state.clone();
        let host = host.clone();
        move || {
            if let Some(d) = dock_weak.upgrade() {
                let active: HashSet<String> = host.active_keys().into_iter().collect();
                let mut st = state.borrow_mut();
                let rows = st.build_rows(&active);
                d.set_total_apps(st.apps.len() as i32);
                d.set_active_windows(active.len() as i32);
                d.set_app_rows(ModelRc::new(VecModel::from(rows)));
            }
        }
    };

    // Helper to trigger app + icon fetch from the connected phone.
    let spawn_app_sync = {
        let rt = rt.clone();
        let adb = adb.clone();
        let ui_tx = ui_tx.clone();
        move |serial: String, force_icons: bool| {
            let adb = adb.clone();
            let ui_tx = ui_tx.clone();
            rt.spawn(async move {
                // Step 1: quick metadata fetch so the app list is up to date right away.
                let _ = ui_tx.send(UiUpdate::Status("Loading apps from phone...".into()));
                if let Ok(meta_out) =
                    run_server_query(&adb, &serial, &ServerArgs::list_apps_with_icons(false)).await
                {
                    let apps = parse_and_cache_apps(&meta_out);
                    let missing_icons = force_icons
                        || apps
                            .iter()
                            .any(|a| !icon_png_path(&a.package_name).exists());
                    let _ = ui_tx.send(UiUpdate::AppsLoaded {
                        apps,
                        icons_done: !missing_icons,
                    });
                    if !missing_icons {
                        let _ =
                            ui_tx.send(UiUpdate::Status("Ready — click any app to stream".into()));
                        return;
                    }
                }

                // Step 2: fetch real 96x96 Android app icons and cache PNG + ICO locally.
                let _ = ui_tx.send(UiUpdate::Status("Caching app icons...".into()));
                match run_server_query(&adb, &serial, &ServerArgs::list_apps_with_icons(true)).await
                {
                    Ok(full_out) => {
                        let apps = parse_and_cache_apps(&full_out);
                        let _ = ui_tx.send(UiUpdate::AppsLoaded {
                            apps,
                            icons_done: true,
                        });
                        let _ = ui_tx.send(UiUpdate::Status(
                            "Ready — click any app to open its window".into(),
                        ));
                    }
                    Err(e) => {
                        let _ = ui_tx.send(UiUpdate::Status(format!("App sync error: {e}")));
                    }
                }
            });
        }
    };

    // Helper to launch an Android app (or the main phone screen when `pkg` is None).
    let launch_session = {
        let rt = rt.clone();
        let adb = adb.clone();
        let host = host.clone();
        let state = state.clone();
        let ui_tx = ui_tx.clone();
        move |pkg: Option<String>| {
            let (serial, display_name, icon_path) = {
                let st = state.borrow();
                let name = pkg.as_ref().and_then(|p| {
                    st.apps
                        .iter()
                        .find(|a| &a.package_name == p)
                        .map(|a| a.name.clone())
                });
                let ico = pkg
                    .as_ref()
                    .map(|p| icon_ico_path(p))
                    .filter(|p| p.exists());
                (st.active_serial.clone(), name, ico)
            };

            let label = display_name
                .clone()
                .or_else(|| pkg.clone())
                .unwrap_or_else(|| "Phone Screen".to_string());
            let _ = ui_tx.send(UiUpdate::Status(format!("Opening {label}...")));

            let adb = adb.clone();
            let host = host.clone();
            let ui_tx = ui_tx.clone();
            let opts = LaunchOptions {
                serial,
                package: pkg,
                display_name,
                icon_path,
                width: 1088,
                height: 2400,
                dpi: 440,
                codec: VideoCodecArg::H264,
                bit_rate: 8_000_000,
                max_fps: 60,
                video_encoder: None,
                audio: true,
                flex_display: true,
                turn_screen_off: false,
                debug_hud: false,
            };

            rt.spawn(async move {
                let _ = ui_tx.send(UiUpdate::ActiveChanged);
                // Give window creation a moment, then refresh active dot.
                let tx_ping = ui_tx.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(900)).await;
                    let _ = tx_ping.send(UiUpdate::ActiveChanged);
                });

                if let Err(e) = run_window_session(&adb, host, opts).await {
                    warn!(error = %e, "Window session failed");
                    let _ = ui_tx.send(UiUpdate::Status(format!("Launch error: {e}")));
                } else {
                    let _ = ui_tx.send(UiUpdate::Status("Ready".into()));
                }
                let _ = ui_tx.send(UiUpdate::ActiveChanged);
            });
        }
    };

    // Background device watcher + mDNS auto-connector.
    {
        let adb = adb.clone();
        let ui_tx = ui_tx.clone();
        rt.spawn(async move {
            let _ = adb.ensure_server().await;

            // Spawn mDNS wireless auto-connector.
            let adb_mdns = adb.clone();
            tokio::spawn(async move {
                if let Ok(mut disc) = DiscoveryHandle::start() {
                    while let Some(svc) = disc.rx.recv().await {
                        if svc.kind == ServiceKind::Connect {
                            let ep = svc.endpoint();
                            let _ = adb_mdns.connect_wireless(&ep).await;
                        }
                    }
                }
            });

            let mut last_serial: Option<String> = None;
            loop {
                let online = adb
                    .list_devices()
                    .await
                    .ok()
                    .and_then(|devs| devs.into_iter().find(|d| d.state == DeviceState::Device));
                let cur_serial = online.as_ref().map(|d| d.serial.clone());
                if cur_serial != last_serial {
                    last_serial = cur_serial;
                    let _ = ui_tx.send(UiUpdate::DeviceChanged(online));
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });
    }

    // ── Slint Callbacks ──────────────────────────────────────────────
    {
        let state = state.clone();
        let refresh_grid = refresh_grid.clone();
        dock.on_search_changed(move |q| {
            state.borrow_mut().search = q.to_string();
            refresh_grid();
        });
    }

    {
        let state = state.clone();
        let dock_weak = dock.as_weak();
        let refresh_grid = refresh_grid.clone();
        dock.on_filter_changed(move |mode| {
            state.borrow_mut().filter_mode = mode;
            if let Some(d) = dock_weak.upgrade() {
                d.set_filter_mode(mode);
            }
            refresh_grid();
        });
    }

    {
        let launch_session = launch_session.clone();
        dock.on_launch_app(move |pkg| {
            launch_session(Some(pkg.to_string()));
        });
    }

    {
        let launch_session = launch_session.clone();
        dock.on_launch_phone_screen(move || {
            launch_session(None);
        });
    }

    {
        let state = state.clone();
        let refresh_grid = refresh_grid.clone();
        dock.on_toggle_pin(move |pkg| {
            let pkg_s = pkg.to_string();
            {
                let mut st = state.borrow_mut();
                if st.pinned.contains(&pkg_s) {
                    st.pinned.remove(&pkg_s);
                } else {
                    st.pinned.insert(pkg_s);
                }
                st.config.pinned_apps = st.pinned.iter().cloned().collect();
                st.config.pinned_apps.sort();
                let _ = st.config.save();
            }
            refresh_grid();
        });
    }

    {
        let state = state.clone();
        let spawn_app_sync = spawn_app_sync.clone();
        let ui_tx = ui_tx.clone();
        dock.on_refresh_apps(move || {
            if let Some(serial) = state.borrow().active_serial.clone() {
                spawn_app_sync(serial, true);
            } else {
                let _ = ui_tx.send(UiUpdate::Status("No connected phone to refresh".into()));
            }
        });
    }

    let start_pairing_flow = {
        let dock_weak = dock.as_weak();
        let rt = rt.clone();
        let adb = adb.clone();
        let ui_tx = ui_tx.clone();
        move || {
            let session = PairingSession::new();
            if let Some(d) = dock_weak.upgrade() {
                d.set_show_pairing(true);
                if let Some(img) = qr_to_slint_image(&session.qr.payload) {
                    d.set_qr_image(img);
                    d.set_has_qr(true);
                }
                d.set_pairing_status(SharedString::from(format!(
                    "Scan this QR code in Wireless debugging (service {})",
                    session.qr.service_name
                )));
            }
            let adb = adb.clone();
            let ui_tx = ui_tx.clone();
            rt.spawn(async move {
                match session.wait_and_pair(&adb, Duration::from_secs(120)).await {
                    Ok(ep) => {
                        info!(endpoint = %ep, "GUI QR pairing succeeded");
                        let _ = ui_tx.send(UiUpdate::PairingStatus {
                            text: format!("Paired & connected: {ep}"),
                            done: true,
                        });
                    }
                    Err(e) => {
                        let _ = ui_tx.send(UiUpdate::PairingStatus {
                            text: format!("QR pairing did not finish: {e}"),
                            done: false,
                        });
                    }
                }
            });
        }
    };

    {
        let start_pairing_flow = start_pairing_flow.clone();
        dock.on_start_qr_pairing(start_pairing_flow);
    }

    {
        let dock_weak = dock.as_weak();
        dock.on_cancel_pairing(move || {
            if let Some(d) = dock_weak.upgrade() {
                d.set_show_pairing(false);
            }
        });
    }

    {
        let rt = rt.clone();
        let adb = adb.clone();
        let ui_tx = ui_tx.clone();
        dock.on_manual_pair(move |ep, code| {
            let ep = ep.trim().to_string();
            let code = code.trim().to_string();
            if ep.is_empty() || code.is_empty() {
                let _ = ui_tx.send(UiUpdate::PairingStatus {
                    text: "Enter both IP:PORT and 6-digit pairing code".into(),
                    done: false,
                });
                return;
            }
            let adb = adb.clone();
            let ui_tx = ui_tx.clone();
            let _ = ui_tx.send(UiUpdate::PairingStatus {
                text: format!("Pairing with {ep}..."),
                done: false,
            });
            rt.spawn(async move {
                match adb.pair_wireless(&ep, &code).await {
                    Ok(msg) => {
                        let _ = ui_tx.send(UiUpdate::PairingStatus {
                            text: format!("{msg} — connecting..."),
                            done: true,
                        });
                    }
                    Err(e) => {
                        let _ = ui_tx.send(UiUpdate::PairingStatus {
                            text: format!("Pairing failed: {e}"),
                            done: false,
                        });
                    }
                }
            });
        });
    }

    {
        let host = host.clone();
        let refresh_grid = refresh_grid.clone();
        dock.on_close_all_windows(move || {
            host.close_all();
            refresh_grid();
        });
    }

    {
        let dock_weak = dock.as_weak();
        let state = state.clone();
        dock.on_hide_to_tray(move || {
            if let Some(d) = dock_weak.upgrade() {
                let _ = d.hide();
                state.borrow_mut().dock_visible = false;
            }
        });
    }

    // Intercept window X button: hide to tray if tray is active (keeps Android windows alive!).
    if tray.is_some() {
        let state = state.clone();
        dock.window().on_close_requested(move || {
            state.borrow_mut().dock_visible = false;
            CloseRequestResponse::HideWindow
        });
    }

    // ── Periodic UI Pump (80 ms): drain background events & tray clicks ──
    let pump_timer = Timer::default();
    {
        let dock_weak = dock.as_weak();
        let state = state.clone();
        let host = host.clone();
        let refresh_grid = refresh_grid.clone();
        let spawn_app_sync = spawn_app_sync.clone();
        let launch_session = launch_session.clone();
        let start_pairing_flow = start_pairing_flow.clone();

        pump_timer.start(TimerMode::Repeated, Duration::from_millis(80), move || {
            if let Some(t) = &tray
                && let Some(action) = t.poll_action()
            {
                match action {
                    TrayAction::ToggleDock => {
                        if let Some(d) = dock_weak.upgrade() {
                            let vis = state.borrow().dock_visible;
                            if vis {
                                let _ = d.hide();
                                state.borrow_mut().dock_visible = false;
                            } else {
                                let _ = d.show();
                                state.borrow_mut().dock_visible = true;
                            }
                        }
                    }
                    TrayAction::ShowPairing => {
                        if let Some(d) = dock_weak.upgrade() {
                            let _ = d.show();
                            state.borrow_mut().dock_visible = true;
                        }
                        start_pairing_flow();
                    }
                    TrayAction::LaunchPhoneScreen => {
                        launch_session(None);
                    }
                    TrayAction::Quit => {
                        host.shutdown();
                        let _ = slint::quit_event_loop();
                        return;
                    }
                }
            }

            let mut need_grid = false;
            while let Ok(upd) = ui_rx.try_recv() {
                let Some(d) = dock_weak.upgrade() else {
                    break;
                };
                match upd {
                    UiUpdate::DeviceChanged(Some(dev)) => {
                        let model = dev.model.clone().unwrap_or_else(|| dev.serial.clone());
                        let mode = if dev.is_wireless() {
                            "Wireless Debugging"
                        } else {
                            "USB Debugging"
                        };
                        d.set_device_connected(true);
                        d.set_device_name(SharedString::from(model));
                        d.set_device_detail(SharedString::from(format!("{mode} • {}", dev.serial)));
                        d.set_show_pairing(false);
                        d.set_loading_apps(true);
                        state.borrow_mut().active_serial = Some(dev.serial.clone());
                        spawn_app_sync(dev.serial, false);
                    }
                    UiUpdate::DeviceChanged(None) => {
                        d.set_device_connected(false);
                        d.set_device_name(SharedString::from("UnstableVS"));
                        d.set_device_detail(SharedString::from(
                            "Connect USB or click Pair for Wireless Debugging",
                        ));
                        d.set_loading_apps(false);
                        state.borrow_mut().active_serial = None;
                    }
                    UiUpdate::AppsLoaded { apps, icons_done } => {
                        {
                            let mut st = state.borrow_mut();
                            st.apps = apps;
                            st.invalidate_missing_icons();
                        }
                        d.set_loading_apps(!icons_done);
                        need_grid = true;
                    }
                    UiUpdate::Status(msg) => {
                        d.set_status_text(SharedString::from(msg));
                    }
                    UiUpdate::ActiveChanged => {
                        need_grid = true;
                    }
                    UiUpdate::PairingStatus { text, done } => {
                        d.set_pairing_status(SharedString::from(text));
                        if done {
                            d.set_show_pairing(false);
                        }
                    }
                }
            }
            if need_grid {
                refresh_grid();
            }
        });
    }

    // Show the dock window immediately and keep the event loop alive when hidden to tray.
    dock.show()?;
    let _ = slint::run_event_loop_until_quit();

    drop(pump_timer);
    host.shutdown();
    Ok(())
}
