//! Direct Phone Streaming GUI Controller + On-Demand Settings / Pair / Pop-out Apps Popup.
//!
//! Opening `unstablevs.exe` immediately connects to your Android phone and starts streaming
//! its screen in a native Win32/D3D11VA window (full control to open/close any app directly).
//! Clicking the small `⚙` icon on the bottom bar opens the Settings / Pair / Pop-out Apps popup.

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
use uvs_adb::protocol::{detect_windows_gateway_ips, probe_tcp_endpoint};
use uvs_adb::{AdbClient, DeviceInfo, DeviceState, PairingSession};
use uvs_proto::server_args::{ServerArgs, VideoCodecArg};
use uvs_ui::{
    AppRow, AppTile, DockWindow, SystemTray, TrayAction, badge_color_for_package,
    png_path_to_slint_image, qr_to_slint_image, rgba_to_slint_image,
};

use crate::config::AppConfig;
use crate::icons::{
    CachedApp, icon_ico_path, icon_png_path, load_cached_apps, parse_and_cache_apps,
};
use crate::session::{LaunchOptions, SessionHost, run_server_query, run_window_session};

enum UiUpdate {
    DeviceChanged(Option<DeviceInfo>),
    DeviceUnauthorized(String),
    AppsLoaded {
        apps: Vec<CachedApp>,
        icons_done: bool,
    },
    Status(String),
    SessionStarted,
    SessionEnded,
    PairingStatus {
        text: String,
        done: bool,
    },
    TcpipStatus {
        text: String,
        endpoint: Option<String>,
        switch_to_wireless: Option<String>,
    },
    AdbDownloadProgress {
        text: String,
        fraction: f32,
    },
    AdbDownloadFinished(Result<std::path::PathBuf, String>),
}

struct GuiState {
    apps: Vec<CachedApp>,
    icon_cache: HashMap<String, Image>,
    pinned: HashSet<String>,
    filter_mode: i32,
    search: String,
    active_serial: Option<String>,
    settings_visible: bool,
    auto_started_once: bool,
    apps_synced_for_serial: Option<String>,
    ever_had_window: bool,
    config: AppConfig,
}

impl GuiState {
    fn load() -> Self {
        let config = AppConfig::load();
        let pinned: HashSet<String> = config.pinned_apps.iter().cloned().collect();
        let apps = load_cached_apps();
        Self {
            apps,
            icon_cache: HashMap::new(),
            pinned,
            filter_mode: 2,
            search: String::new(),
            active_serial: None,
            settings_visible: false,
            auto_started_once: false,
            apps_synced_for_serial: None,
            ever_had_window: false,
            config,
        }
    }

    fn codec_arg(&self) -> VideoCodecArg {
        match self.config.default_codec.as_str() {
            "h265" | "hevc" => VideoCodecArg::H265,
            "av1" => VideoCodecArg::Av1,
            _ => VideoCodecArg::H264,
        }
    }

