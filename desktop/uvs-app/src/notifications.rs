//! Live Android notifications & battery/widget telemetry fetched directly over ADB shell
//! (`dumpsys notification --noredact` & `dumpsys battery`) — works with phone locked & no root.

use uvs_adb::AdbClient;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneNotification {
    pub package_name: String,
    pub title: String,
    pub text: String,
    pub ongoing: bool,
}

#[derive(Debug, Clone, Default)]
pub struct PhoneWidgets {
    pub battery_level: u32,
    pub charging: bool,
    pub temp_c: f32,
    pub weather_summary: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct PhoneSnapshot {
    pub widgets: PhoneWidgets,
    pub notifications: Vec<PhoneNotification>,
}

/// Fetch live battery/widget stats and active Android notifications over ADB shell.
pub async fn fetch_phone_snapshot(adb: &AdbClient, serial: &str) -> PhoneSnapshot {
    let mut snap = PhoneSnapshot::default();

    if let Ok(out) = adb.shell_exec(serial, "dumpsys battery").await {
        let text = String::from_utf8_lossy(&out.stdout);
        snap.widgets = parse_battery_dumpsys(&text);
    }

    if let Ok(out) = adb
        .shell_exec(serial, "dumpsys notification --noredact")
        .await
    {
        let text = String::from_utf8_lossy(&out.stdout);
        snap.notifications = parse_notifications_dumpsys(&text);
        // Extract live weather widget text if a weather notification is present.
        for n in &snap.notifications {
            if n.package_name.contains("weather") && !n.title.is_empty() {
                snap.widgets.weather_summary = Some(n.title.clone());
                break;
            }
        }
    }

    snap
}

pub fn parse_battery_dumpsys(text: &str) -> PhoneWidgets {
    let mut w = PhoneWidgets::default();
    for line in text.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("level:") {
            w.battery_level = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("status:") {
            // Android BatteryManager.BATTERY_STATUS_CHARGING = 2, FULL = 5
            let st: u32 = v.trim().parse().unwrap_or(0);
            w.charging = st == 2 || st == 5;
        } else if let Some(v) = line.strip_prefix("temperature:") {
            let tenths: f32 = v.trim().parse().unwrap_or(0.0);
            w.temp_c = tenths / 10.0;
        }
    }
    w
}

pub fn parse_notifications_dumpsys(text: &str) -> Vec<PhoneNotification> {
    let mut out = Vec::new();
    let mut cur_pkg: Option<String> = None;
    let mut cur_ongoing = false;
    let mut cur_title = String::new();
    let mut cur_text = String::new();

    let flush = |out: &mut Vec<PhoneNotification>,
                 pkg: &mut Option<String>,
                 ongoing: bool,
                 title: &mut String,
                 body: &mut String| {
        if let Some(p) = pkg.take() {
            let t = title.trim().to_string();
            let b = body.trim().to_string();
            if !t.is_empty() || !b.is_empty() {
                // Skip pure internal ADB debugging banners.
                let is_adb_noise = p == "android"
                    && (t.contains("USB debugging") || t.contains("Wireless debugging"));
                if !is_adb_noise {
                    out.push(PhoneNotification {
                        package_name: p,
                        title: t,
                        text: b,
                        ongoing,
                    });
                }
            }
        }
        title.clear();
        body.clear();
    };

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.starts_with("NotificationRecord(") {
            flush(
                &mut out,
                &mut cur_pkg,
                cur_ongoing,
                &mut cur_title,
                &mut cur_text,
            );
            if let Some(rest) = line.split("pkg=").nth(1) {
                let pkg = rest.split_whitespace().next().unwrap_or("").to_string();
                if !pkg.is_empty() {
                    cur_pkg = Some(pkg);
                    cur_ongoing = line.contains("ONGOING_EVENT");
                }
            }
        } else if cur_pkg.is_some() {
            if let Some(val) = extract_dumpsys_string(line, "android.title=")
                && cur_title.is_empty()
            {
                cur_title = val;
            } else if let Some(val) = extract_dumpsys_string(line, "android.text=")
                && cur_text.is_empty()
            {
                cur_text = val;
            } else if let Some(val) = extract_dumpsys_string(line, "android.bigText=")
                && cur_text.is_empty()
            {
                cur_text = val;
            }
        }
    }
    flush(
        &mut out,
        &mut cur_pkg,
        cur_ongoing,
        &mut cur_title,
        &mut cur_text,
    );

    // Deduplicate identical (pkg, title, text) entries and put non-ongoing messages first.
    let mut deduped: Vec<PhoneNotification> = Vec::new();
    for n in out {
        if !deduped
            .iter()
            .any(|e| e.package_name == n.package_name && e.title == n.title && e.text == n.text)
        {
            deduped.push(n);
        }
    }
    deduped.sort_by_key(|n| n.ongoing);
    deduped
}

fn extract_dumpsys_string(line: &str, prefix: &str) -> Option<String> {
    let rest = line.strip_prefix(prefix)?;
    // Format: `String (Some text here)` or `SpannableString (Some text here)`
    let open = rest.find('(')?;
    let close = rest.rfind(')')?;
    if close <= open + 1 {
        return None;
    }
    let inner = rest[open + 1..close].trim();
    if inner.is_empty() || inner == "null" {
        None
    } else {
        Some(inner.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rmx5003_battery_and_notifications() {
        let bat = parse_battery_dumpsys("  status: 2\n  level: 82\n  temperature: 249\n");
        assert_eq!(bat.battery_level, 82);
        assert!(bat.charging);
        assert!((bat.temp_c - 24.9).abs() < 0.05);

        let notif_dump = "\
    NotificationRecord(0x0baafa41: pkg=com.coloros.weather2 user=UserHandle{0} flags=AUTO_CANCEL)\n\
                android.title=String (Ghaziabad, 11°~25° sunny today.)\n\
                android.text=String (Tap for more weather info!)\n\
    NotificationRecord(0x086bd3d4: pkg=android user=UserHandle{0} flags=ONGOING_EVENT)\n\
                android.title=String (1 device is connected to your mobile data hotspot.)\n\
                android.text=String (Mobile data used: 2.58 GB)\n";
        let list = parse_notifications_dumpsys(notif_dump);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].package_name, "com.coloros.weather2");
        assert!(list[0].title.contains("Ghaziabad"));
        assert!(!list[0].ongoing);
        assert!(list[1].ongoing);
    }
}
