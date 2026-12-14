//! AIWAH: call platform detection.
//!
//! Maps apps that currently use the microphone (see `mic`) to a call platform. Dedicated call apps
//! are recognised by exe / package name; browsers are resolved through visible window titles
//! (Windows: UI Automation reads the browser's tab strip, so a Meet tab is found even when it is
//! not in front; macOS asks the browser through AppleScript).

use crate::autorec::browser_tabs::{self, BrowserScan};
use crate::autorec::mic::MicUser;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallPlatform {
    GoogleMeet,
    Zoom,
    Teams,
    Slack,
    WhatsApp,
    Other,
}

impl CallPlatform {
    pub fn label(&self) -> &'static str {
        match self {
            CallPlatform::GoogleMeet => "Google Meet",
            CallPlatform::Zoom => "Zoom",
            CallPlatform::Teams => "Microsoft Teams",
            CallPlatform::Slack => "Slack",
            CallPlatform::WhatsApp => "WhatsApp",
            CallPlatform::Other => "Other",
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            CallPlatform::GoogleMeet => "google_meet",
            CallPlatform::Zoom => "zoom",
            CallPlatform::Teams => "teams",
            CallPlatform::Slack => "slack",
            CallPlatform::WhatsApp => "whatsapp",
            CallPlatform::Other => "other",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> CallPlatform {
        match s {
            "google_meet" => CallPlatform::GoogleMeet,
            "zoom" => CallPlatform::Zoom,
            "teams" => CallPlatform::Teams,
            "slack" => CallPlatform::Slack,
            "whatsapp" => CallPlatform::WhatsApp,
            _ => CallPlatform::Other,
        }
    }

    /// HQ ingest enum: "GOOGLE_MEET" | "ZOOM" | "TEAMS" | "OTHER".
    pub fn hq_platform(&self) -> &'static str {
        match self {
            CallPlatform::GoogleMeet => "GOOGLE_MEET",
            CallPlatform::Zoom => "ZOOM",
            CallPlatform::Teams => "TEAMS",
            CallPlatform::Slack => "SLACK",
            CallPlatform::WhatsApp => "WHATSAPP",
            CallPlatform::Other => "OTHER",
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedCall {
    pub platform: CallPlatform,
    pub app_name: String,
    pub app_id: String,
    pub window_title: Option<String>,
    /// How a browser call was recognised: "browser tab", "app window" or "window title".
    pub via: Option<String>,
    /// The browser's tabs were read (UI Automation worked), so "no Meet tab" is a real answer.
    pub tabs_checked: bool,
}

/// Result of classifying an app by its exe name / package family name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppClass {
    /// Dedicated call app.
    Call(CallPlatform),
    /// Browser; the call (if any) must be derived from window titles.
    Browser,
    Unknown,
}

const BROWSER_EXES: &[&str] = &[
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "arc.exe",
    "vivaldi.exe",
    "chromium.exe",
];

/// Pure classification by lowercase exe file name and/or package family name.
fn classify_app(exe_name: Option<&str>, package: Option<&str>) -> AppClass {
    let exe = exe_name.map(|s| s.to_lowercase()).unwrap_or_default();
    let pkg = package.map(|s| s.to_lowercase()).unwrap_or_default();

    if exe == "zoom.exe" || pkg.contains("zoom") {
        return AppClass::Call(CallPlatform::Zoom);
    }
    if exe == "ms-teams.exe" || exe == "teams.exe" || pkg.contains("msteams") || pkg.contains("microsoftteams") {
        return AppClass::Call(CallPlatform::Teams);
    }
    if exe == "slack.exe" || pkg.contains("slack") {
        return AppClass::Call(CallPlatform::Slack);
    }
    if exe == "whatsapp.exe" || pkg.contains("whatsapp") {
        return AppClass::Call(CallPlatform::WhatsApp);
    }
    if BROWSER_EXES.contains(&exe.as_str()) {
        return AppClass::Browser;
    }
    AppClass::Unknown
}

/// Classify a browser window title.
fn classify_title(title: &str) -> Option<CallPlatform> {
    let lower = title.to_lowercase();
    // AIWAH: Meet tab titles use a hyphen or a dash ("Meet - abc-defg-hij", "Meet – Weekly sync");
    // the installed Meet app's window is "Google Meet".
    let meet = ["meet - ", "meet \u{2013} ", "meet \u{2014} "]
        .iter()
        .any(|p| lower.starts_with(p) || lower.contains(&format!(" {}", p)))
        || lower.contains("google meet")
        || lower.contains("meet.google.com");
    if meet {
        Some(CallPlatform::GoogleMeet)
    } else if lower.contains("microsoft teams") {
        Some(CallPlatform::Teams)
    } else if lower.contains("zoom") {
        Some(CallPlatform::Zoom)
    } else {
        None
    }
}

/// A browser tab title that is a Google Meet call ("Meet - abc-defg-hij", "Meet – Weekly sync"),
/// not the Meet home page ("Google Meet").
pub fn is_meet_call_title(tab_title: &str) -> bool {
    let lower = tab_title.trim().to_lowercase();
    // Chrome prefixes an unread count: "(2) Meet - ...".
    let lower = match lower.strip_prefix('(').and_then(|r| r.split_once(')')) {
        Some((n, rest)) if n.chars().all(|c| c.is_ascii_digit()) => rest.trim_start().to_string(),
        _ => lower,
    };
    ["meet - ", "meet \u{2013} ", "meet \u{2014} "].iter().any(|p| lower.starts_with(p))
}

/// AIWAH: the Google Meet call in a browser's windows, with how it was recognised.
/// 1. a tab the browser marks as capturing whose title is a Meet call;
/// 2. an installed Meet app window (no tab strip), or any window title when the tabs were not readable;
/// 3. when no tab is marked as capturing at all, any Meet call tab (even behind other tabs).
fn meet_in_scan(scan: &BrowserScan) -> Option<(String, &'static str)> {
    if let Some(t) = scan.tabs().find(|t| t.capturing && is_meet_call_title(&t.title)) {
        return Some((t.title.clone(), "browser tab"));
    }
    for w in &scan.windows {
        if w.tabs.is_empty() && classify_title(&w.title) == Some(CallPlatform::GoogleMeet) {
            return Some((w.title.clone(), if scan.uia_ok { "app window" } else { "window title" }));
        }
    }
    if !scan.tabs().any(|t| t.capturing) {
        if let Some(t) = scan.tabs().find(|t| is_meet_call_title(&t.title)) {
            return Some((t.title.clone(), "browser tab"));
        }
    }
    None
}

/// Whether a Meet call is still open in the browser `exe`: `Some(false)` only when its tabs were
/// read and none is a call; `None` when that is unknown (UI Automation unavailable).
pub fn meet_live(exe: &str) -> Option<bool> {
    let scan = browser_tabs::scan(exe);
    scan.uia_ok.then(|| meet_in_scan(&scan).is_some())
}

/// What "Test detection" shows for a browser using the microphone. Other tabs' titles are not listed.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserReport {
    pub browser: String,
    pub tabs_readable: bool,
    pub window_count: usize,
    pub tab_count: usize,
    pub meet_tab: Option<String>,
    pub via: Option<String>,
}

pub fn browser_report(exe: &str) -> BrowserReport {
    let scan = browser_tabs::scan(exe);
    let hit = meet_in_scan(&scan);
    BrowserReport {
        browser: browser_name(exe),
        tabs_readable: scan.uia_ok,
        window_count: scan.windows.len(),
        tab_count: scan.tabs().count(),
        meet_tab: hit.as_ref().map(|h| h.0.clone()),
        via: hit.map(|h| h.1.to_string()),
    }
}

pub fn is_browser_exe(exe: &str) -> bool {
    BROWSER_EXES.contains(&exe.to_lowercase().as_str())
}

fn browser_name(exe: &str) -> String {
    match exe {
        "chrome.exe" => "Chrome",
        "msedge.exe" => "Edge",
        "firefox.exe" => "Firefox",
        "brave.exe" => "Brave",
        "opera.exe" => "Opera",
        "arc.exe" => "Arc",
        "vivaldi.exe" => "Vivaldi",
        "chromium.exe" => "Chromium",
        other => other,
    }
    .to_string()
}

/// A Google Meet code ("abc-defg-hij") shown in a window title.
pub fn meet_code(title: &str) -> Option<String> {
    title
        .split(|c: char| !(c.is_ascii_alphabetic() || c == '-'))
        .find(|w| {
            let parts: Vec<&str> = w.split('-').collect();
            parts.len() == 3
                && [parts[0].len(), parts[1].len(), parts[2].len()] == [3, 4, 3]
                && w.chars().all(|c| c == '-' || c.is_ascii_lowercase())
        })
        .map(str::to_string)
}

/// AIWAH: a Google Meet code from a link, a conference id or any text, in lowercase
/// ("https://meet.google.com/ABC-defg-hij?authuser=1" -> "abc-defg-hij"). Case does not matter here.
pub fn normalize_meet_code(text: &str) -> Option<String> {
    meet_code(&text.trim().to_lowercase())
}

/// AIWAH: the numeric meeting id of a Zoom link ("https://acme.zoom.us/j/123456789?pwd=x").
pub fn zoom_meeting_id(url: &str) -> Option<String> {
    let lower = url.to_lowercase();
    if !(lower.contains("zoom.us") || lower.contains("zoom.com")) {
        return None;
    }
    let rest = lower.split("/j/").nth(1)?;
    let id: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    (id.len() >= 8).then_some(id)
}

/// AIWAH: the room of a meeting link: a Meet code or a Zoom id. `None` for other links.
pub fn conference_code_from_url(url: &str) -> Option<String> {
    match platform_from_url(url)? {
        CallPlatform::GoogleMeet => normalize_meet_code(url),
        CallPlatform::Zoom => zoom_meeting_id(url),
        _ => None,
    }
}

/// AIWAH: the room of a calendar event: Google's `conferenceData.conferenceId` when it is a Meet
/// code or a Zoom id, else the code in the event's meeting link.
pub fn conference_code_from_event(conference_id: Option<&str>, meeting_url: Option<&str>) -> Option<String> {
    let from_id = conference_id.map(str::trim).filter(|s| !s.is_empty()).and_then(|id| {
        normalize_meet_code(id).or_else(|| {
            let digits: String = id.chars().filter(|c| !c.is_whitespace()).collect();
            (digits.len() >= 9 && digits.len() <= 12 && digits.chars().all(|c| c.is_ascii_digit())).then_some(digits)
        })
    });
    from_id.or_else(|| meeting_url.and_then(conference_code_from_url))
}

/// Pick the most likely call from current mic users. None if no mic users.
pub fn detect_call(users: &[MicUser]) -> Option<DetectedCall> {
    detect_calls(users).into_iter().next()
}

/// AIWAH: every app on the microphone as a possible call, most likely first (call apps, browsers
/// showing a call, other apps, other browsers). The watcher takes the first one the user has not
/// answered yet, so a dismissed or stuck app never hides a real call.
pub fn detect_calls(users: &[MicUser]) -> Vec<DetectedCall> {
    if users.is_empty() {
        return Vec::new();
    }

    // Lazily enumerated (title, exe) list, only if a browser is using the mic.
    let mut windows: Option<Vec<(String, String)>> = None;
    // (rank, call); lower rank first, original order on ties.
    let mut found: Vec<(u8, DetectedCall)> = Vec::new();

    for u in users {
        let pkg = if u.packaged { Some(u.app_id.as_str()) } else { None };
        let class = classify_app(u.exe_name.as_deref(), pkg);
        let (rank, call) = match class {
            AppClass::Call(p) => (
                0,
                DetectedCall {
                    platform: p,
                    app_name: p.label().to_string(),
                    app_id: u.app_id.clone(),
                    window_title: None,
                    via: None,
                    tabs_checked: false,
                },
            ),
            AppClass::Browser => {
                let exe = u.exe_name.clone().unwrap_or_default();
                let scan = browser_tabs::scan(&exe);
                let tabs_checked = scan.uia_ok;
                if let Some((title, via)) = meet_in_scan(&scan) {
                    (
                        1,
                        DetectedCall {
                            platform: CallPlatform::GoogleMeet,
                            app_name: CallPlatform::GoogleMeet.label().to_string(),
                            app_id: u.app_id.clone(),
                            window_title: Some(title),
                            via: Some(via.to_string()),
                            tabs_checked,
                        },
                    )
                } else {
                    // Teams / Zoom in the browser show in the window title. A Meet title is not
                    // trusted here when the tabs were read and none of them is a call.
                    let w = windows.get_or_insert_with(enumerate_windows);
                    let hit = w
                        .iter()
                        .filter(|(_, e)| *e == exe)
                        .find_map(|(t, _)| classify_title(t).filter(|p| !(tabs_checked && *p == CallPlatform::GoogleMeet)).map(|p| (p, t.clone())));
                    match hit {
                        Some((p, title)) => (
                            1,
                            DetectedCall {
                                platform: p,
                                app_name: p.label().to_string(),
                                app_id: u.app_id.clone(),
                                window_title: Some(title),
                                via: Some("window title".to_string()),
                                tabs_checked,
                            },
                        ),
                        None => (
                            3,
                            DetectedCall {
                                platform: CallPlatform::Other,
                                app_name: browser_name(&exe),
                                app_id: u.app_id.clone(),
                                window_title: None,
                                via: None,
                                tabs_checked,
                            },
                        ),
                    }
                }
            }
            // macOS only says "some app has the mic": look for an open Meet tab instead.
            AppClass::Unknown if u.app_id == "unknown" && cfg!(target_os = "macos") => match mac_meet_tab() {
                Some(title) => (
                    1,
                    DetectedCall {
                        platform: CallPlatform::GoogleMeet,
                        app_name: CallPlatform::GoogleMeet.label().to_string(),
                        app_id: u.app_id.clone(),
                        window_title: Some(title),
                        via: Some("browser tab".to_string()),
                        tabs_checked: true,
                    },
                ),
                None => (
                    2,
                    DetectedCall {
                        platform: CallPlatform::Other,
                        app_name: "Unknown app".to_string(),
                        app_id: u.app_id.clone(),
                        window_title: None,
                        via: None,
                        tabs_checked: false,
                    },
                ),
            },
            AppClass::Unknown => (
                2,
                DetectedCall {
                    platform: CallPlatform::Other,
                    app_name: if u.display_name.is_empty() {
                        "Unknown app".to_string()
                    } else {
                        u.display_name.clone()
                    },
                    app_id: u.app_id.clone(),
                    window_title: None,
                    via: None,
                    tabs_checked: false,
                },
            ),
        };
        found.push((rank, call));
    }
    found.sort_by_key(|(r, _)| *r);
    found.into_iter().map(|(_, c)| c).collect()
}

/// Classify a meeting URL from a calendar event.
pub fn platform_from_url(url: &str) -> Option<CallPlatform> {
    let lower = url.to_lowercase();
    if lower.contains("meet.google.com") {
        Some(CallPlatform::GoogleMeet)
    } else if lower.contains("zoom.us") || lower.contains("zoom.com") {
        Some(CallPlatform::Zoom)
    } else if lower.contains("teams.microsoft.com") || lower.contains("teams.live.com") {
        Some(CallPlatform::Teams)
    } else {
        None
    }
}

/// AIWAH (macOS): title of an open Google Meet call tab in a running browser, with its Meet code.
/// Asked through AppleScript (the user approves Automation once per browser), at most every 10 s.
#[cfg(target_os = "macos")]
fn mac_meet_tab() -> Option<String> {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static CACHE: Mutex<Option<(Instant, Option<String>)>> = Mutex::new(None);
    if let Ok(g) = CACHE.lock() {
        if let Some((at, hit)) = g.as_ref() {
            if at.elapsed() < Duration::from_secs(10) {
                return hit.clone();
            }
        }
    }
    let hit = mac_find_meet_tab();
    if let Ok(mut g) = CACHE.lock() {
        *g = Some((Instant::now(), hit.clone()));
    }
    hit
}

#[cfg(target_os = "macos")]
fn mac_find_meet_tab() -> Option<String> {
    use std::process::Command;
    // (app name, tab title property). Only running browsers are asked, so none is launched.
    const BROWSERS: &[(&str, &str)] = &[
        ("Google Chrome", "title"),
        ("Microsoft Edge", "title"),
        ("Brave Browser", "title"),
        ("Arc", "title"),
        ("Vivaldi", "title"),
        ("Chromium", "title"),
        ("Safari", "name"),
    ];
    for (app, title_prop) in BROWSERS {
        let running = Command::new("pgrep").args(["-xq", app]).status().map(|s| s.success()).unwrap_or(false);
        if !running {
            continue;
        }
        let script = [
            "set out to \"\"".to_string(),
            format!("tell application \"{app}\""),
            "repeat with w in windows".to_string(),
            "repeat with t in tabs of w".to_string(),
            "set u to URL of t".to_string(),
            format!("if u contains \"meet.google.com/\" then set out to out & u & tab & ({title_prop} of t) & linefeed"),
            "end repeat".to_string(),
            "end repeat".to_string(),
            "end tell".to_string(),
            "return out".to_string(),
        ]
        .join("\n");
        let Some(stdout) = run_with_timeout(Command::new("osascript").args(["-e", &script]), 5) else { continue };
        for line in stdout.lines() {
            let (url, title) = line.split_once('\t').unwrap_or((line, ""));
            if let Some(code) = meet_code(url) {
                return Some(if meet_code(title).is_some() { title.to_string() } else { format!("Meet - {} ({})", code, title) });
            }
        }
    }
    None
}

/// Stdout of a successful run, or None on failure or after `secs` (e.g. a permission prompt left open).
#[cfg(target_os = "macos")]
fn run_with_timeout(cmd: &mut std::process::Command, secs: u64) -> Option<String> {
    use std::io::Read;
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let end = Instant::now() + Duration::from_secs(secs);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                let mut out = String::new();
                child.stdout.take()?.read_to_string(&mut out).ok()?;
                return Some(out);
            }
            Ok(Some(_)) => return None,
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn mac_meet_tab() -> Option<String> {
    None
}

/// Top-level visible windows as (title, lowercase exe name). Empty off Windows.
#[cfg(not(target_os = "windows"))]
fn enumerate_windows() -> Vec<(String, String)> {
    Vec::new()
}

#[cfg(target_os = "windows")]
fn enumerate_windows() -> Vec<(String, String)> {
    use windows_sys::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    };

    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let out = &mut *(lparam as *mut Vec<(String, String)>);
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut buf = [0u16; 512];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 {
            return 1;
        }
        let title = String::from_utf16_lossy(&buf[..n as usize]);
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return 1;
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return 1;
        }
        let mut path = [0u16; 1024];
        let mut len: u32 = path.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, path.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 {
            return 1;
        }
        let full = String::from_utf16_lossy(&path[..len as usize]);
        let exe = full.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
        out.push((title, exe));
        1
    }

    let mut out: Vec<(String, String)> = Vec::new();
    unsafe {
        EnumWindows(Some(cb), &mut out as *mut Vec<(String, String)> as LPARAM);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_classification() {
        assert_eq!(platform_from_url("https://meet.google.com/abc-defg-hij"), Some(CallPlatform::GoogleMeet));
        assert_eq!(platform_from_url("https://us02web.zoom.us/j/123"), Some(CallPlatform::Zoom));
        assert_eq!(platform_from_url("https://teams.microsoft.com/l/meetup-join/x"), Some(CallPlatform::Teams));
        assert_eq!(platform_from_url("https://teams.live.com/meet/1"), Some(CallPlatform::Teams));
        assert_eq!(platform_from_url("https://example.com"), None);
    }

    #[test]
    fn str_round_trip() {
        for p in [
            CallPlatform::GoogleMeet,
            CallPlatform::Zoom,
            CallPlatform::Teams,
            CallPlatform::Slack,
            CallPlatform::WhatsApp,
            CallPlatform::Other,
        ] {
            assert_eq!(CallPlatform::from_str(p.as_str()), p);
        }
        assert_eq!(CallPlatform::from_str("nonsense"), CallPlatform::Other);
        assert_eq!(CallPlatform::Teams.hq_platform(), "TEAMS");
        assert_eq!(CallPlatform::Slack.hq_platform(), "SLACK");
        assert_eq!(CallPlatform::WhatsApp.hq_platform(), "WHATSAPP");
        assert_eq!(CallPlatform::Other.hq_platform(), "OTHER");
    }

    #[test]
    fn exe_classification() {
        assert_eq!(classify_app(Some("zoom.exe"), None), AppClass::Call(CallPlatform::Zoom));
        assert_eq!(classify_app(Some("ms-teams.exe"), None), AppClass::Call(CallPlatform::Teams));
        assert_eq!(classify_app(Some("slack.exe"), None), AppClass::Call(CallPlatform::Slack));
        assert_eq!(
            classify_app(None, Some("5319275A.WhatsAppDesktop_cv1g1gvanyjgm")),
            AppClass::Call(CallPlatform::WhatsApp)
        );
        assert_eq!(
            classify_app(None, Some("MSTeams_8wekyb3d8bbwe")),
            AppClass::Call(CallPlatform::Teams)
        );
        assert_eq!(classify_app(Some("chrome.exe"), None), AppClass::Browser);
        assert_eq!(classify_app(Some("notepad.exe"), None), AppClass::Unknown);
    }

    #[test]
    fn title_classification() {
        assert_eq!(classify_title("Meet - abc-defg-hij - Google Chrome"), Some(CallPlatform::GoogleMeet));
        assert_eq!(classify_title("Zoom Meeting"), Some(CallPlatform::Zoom));
        assert_eq!(classify_title("Chat | Microsoft Teams"), Some(CallPlatform::Teams));
        assert_eq!(classify_title("Inbox - Gmail"), None);
        assert_eq!(classify_title("Meet \u{2013} Weekly sync - Google Chrome"), Some(CallPlatform::GoogleMeet));
        assert_eq!(classify_title("Google Meet"), Some(CallPlatform::GoogleMeet));
        assert_eq!(classify_title("Meeting notes - Google Docs"), None);
    }

    fn tab(title: &str, capturing: bool) -> browser_tabs::BrowserTab {
        browser_tabs::BrowserTab { title: title.to_string(), selected: false, capturing }
    }

    fn scan_of(windows: Vec<(&str, Vec<browser_tabs::BrowserTab>)>) -> BrowserScan {
        BrowserScan {
            uia_ok: true,
            windows: windows
                .into_iter()
                .map(|(t, tabs)| browser_tabs::BrowserWindow { title: t.to_string(), tabs })
                .collect(),
        }
    }

    #[test]
    fn meet_call_tab_titles() {
        assert!(is_meet_call_title("Meet - abc-defg-hij"));
        assert!(is_meet_call_title("Meet \u{2013} Weekly sync"));
        assert!(is_meet_call_title("(3) Meet - abc-defg-hij"));
        assert!(!is_meet_call_title("Google Meet"));
        assert!(!is_meet_call_title("Meeting notes - Google Docs"));
        assert!(!is_meet_call_title("Inbox - Gmail"));
    }

    #[test]
    fn meet_tab_behind_another_tab_is_found() {
        let scan = scan_of(vec![(
            "Inbox - Gmail - Google Chrome",
            vec![tab("Inbox - Gmail", false), tab("Meet - abc-defg-hij", false)],
        )]);
        assert_eq!(meet_in_scan(&scan).map(|h| h.0), Some("Meet - abc-defg-hij".to_string()));
    }

    #[test]
    fn meet_home_page_and_other_capturing_tab_are_not_a_call() {
        let scan = scan_of(vec![(
            "Google Meet - Google Chrome",
            vec![tab("Google Meet", false), tab("Voice recorder", true)],
        )]);
        assert!(meet_in_scan(&scan).is_none());
        // A capturing Meet tab wins; a Meet tab that is not capturing is ignored when another tab is.
        let scan = scan_of(vec![("x", vec![tab("Meet - abc-defg-hij", false), tab("Voice recorder", true)])]);
        assert!(meet_in_scan(&scan).is_none());
        let scan = scan_of(vec![("x", vec![tab("Meet - abc-defg-hij", true), tab("Voice recorder", true)])]);
        assert!(meet_in_scan(&scan).is_some());
    }

    #[test]
    fn meet_app_window_has_no_tab_strip() {
        let scan = scan_of(vec![("Meet - abc-defg-hij", vec![])]);
        assert_eq!(meet_in_scan(&scan).map(|h| h.1), Some("app window"));
        let none = scan_of(vec![("Inbox - Gmail - Google Chrome", vec![tab("Inbox - Gmail", false)])]);
        assert!(meet_in_scan(&none).is_none());
    }

    #[test]
    fn meet_codes() {
        assert_eq!(meet_code("Meet - abc-defg-hij - Google Chrome").as_deref(), Some("abc-defg-hij"));
        assert_eq!(meet_code("Meet \u{2013} Weekly sync - Google Chrome"), None);
        assert_eq!(meet_code("Inbox - Gmail"), None);
    }

    #[test]
    fn meet_code_normalisation() {
        assert_eq!(normalize_meet_code("https://meet.google.com/ABC-defg-hij?authuser=1").as_deref(), Some("abc-defg-hij"));
        assert_eq!(normalize_meet_code("  Abc-Defg-Hij ").as_deref(), Some("abc-defg-hij"));
        assert_eq!(normalize_meet_code("meet.google.com/lookup/abc123"), None);
        assert_eq!(normalize_meet_code("abcdefghij"), None);
        assert_eq!(normalize_meet_code(""), None);
    }

    #[test]
    fn zoom_ids_and_link_codes() {
        assert_eq!(zoom_meeting_id("https://acme.zoom.us/j/123456789?pwd=x").as_deref(), Some("123456789"));
        assert_eq!(zoom_meeting_id("https://zoom.us/j/12"), None);
        assert_eq!(zoom_meeting_id("https://example.com/j/123456789"), None);
        assert_eq!(conference_code_from_url("https://meet.google.com/abc-defg-hij").as_deref(), Some("abc-defg-hij"));
        assert_eq!(conference_code_from_url("https://us02web.zoom.us/j/98765432101").as_deref(), Some("98765432101"));
        assert_eq!(conference_code_from_url("https://teams.microsoft.com/l/meetup-join/x"), None);
    }

    #[test]
    fn event_conference_code_prefers_the_id_then_the_link() {
        let link = Some("https://meet.google.com/aaa-bbbb-ccc");
        assert_eq!(conference_code_from_event(Some("xyz-wxyz-xyz"), link).as_deref(), Some("xyz-wxyz-xyz"));
        assert_eq!(conference_code_from_event(None, link).as_deref(), Some("aaa-bbbb-ccc"));
        assert_eq!(conference_code_from_event(Some("  "), link).as_deref(), Some("aaa-bbbb-ccc"));
        // Not a Meet code or Zoom id (e.g. a Teams id): ignored, link decides.
        assert_eq!(conference_code_from_event(Some("19:meeting_abc@thread.v2"), None), None);
        assert_eq!(conference_code_from_event(Some("123 456 7890"), None).as_deref(), Some("1234567890"));
        assert_eq!(conference_code_from_event(None, None), None);
    }

    #[test]
    fn detect_lists_every_app_in_order() {
        let users = vec![
            MicUser { app_id: "x".into(), display_name: "notepad.exe".into(), exe_name: Some("notepad.exe".into()), packaged: false },
            MicUser { app_id: "C:\\z\\zoom.exe".into(), display_name: "zoom.exe".into(), exe_name: Some("zoom.exe".into()), packaged: false },
        ];
        let calls = detect_calls(&users);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].platform, CallPlatform::Zoom);
        assert_eq!(calls[1].app_id, "x");
    }

    #[test]
    fn detect_prefers_dedicated_app() {
        let users = vec![
            MicUser { app_id: "x".into(), display_name: "notepad.exe".into(), exe_name: Some("notepad.exe".into()), packaged: false },
            MicUser { app_id: "C:\\z\\zoom.exe".into(), display_name: "zoom.exe".into(), exe_name: Some("zoom.exe".into()), packaged: false },
        ];
        assert_eq!(detect_call(&users).unwrap().platform, CallPlatform::Zoom);
        assert!(detect_call(&[]).is_none());
    }

    /// Run by hand while a call (or a test page) is open: what the watcher would see right now.
    #[test]
    #[ignore]
    fn print_live_detection() {
        let users = crate::autorec::mic::active_mic_users();
        let t = std::time::Instant::now();
        let calls = detect_calls(&users);
        let took = t.elapsed();
        println!("mic users: {:?}", users.iter().map(|u| u.display_name.clone()).collect::<Vec<_>>());
        for c in &calls {
            println!(
                "app={:?} platform={:?} is_meet={} meet_tab={:?} via={:?} tabs_checked={}",
                c.app_name,
                c.platform,
                c.platform == CallPlatform::GoogleMeet,
                c.window_title,
                c.via,
                c.tabs_checked
            );
        }
        for u in &users {
            if let Some(exe) = u.exe_name.as_deref().filter(|e| is_browser_exe(e)) {
                println!("{:?} meet_live={:?}", browser_report(exe), meet_live(exe));
            }
        }
        println!("detect took {:?}", took);
    }
}