    fn resolution_dims(&self) -> (u32, u32, u32) {
        if self.config.resolution_preset == "1080p" {
            // Stay <= 2176px height (MediaTek C2MtkVenc hardware encoder limit).
            (960, 2112, 400)
        } else {
            (720, 1600, 300)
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

pub fn run_gui(adb: AdbClient) -> Result<()> {
    let Some(_single_instance) = uvs_win::acquire_single_instance() else {
        info!("UnstableVS is already running; focused existing instance and exiting");
        return Ok(());
    };

    let rt = Arc::new(tokio::runtime::Runtime::new()?);
    let host = SessionHost::new()?;
    let (settings_tx, settings_rx) = unbounded::<()>();
    host.set_settings_callback(settings_tx);
    let activate_rx = host.win_mgr.activate_events();

    let tray_rgba = uvs_win::brand::render_logo_rgba(32);
    let tray = match SystemTray::new_with_icon(tray_rgba, 32) {
        Ok(t) => Some(t),
        Err(e) => {
            warn!(error = %e, "System tray icon unavailable");
            None
        }
    };

    let dock = DockWindow::new()?;
    let logo_64 = uvs_win::brand::render_logo_rgba(64);
    dock.set_brand_logo(rgba_to_slint_image(&logo_64, 64, 64));
    dock.set_has_brand_logo(true);
    let state = Rc::new(RefCell::new(GuiState::load()));
    let (ui_tx, ui_rx) = unbounded::<UiUpdate>();

    // Sync initial settings widgets from persisted config.toml.
    {
        let mut st = state.borrow_mut();
        if let Some(custom_adb) = st.config.custom_adb_path.as_deref() {
            let p = std::path::PathBuf::from(custom_adb);
            if p.is_file() {
                adb.set_adb_binary(Some(p));
            }
        }
        let resolved_adb = adb.resolved_adb_path();
        dock.set_app_version(SharedString::from(env!("CARGO_PKG_VERSION")));
        dock.set_adb_available(resolved_adb.is_some());
        dock.set_wizard_step(if resolved_adb.is_some() { 1 } else { 0 });
        dock.set_adb_path_display(SharedString::from(
            resolved_adb
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "Not installed yet".to_string()),
        ));
        dock.set_ffmpeg_override_path(SharedString::from(
            uvs_media::ffmpeg_override_dir().display().to_string(),
        ));
        dock.set_resolution_idx(if st.config.resolution_preset == "1080p" {
            1
        } else {
            0
        });
        dock.set_codec_idx(if st.config.default_codec == "h265" {
            1
        } else {
            0
        });
        dock.set_bitrate_mbps((st.config.default_bitrate / 1_000_000).clamp(4, 12) as i32);
        dock.set_max_fps(if st.config.max_fps <= 30 { 30 } else { 60 });
        dock.set_smooth_video(st.config.smooth_video);
        dock.set_virtual_display_mode(st.config.virtual_display_mode);
        dock.set_audio_enabled(st.config.audio_enabled);
        dock.set_clipboard_sync(st.config.clipboard_sync);
        host.set_clipboard_sync(st.config.clipboard_sync);
        dock.set_keep_phone_on_top(st.config.always_on_top);
        dock.set_turn_screen_off(st.config.turn_screen_off);
        dock.set_debug_hud(st.config.debug_hud);
        if let Some(ep) = &st.config.last_tcpip_endpoint {
            dock.set_tcpip_endpoint(SharedString::from(ep));
            dock.set_tcpip_status(SharedString::from(format!(
                "Saved wireless target: {ep} (auto-connects on hotspot/Wi-Fi)"
            )));
        }
        dock.set_filter_mode(st.filter_mode);
        dock.set_total_apps(st.apps.len() as i32);
        let active: HashSet<String> = host.active_keys().into_iter().collect();
        let rows = st.build_rows(&active);
        dock.set_app_rows(ModelRc::new(VecModel::from(rows)));
    }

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

    // Sync apps + icons lazily (only when user opens Pop-out Apps tab or clicks Refresh).
    let spawn_app_sync = {
        let rt = rt.clone();
        let adb = adb.clone();
        let ui_tx = ui_tx.clone();
        move |serial: String, force_icons: bool| {
            let adb = adb.clone();
            let ui_tx = ui_tx.clone();
            rt.spawn(async move {
                let _ = ui_tx.send(UiUpdate::Status("Syncing apps...".into()));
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
                        let _ = ui_tx.send(UiUpdate::Status("Ready".into()));
                        return;
                    }
                }
                if let Ok(full_out) =
                    run_server_query(&adb, &serial, &ServerArgs::list_apps_with_icons(true)).await
                {
                    let apps = parse_and_cache_apps(&full_out);
                    let _ = ui_tx.send(UiUpdate::AppsLoaded {
                        apps,
                        icons_done: true,
                    });
                    let _ = ui_tx.send(UiUpdate::Status("Ready".into()));
                }
            });
        }
    };

    let launch_session = {
        let rt = rt.clone();
        let adb = adb.clone();
        let host = host.clone();
        let state = state.clone();
        let ui_tx = ui_tx.clone();
        move |pkg: Option<String>| {
            let opts = {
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
                let (w, h, dpi) = st.resolution_dims();
                LaunchOptions {
                    serial: st.active_serial.clone(),
                    package: pkg,
                    display_name: name,
                    icon_path: ico,
                    width: w,
                    height: h,
                    dpi,
                    codec: st.codec_arg(),
                    bit_rate: st.config.default_bitrate,
                    max_fps: st.config.max_fps,
                    video_encoder: None,
                    virtual_display: st.config.virtual_display_mode,
                    audio: st.config.audio_enabled,
                    smooth_video: st.config.smooth_video,
                    flex_display: false,
                    always_on_top: st.config.always_on_top,
                    turn_screen_off: st.config.turn_screen_off,
                    debug_hud: st.config.debug_hud,
                }
            };

            let key = opts.session_key();
            if host.is_active(&key) {
                return;
            }

            let adb = adb.clone();
            let host = host.clone();
            let ui_tx = ui_tx.clone();
            rt.spawn(async move {
                let tx_ping = ui_tx.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(900)).await;
                    let _ = tx_ping.send(UiUpdate::SessionStarted);
                });

                if let Err(e) = run_window_session(&adb, host, opts).await {
                    warn!(error = %e, "Streaming session failed");
                    let _ = ui_tx.send(UiUpdate::Status(format!("Stream error: {e}")));
                }
                let _ = ui_tx.send(UiUpdate::SessionEnded);
            });
        }
    };

    let start_pairing_flow = {
        let dock_weak = dock.as_weak();
        let rt = rt.clone();
        let adb = adb.clone();
        let ui_tx = ui_tx.clone();
        move || {
            let session = PairingSession::new();
            if let Some(d) = dock_weak.upgrade() {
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
                            text: format!("Waiting for phone: {e}"),
                            done: false,
                        });
                    }
                }
            });
        }
    };

    // Background device watcher + mDNS auto-connector.
    {
        let adb = adb.clone();
        let ui_tx = ui_tx.clone();
        rt.spawn(async move {
            let _ = adb.ensure_server().await;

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

            let mut last_state: Option<(bool, Option<String>)> = None;
            let mut first_check = true;
            loop {
                if !adb.is_adb_available() {
                    let cur = (false, None);
                    if first_check || last_state.as_ref() != Some(&cur) {
                        first_check = false;
                        last_state = Some(cur);
                        let _ = ui_tx.send(UiUpdate::DeviceChanged(None));
                    }
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }

                let devs = adb.list_devices().await.unwrap_or_default();
                let mut online = {
                    let ready: Vec<DeviceInfo> = devs
                        .iter()
                        .filter(|d| d.state == DeviceState::Device)
                        .cloned()
                        .collect();
                    ready
                        .iter()
                        .find(|d| d.is_wireless())
                        .or_else(|| ready.first())
                        .cloned()
                };
                let unauthorized_serial = if online.is_none() {
                    devs.iter()
                        .find(|d| {
                            matches!(
                                d.state,
                                DeviceState::Unauthorized | DeviceState::Authorizing
                            )
                        })
                        .map(|d| d.serial.clone())
                } else {
                    None
                };

                if online.is_none() && unauthorized_serial.is_none() {
                    let mut candidates: Vec<String> = Vec::new();
                    if let Some(saved) = AppConfig::load().last_tcpip_endpoint {
                        candidates.push(saved);
                    }
                    for gw in detect_windows_gateway_ips().await {
                        let ep = format!("{gw}:5555");
                        if !candidates.contains(&ep) {
                            candidates.push(ep);
                        }
                    }
                    for ep in candidates {
                        if probe_tcp_endpoint(&ep, Duration::from_millis(600)).await
                            && adb.connect_wireless(&ep).await.is_ok()
                        {
                            online = adb.list_devices().await.ok().and_then(|dlist| {
                                dlist.into_iter().find(|d| d.state == DeviceState::Device)
                            });
                            if online.is_some() {
                                break;
                            }
                        }
                    }
                }

                if let Some(dev) = online {
                    let cur = (false, Some(dev.serial.clone()));
                    if first_check || last_state.as_ref() != Some(&cur) {
                        first_check = false;
                        last_state = Some(cur);
                        let _ = ui_tx.send(UiUpdate::DeviceChanged(Some(dev)));
                    }
                } else if let Some(unauth) = unauthorized_serial {
                    let cur = (true, Some(unauth.clone()));
                    if first_check || last_state.as_ref() != Some(&cur) {
                        first_check = false;
                        last_state = Some(cur);
                        let _ = ui_tx.send(UiUpdate::DeviceUnauthorized(unauth));
                    }
                } else {
                    let cur = (false, None);
                    if first_check || last_state.as_ref() != Some(&cur) {
                        first_check = false;
                        last_state = Some(cur);
                        let _ = ui_tx.send(UiUpdate::DeviceChanged(None));
                    }
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
    }

    // ── Slint Callbacks ──────────────────────────────────────────────
    {
        let state = state.clone();
        let spawn_app_sync = spawn_app_sync.clone();
        dock.on_tab_changed(move |tab| {
            if tab == 2 {
                let (serial, need_sync) = {
                    let st = state.borrow();
                    let need =
                        st.active_serial.is_some() && st.apps_synced_for_serial != st.active_serial;
                    (st.active_serial.clone(), need)
                };
                if need_sync && let Some(s) = serial {
                    state.borrow_mut().apps_synced_for_serial = Some(s.clone());
                    spawn_app_sync(s, false);
                }
            }
        });
    }

    {
        let dock_weak = dock.as_weak();
        let state = state.clone();
        let host = host.clone();
        let launch_session = launch_session.clone();
        dock.on_apply_settings(move || {
            if let Some(d) = dock_weak.upgrade() {
                let mut st = state.borrow_mut();
                st.config.resolution_preset = if d.get_resolution_idx() == 1 {
                    "1080p".into()
                } else {
                    "720p".into()
                };
                st.config.default_codec = if d.get_codec_idx() == 1 {
                    "h265".into()
                } else {
                    "h264".into()
                };
                st.config.default_bitrate = (d.get_bitrate_mbps().clamp(4, 12) as u32) * 1_000_000;
                st.config.max_fps = if d.get_max_fps() <= 30 { 30 } else { 60 };
                st.config.smooth_video = d.get_smooth_video();
                st.config.virtual_display_mode = d.get_virtual_display_mode();
                st.config.audio_enabled = d.get_audio_enabled();
                st.config.clipboard_sync = d.get_clipboard_sync();
                host.set_clipboard_sync(st.config.clipboard_sync);
                st.config.always_on_top = d.get_keep_phone_on_top();
                st.config.turn_screen_off = d.get_turn_screen_off();
                st.config.debug_hud = d.get_debug_hud();
                let _ = st.config.save();
                d.set_status_text(SharedString::from("Settings saved — restarting stream..."));
            }
            // Restart the main phone stream with the new settings.
            host.close_key("__phone_screen__");
            std::thread::sleep(Duration::from_millis(200));
            launch_session(None);
        });
    }

    {
        let state = state.clone();
        let host = host.clone();
        dock.on_clipboard_sync_changed(move |enabled| {
            {
                let mut st = state.borrow_mut();
                st.config.clipboard_sync = enabled;
                let _ = st.config.save();
            }
            host.set_clipboard_sync(enabled);
        });
    }

    {
        let state = state.clone();
        let host = host.clone();
        dock.on_always_on_top_changed(move |topmost| {
            {
                let mut st = state.borrow_mut();
                st.config.always_on_top = topmost;
                let _ = st.config.save();
            }
            host.set_always_on_top(topmost);
        });
    }

    {
        let launch_session = launch_session.clone();
        let dock_weak = dock.as_weak();
        let state = state.clone();
        dock.on_launch_phone_screen(move || {
            launch_session(None);
            if let Some(d) = dock_weak.upgrade() {
                let _ = d.hide();
                state.borrow_mut().settings_visible = false;
            }
        });
    }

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
                let _ = ui_tx.send(UiUpdate::Status("No connected phone".into()));
            }
        });
    }

    // ── Hotspot / Wi-Fi TCP 5555 Callbacks ───────────────────────────
    {
        let rt = rt.clone();
        let adb = adb.clone();
        let ui_tx = ui_tx.clone();
        dock.on_enable_tcpip_5555(move || {
            let adb = adb.clone();
            let ui_tx = ui_tx.clone();
            let _ = ui_tx.send(UiUpdate::TcpipStatus {
                text: "Detecting phone IP & enabling ADB TCP port 5555...".into(),
                endpoint: None,
                switch_to_wireless: None,
            });
            rt.spawn(async move {
                let devs = match adb.list_devices().await {
                    Ok(d) => d,
                    Err(e) => {
                        let _ = ui_tx.send(UiUpdate::TcpipStatus {
                            text: format!("ADB error: {e}"),
                            endpoint: None,
                            switch_to_wireless: None,
                        });
                        return;
                    }
                };
                let target = devs
                    .iter()
                    .find(|d| d.state == DeviceState::Device && !d.is_wireless())
                    .or_else(|| devs.iter().find(|d| d.state == DeviceState::Device));
                let Some(dev) = target else {
                    let _ = ui_tx.send(UiUpdate::TcpipStatus {
                        text: "Plug in your phone via USB first, then click Enable Wireless (5555)."
                            .into(),
                        endpoint: None,
                        switch_to_wireless: None,
                    });
                    return;
                };

                let ips = adb
                    .detect_device_wireless_ips(&dev.serial)
                    .await
                    .unwrap_or_default();
                let Some((iface, ip)) = ips.first().cloned() else {
                    let _ = ui_tx.send(UiUpdate::TcpipStatus {
                        text: "No hotspot or Wi-Fi IP found on phone. Turn on Mobile Hotspot or Wi-Fi first."
                            .into(),
                        endpoint: None,
                        switch_to_wireless: None,
                    });
                    return;
                };

                if let Err(e) = adb.enable_tcpip(&dev.serial, 5555).await {
                    let _ = ui_tx.send(UiUpdate::TcpipStatus {
                        text: format!("adb tcpip 5555 failed: {e}"),
                        endpoint: None,
                        switch_to_wireless: None,
                    });
                    return;
                }

                tokio::time::sleep(Duration::from_millis(1200)).await;
                let endpoint = format!("{ip}:5555");
                let mut connected = false;
                let mut last_err = String::new();
                for _ in 0..4 {
                    match adb.connect_wireless(&endpoint).await {
                        Ok(_) => {
                            connected = true;
                            break;
                        }
                        Err(e) => {
                            last_err = e.to_string();
                            tokio::time::sleep(Duration::from_millis(700)).await;
                        }
                    }
                }

                if connected {
                    info!(%endpoint, %iface, "ADB TCP/IP 5555 wireless connected");
                    let _ = ui_tx.send(UiUpdate::TcpipStatus {
                        text: format!(
                            "Connected wirelessly to {endpoint} ({iface}) — you can unplug USB now!"
                        ),
                        endpoint: Some(endpoint.clone()),
                        switch_to_wireless: Some(endpoint),
                    });
                } else {
                    let _ = ui_tx.send(UiUpdate::TcpipStatus {
                        text: format!(
                            "Port 5555 enabled on {ip} ({iface}), but PC could not reach {endpoint}: {last_err}. Make sure PC is joined to the phone's hotspot/Wi-Fi."
                        ),
                        endpoint: Some(endpoint),
                        switch_to_wireless: None,
                    });
                }
            });
        });
    }

    {
        let rt = rt.clone();
        let adb = adb.clone();
        let ui_tx = ui_tx.clone();
        dock.on_connect_tcpip(move |ep| {
            let mut target = ep.trim().to_string();
            if target.is_empty() {
                let _ = ui_tx.send(UiUpdate::TcpipStatus {
                    text: "Enter phone IP (e.g. 192.168.43.1:5555)".into(),
                    endpoint: None,
                    switch_to_wireless: None,
                });
                return;
            }
            if !target.contains(':') {
                target.push_str(":5555");
            }
            let adb = adb.clone();
            let ui_tx = ui_tx.clone();
            let _ = ui_tx.send(UiUpdate::TcpipStatus {
                text: format!("Connecting to {target}..."),
                endpoint: Some(target.clone()),
                switch_to_wireless: None,
            });
            rt.spawn(async move {
                match adb.connect_wireless(&target).await {
                    Ok(_) => {
                        let _ = ui_tx.send(UiUpdate::TcpipStatus {
                            text: format!("Connected wirelessly to {target}!"),
                            endpoint: Some(target.clone()),
                            switch_to_wireless: Some(target),
                        });
                    }
                    Err(e) => {
                        let _ = ui_tx.send(UiUpdate::TcpipStatus {
                            text: format!("Could not connect to {target}: {e}"),
                            endpoint: Some(target),
                            switch_to_wireless: None,
                        });
                    }
                }
            });
        });
    }

    {
        let rt = rt.clone();
        let adb = adb.clone();
        let state = state.clone();
        let ui_tx = ui_tx.clone();
        dock.on_disable_tcpip_usb(move || {
            let saved_ep = {
                let mut st = state.borrow_mut();
                let ep = st.config.last_tcpip_endpoint.take();
                let _ = st.config.save();
                ep
            };
            let serial = state.borrow().active_serial.clone();
            let adb = adb.clone();
            let ui_tx = ui_tx.clone();
            rt.spawn(async move {
                if let Some(s) = serial {
                    let _ = adb.disable_tcpip_usb(&s).await;
                }
                if let Some(ep) = saved_ep {
                    let _ = adb.disconnect_wireless(&ep).await;
                }
                let _ = ui_tx.send(UiUpdate::TcpipStatus {
                    text: "Switched back to USB-only mode (TCP port 5555 closed).".into(),
                    endpoint: Some(String::new()),
                    switch_to_wireless: None,
                });
            });
        });
    }

    dock.on_start_qr_pairing(start_pairing_flow.clone());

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

    // ── Store-Compliant Official ADB Consent Download & About Callbacks ──
    {
        let dock_weak = dock.as_weak();
        let rt = rt.clone();
        let ui_tx = ui_tx.clone();
        dock.on_download_official_adb(move || {
            if let Some(d) = dock_weak.upgrade() {
                if d.get_adb_downloading() {
                    return;
                }
                d.set_adb_downloading(true);
                d.set_adb_download_progress(0.05);
                d.set_adb_download_status(SharedString::from(
                    "Connecting to Google (dl.google.com)...",
                ));
            }
            let ui_tx = ui_tx.clone();
            rt.spawn_blocking(move || {
                let dest = uvs_adb::managed_platform_tools_dir();
                let mut last_pct: u64 = 999;
                let res = uvs_adb::download_and_install_platform_tools(&dest, |done, total| {
                    let mb_done = done as f64 / (1024.0 * 1024.0);
                    if let Some(tot) = total {
                        let pct = ((done * 100) / tot.max(1)).min(100);
                        if pct != last_pct && (pct == 100 || pct % 3 == 0) {
                            last_pct = pct;
                            let mb_tot = tot as f64 / (1024.0 * 1024.0);
                            let _ = ui_tx.send(UiUpdate::AdbDownloadProgress {
                                text: format!(
                                    "Downloading connection driver: {mb_done:.1} / {mb_tot:.1} MB ({pct}%)"
                                ),
                                fraction: (done as f32 / tot.max(1) as f32).clamp(0.05, 1.0),
                            });
                        }
                    } else if done / (256 * 1024) != last_pct {
                        last_pct = done / (256 * 1024);
                        let _ = ui_tx.send(UiUpdate::AdbDownloadProgress {
                            text: format!("Downloading connection driver: {mb_done:.1} MB..."),
                            fraction: ((mb_done as f32) / 8.0).clamp(0.05, 0.95),
                        });
                    }
                });
                let _ = ui_tx.send(UiUpdate::AdbDownloadFinished(
                    res.map_err(|e| e.to_string()),
                ));
            });
        });
    }

    {
        let dock_weak = dock.as_weak();
        let adb = adb.clone();
        let state = state.clone();
        let rt = rt.clone();
        dock.on_browse_adb_binary(move || {
            if let Some(path) = uvs_win::pick_adb_executable()
                && path.is_file()
            {
                adb.set_adb_binary(Some(path.clone()));
                {
                    let mut st = state.borrow_mut();
                    st.config.custom_adb_path = Some(path.display().to_string());
                    let _ = st.config.save();
                }
                if let Some(d) = dock_weak.upgrade() {
                    d.set_adb_available(true);
                    d.set_adb_path_display(SharedString::from(path.display().to_string()));
                    d.set_adb_download_status(SharedString::from(
                        "Connection driver ready! Follow the steps to connect your phone.",
                    ));
                    if d.get_wizard_step() == 0 {
                        d.set_wizard_step(1);
                    }
                }
                let adb = adb.clone();
                rt.spawn(async move {
                    let _ = adb.ensure_server().await;
                });
            }
        });
    }

    dock.on_open_url(move |url| {
        let _ = uvs_win::open_https_url(url.as_str());
    });

    dock.on_open_ffmpeg_override_dir(move || {
        let dir = uvs_media::ffmpeg_override_dir();
        let _ = uvs_win::open_folder_in_explorer(&dir);
    });

    dock.on_open_licenses_dir(move || {
        let dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let _ = uvs_win::open_folder_in_explorer(&dir);
    });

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
        dock.on_hide_window(move || {
            if let Some(d) = dock_weak.upgrade() {
                let _ = d.hide();
                state.borrow_mut().settings_visible = false;
            }
        });
    }

    // Closing the Settings popup hides it (if a phone window is open) or quits (if no windows open).
    {
        let state = state.clone();
        let host = host.clone();
        dock.window().on_close_requested(move || {
            state.borrow_mut().settings_visible = false;
            if host.active_keys().is_empty() {
                host.shutdown();
                let _ = slint::quit_event_loop();
            }
            CloseRequestResponse::HideWindow
        });
    }

    // ── Periodic UI Pump (80 ms): handle ⚙ clicks, tray clicks, and device updates ──
    let pump_timer = Timer::default();
    {
        let dock_weak = dock.as_weak();
        let state = state.clone();
        let host = host.clone();
        let adb_pump = adb.clone();
        let rt_pump = rt.clone();
        let refresh_grid = refresh_grid.clone();
        let launch_session = launch_session.clone();

        pump_timer.start(TimerMode::Repeated, Duration::from_millis(80), move || {
            while activate_rx.try_recv().is_ok() {
                if host.active_keys().is_empty()
                    && let Some(d) = dock_weak.upgrade()
                {
                    let _ = d.show();
                    state.borrow_mut().settings_visible = true;
                }
            }

            while settings_rx.try_recv().is_ok() {
                if let Some(d) = dock_weak.upgrade() {
                    let vis = state.borrow().settings_visible;
                    if vis && d.get_active_tab() == 0 {
                        let _ = d.hide();
                        state.borrow_mut().settings_visible = false;
                    } else {
                        d.set_active_tab(0);
                        let _ = d.show();
                        state.borrow_mut().settings_visible = true;
                    }
                }
            }

            if let Some(t) = &tray
                && let Some(action) = t.poll_action()
            {
                match action {
                    TrayAction::ToggleDock => {
                        if let Some(d) = dock_weak.upgrade() {
                            let vis = state.borrow().settings_visible;
                            if vis {
                                let _ = d.hide();
                                state.borrow_mut().settings_visible = false;
                            } else {
                                d.set_active_tab(0);
                                let _ = d.show();
                                state.borrow_mut().settings_visible = true;
                            }
                        }
                    }
                    TrayAction::ShowPairing => {
                        if let Some(d) = dock_weak.upgrade() {
                            if !d.get_adb_available() {
                                d.set_wizard_step(0);
                            } else if d.get_device_connected() {
                                d.set_wizard_step(4);
                            } else {
                                d.set_wizard_step(1);
                            }
                            d.set_active_tab(1);
                            let _ = d.show();
                            state.borrow_mut().settings_visible = true;
                        }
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
                        d.set_device_unauthorized(false);
                        d.set_device_is_wireless(dev.is_wireless());
                        d.set_wizard_step(4);
                        d.set_device_name(SharedString::from(model));
                        d.set_device_detail(SharedString::from(format!("{mode} • {}", dev.serial)));
                        let should_auto_start = {
                            let mut st = state.borrow_mut();
                            st.active_serial = Some(dev.serial.clone());
                            if !st.auto_started_once {
                                st.auto_started_once = true;
                                true
                            } else {
                                false
                            }
                        };
                        if should_auto_start {
                            // Immediately launch full direct Phone Streaming!
                            launch_session(None);
                            if state.borrow().settings_visible {
                                let _ = d.hide();
                                state.borrow_mut().settings_visible = false;
                            }
                        }
                    }
                    UiUpdate::DeviceUnauthorized(_serial) => {
                        d.set_device_connected(false);
                        d.set_device_unauthorized(true);
                        d.set_device_is_wireless(false);
                        d.set_device_name(SharedString::from("Phone Detected"));
                        d.set_device_detail(SharedString::from(
                            "Unlock your phone and tap Allow on the USB debugging popup",
                        ));
                        d.set_active_tab(1);
                        d.set_connect_mode(0);
                        d.set_wizard_step(3);
                        if !state.borrow().settings_visible {
                            let _ = d.show();
                            state.borrow_mut().settings_visible = true;
                        }
                    }
                    UiUpdate::DeviceChanged(None) => {
                        d.set_device_connected(false);
                        d.set_device_unauthorized(false);
                        d.set_device_is_wireless(false);
                        d.set_device_name(SharedString::from("Virtual Stream"));
                        if d.get_adb_available() {
                            d.set_device_detail(SharedString::from(
                                "Follow the quick setup guide to connect your phone",
                            ));
                            if d.get_wizard_step() == 4 {
                                d.set_wizard_step(3);
                            }
                        } else {
                            d.set_device_detail(SharedString::from(
                                "One-time setup: install the Android connection driver",
                            ));
                            d.set_wizard_step(0);
                        }
                        let show_pair = {
                            let mut st = state.borrow_mut();
                            st.active_serial = None;
                            !st.auto_started_once && !st.settings_visible
                        };
                        if show_pair {
                            // No phone found on startup: open the guided Windows-style setup wizard.
                            d.set_wizard_step(if d.get_adb_available() { 1 } else { 0 });
                            d.set_active_tab(1);
                            let _ = d.show();
                            state.borrow_mut().settings_visible = true;
                        }
                    }
                    UiUpdate::AppsLoaded { apps, icons_done } => {
                        state.borrow_mut().apps = apps;
                        d.set_loading_apps(!icons_done);
                        need_grid = true;
                    }
                    UiUpdate::Status(msg) => {
                        d.set_status_text(SharedString::from(msg));
                    }
                    UiUpdate::SessionStarted => {
                        state.borrow_mut().ever_had_window = true;
                        need_grid = true;
                    }
                    UiUpdate::SessionEnded => {
                        need_grid = true;
                        // When the user closes the phone window (and Settings isn't open), exit cleanly!
                        let st = state.borrow();
                        if st.ever_had_window
                            && !st.settings_visible
                            && host.active_keys().is_empty()
                        {
                            drop(st);
                            host.shutdown();
                            let _ = slint::quit_event_loop();
                            return;
                        }
                    }
                    UiUpdate::PairingStatus { text, done } => {
                        d.set_pairing_status(SharedString::from(text));
                        if done {
                            d.set_active_tab(0);
                        }
                    }
                    UiUpdate::TcpipStatus {
                        text,
                        endpoint,
                        switch_to_wireless,
                    } => {
                        d.set_tcpip_status(SharedString::from(text));
                        if let Some(ep) = endpoint {
                            d.set_tcpip_endpoint(SharedString::from(&ep));
                            let mut st = state.borrow_mut();
                            st.config.last_tcpip_endpoint =
                                if ep.is_empty() { None } else { Some(ep) };
                            let _ = st.config.save();
                        }
                        if let Some(wireless_serial) = switch_to_wireless {
                            state.borrow_mut().active_serial = Some(wireless_serial);
                            host.close_key("__phone_screen__");
                            std::thread::sleep(Duration::from_millis(200));
                            launch_session(None);
                        }
                    }
                    UiUpdate::AdbDownloadProgress { text, fraction } => {
                        d.set_adb_download_progress(fraction);
                        d.set_adb_download_status(SharedString::from(text));
                    }
                    UiUpdate::AdbDownloadFinished(res) => {
                        d.set_adb_downloading(false);
                        match res {
                            Ok(path) => {
                                adb_pump.set_adb_binary(Some(path.clone()));
                                {
                                    let mut st = state.borrow_mut();
                                    st.config.custom_adb_path = None;
                                    let _ = st.config.save();
                                }
                                d.set_adb_available(true);
                                d.set_adb_download_progress(1.0);
                                d.set_adb_path_display(SharedString::from(
                                    path.display().to_string(),
                                ));
                                d.set_adb_download_status(SharedString::from("Driver ready!"));
                                d.set_status_text(SharedString::from(
                                    "Driver ready — follow Step 1",
                                ));
                                d.set_device_detail(SharedString::from(
                                    "Follow the quick setup guide to connect your phone",
                                ));
                                if d.get_wizard_step() == 0 {
                                    d.set_wizard_step(1);
                                }
                                let adb_start = adb_pump.clone();
                                rt_pump.spawn(async move {
                                    let _ = adb_start.ensure_server().await;
                                });
                            }
                            Err(err) => {
                                d.set_adb_download_status(SharedString::from(format!(
                                    "Download failed: {err}"
                                )));
                                d.set_status_text(SharedString::from("ADB download failed"));
                            }
                        }
                    }
                }
            }
            if need_grid {
                refresh_grid();
            }
        });
    }

    // Do NOT show the Settings popup initially — the background device watcher immediately
    // opens the direct Phone Streaming window (or shows Pairing only if no phone is connected).
    let _ = slint::run_event_loop_until_quit();

    drop(pump_timer);
    host.shutdown();
    Ok(())
}
