//! AIWAH: which tabs a browser has open, so a Google Meet call is recognised even when its tab is
//! not the one in front.
//!
//! Windows: the tab strip is read through UI Automation (`TabItem` elements of every window of the
//! browser). Chromium adds the capture state to the accessible name of the tab that is using the
//! camera or microphone ("<title> - Microphone recording"), which also says which tab is the call.
//! Other platforms: not available (macOS asks the browser through AppleScript, see `platform`).

use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTab {
    /// Tab title without the capture status.
    pub title: String,
    /// The tab is the one in front in its window.
    pub selected: bool,
    /// The browser says this tab is using the microphone or camera.
    pub capturing: bool,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserWindow {
    /// Window title (the tab in front; an installed Meet app has no tab strip).
    pub title: String,
    /// Empty for app windows and when UI Automation could not read the window.
    pub tabs: Vec<BrowserTab>,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserScan {
    /// UI Automation answered for at least one window (false: unavailable, hung or no window).
    pub uia_ok: bool,
    pub windows: Vec<BrowserWindow>,
}

impl BrowserScan {
    pub fn tabs(&self) -> impl Iterator<Item = &BrowserTab> {
        self.windows.iter().flat_map(|w| w.tabs.iter())
    }
}

/// Split a tab's accessible name into its title and whether the browser marks it as capturing.
/// Chromium can append statuses to the name: " - Memory usage - 17.3 MB" (memory saver hover
/// text), " - Audio playing", and (when it shows the tab's capture indicator) " - Microphone
/// recording" / " - Camera and microphone recording".
pub fn parse_tab_name(raw: &str) -> (String, bool) {
    let mut title = raw.trim().to_string();
    let mut capturing = false;
    // "<title> - Memory usage - 17.3 MB": drop the size first, "Memory usage" is peeled below.
    if let Some(idx) = title.to_lowercase().rfind(" - memory usage - ").filter(|i| title.is_char_boundary(*i)) {
        title.truncate(idx);
    }
    loop {
        let lower = title.to_lowercase();
        let Some(idx) = lower.rfind(" - ") else { break };
        if !title.is_char_boundary(idx) {
            break;
        }
        let tail = lower[idx + 3..].trim();
        let is_capture = tail.ends_with("recording")
            && (tail.contains("microphone") || tail.contains("camera") || tail.contains("audio") || tail.contains("media"));
        let is_other_status = matches!(
                tail,
                "memory usage"
                    | "audio playing"
                    | "muted"
                    | "audio muted"
                    | "sharing your screen"
                    | "tab sharing"
                    | "usb device connected"
                    | "bluetooth device connected"
                    | "serial port connected"
            );
        if is_capture {
            capturing = true;
        } else if !is_other_status {
            break;
        }
        title.truncate(idx);
        title = title.trim_end().to_string();
    }
    (title, capturing)
}

/// Tabs and windows of the running browser `exe` (lowercase exe file name, e.g. "chrome.exe").
/// Cached for ~1.5 s per browser. Returns `uia_ok == false` off Windows.
pub fn scan(exe: &str) -> BrowserScan {
    use std::sync::Mutex;
    static CACHE: Mutex<Vec<(String, Instant, BrowserScan)>> = Mutex::new(Vec::new());
    if let Ok(g) = CACHE.lock() {
        if let Some((_, at, s)) = g.iter().find(|(e, _, _)| e == exe) {
            if at.elapsed() < Duration::from_millis(1500) {
                return s.clone();
            }
        }
    }
    let result = scan_uncached(exe);
    if let Ok(mut g) = CACHE.lock() {
        g.retain(|(e, _, _)| e != exe);
        g.push((exe.to_string(), Instant::now(), result.clone()));
    }
    result
}

#[cfg(not(target_os = "windows"))]
fn scan_uncached(_exe: &str) -> BrowserScan {
    BrowserScan::default()
}

#[cfg(target_os = "windows")]
fn scan_uncached(exe: &str) -> BrowserScan {
    use std::sync::atomic::{AtomicBool, Ordering};
    // A hung browser can block UI Automation for a long time; never stack scans behind it.
    static IN_FLIGHT: AtomicBool = AtomicBool::new(false);
    if IN_FLIGHT.swap(true, Ordering::SeqCst) {
        return BrowserScan::default();
    }
    let exe = exe.to_string();
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name("aiwah-uia".into()).spawn(move || {
        let r = win::scan_windows(&exe);
        IN_FLIGHT.store(false, Ordering::SeqCst);
        let _ = tx.send(r);
    });
    if spawned.is_err() {
        IN_FLIGHT.store(false, Ordering::SeqCst);
        return BrowserScan::default();
    }
    rx.recv_timeout(Duration::from_secs(4)).unwrap_or_default()
}

#[cfg(target_os = "windows")]
mod win {
    use super::*;
    use std::ffi::c_void;
    use windows::Win32::System::Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BOOL, VT_I4};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, TreeScope_Descendants, UIA_ControlTypePropertyId,
        UIA_NamePropertyId, UIA_SelectionItemIsSelectedPropertyId, UIA_TabItemControlTypeId,
    };

    struct Win {
        hwnd: *mut c_void,
        title: String,
    }

    /// Visible top-level windows with a title that belong to a process whose exe is `exe`.
    fn windows_of(exe: &str) -> Vec<Win> {
        use windows_sys::Win32::Foundation::{CloseHandle, BOOL, LPARAM};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
        };

        struct Ctx {
            exe: String,
            out: Vec<Win>,
            // pid -> is it the wanted exe (one process lookup per pid)
            pids: Vec<(u32, bool)>,
        }
        unsafe extern "system" fn cb(hwnd: windows_sys::Win32::Foundation::HWND, lparam: LPARAM) -> BOOL {
            let ctx = &mut *(lparam as *mut Ctx);
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            let mut buf = [0u16; 512];
            let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if n <= 0 {
                return 1;
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == 0 {
                return 1;
            }
            let wanted = match ctx.pids.iter().find(|(p, _)| *p == pid) {
                Some((_, w)) => *w,
                None => {
                    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                    let mut wanted = false;
                    if !h.is_null() {
                        let mut path = [0u16; 1024];
                        let mut len = path.len() as u32;
                        if QueryFullProcessImageNameW(h, 0, path.as_mut_ptr(), &mut len) != 0 {
                            let full = String::from_utf16_lossy(&path[..len as usize]);
                            wanted = full.rsplit(['\\', '/']).next().unwrap_or("").eq_ignore_ascii_case(&ctx.exe);
                        }
                        CloseHandle(h);
                    }
                    ctx.pids.push((pid, wanted));
                    wanted
                }
            };
            if wanted {
                ctx.out.push(Win { hwnd, title: String::from_utf16_lossy(&buf[..n as usize]) });
            }
            1
        }
        let mut ctx = Ctx { exe: exe.to_string(), out: Vec::new(), pids: Vec::new() };
        unsafe {
            EnumWindows(Some(cb), &mut ctx as *mut Ctx as LPARAM);
        }
        ctx.out
    }

    fn variant_i32(v: i32) -> VARIANT {
        VARIANT {
            Anonymous: VARIANT_0 {
                Anonymous: std::mem::ManuallyDrop::new(VARIANT_0_0 {
                    vt: VT_I4,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: VARIANT_0_0_0 { lVal: v },
                }),
            },
        }
    }

    fn tabs_of(automation: &IUIAutomation, hwnd: *mut c_void) -> Option<Vec<BrowserTab>> {
        unsafe {
            let root: IUIAutomationElement = automation.ElementFromHandle(HWND(hwnd)).ok()?;
            let cond = automation
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &variant_i32(UIA_TabItemControlTypeId.0))
                .ok()?;
            let cache = automation.CreateCacheRequest().ok()?;
            cache.AddProperty(UIA_NamePropertyId).ok()?;
            cache.AddProperty(UIA_SelectionItemIsSelectedPropertyId).ok()?;
            let found = root.FindAllBuildCache(TreeScope_Descendants, &cond, &cache).ok()?;
            let mut out = Vec::new();
            for i in 0..found.Length().unwrap_or(0).min(300) {
                let Ok(el) = found.GetElement(i) else { continue };
                let raw = el.CachedName().map(|b| b.to_string()).unwrap_or_default();
                if raw.trim().is_empty() {
                    continue;
                }
                let selected = el
                    .GetCachedPropertyValue(UIA_SelectionItemIsSelectedPropertyId)
                    .ok()
                    .map(|v| v.Anonymous.Anonymous.vt == VT_BOOL && v.Anonymous.Anonymous.Anonymous.boolVal.0 != 0)
                    .unwrap_or(false);
                let (title, capturing) = parse_tab_name(&raw);
                out.push(BrowserTab { title, selected, capturing });
            }
            Some(out)
        }
    }

    pub fn scan_windows(exe: &str) -> BrowserScan {
        let wins = windows_of(exe);
        let mut scan = BrowserScan { uia_ok: false, windows: Vec::new() };
        if wins.is_empty() {
            return scan;
        }
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let automation = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
            let started = Instant::now();
            for w in &wins {
                let mut tabs = Vec::new();
                if let Some(a) = automation.as_ref().filter(|_| started.elapsed() < Duration::from_millis(2500)) {
                    if let Some(t) = tabs_of(a, w.hwnd) {
                        scan.uia_ok = true;
                        tabs = t;
                    }
                }
                scan.windows.push(BrowserWindow { title: w.title.clone(), tabs });
            }
        }
        scan
    }

    #[cfg(test)]
    pub fn close_test_tab(title_lower: &str) {
        use windows::Win32::UI::Accessibility::{IUIAutomationInvokePattern, UIA_InvokePatternId, TreeScope_Children};
        let exe = std::env::var("UIA_EXE").unwrap_or_else(|_| "chrome.exe".into());
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let a = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER).unwrap();
            let tab_cond = a.CreatePropertyCondition(UIA_ControlTypePropertyId, &variant_i32(UIA_TabItemControlTypeId.0)).unwrap();
            for w in windows_of(&exe).iter().filter(|w| w.title.to_lowercase().contains("aiwahtest")) {
                let root = a.ElementFromHandle(HWND(w.hwnd)).unwrap();
                let tabs = root.FindAll(TreeScope_Descendants, &tab_cond).unwrap();
                for i in 0..tabs.Length().unwrap() {
                    let t = tabs.GetElement(i).unwrap();
                    if !t.CurrentName().unwrap().to_string().to_lowercase().starts_with(title_lower) {
                        continue;
                    }
                    let kids = t.FindAll(TreeScope_Children, &a.CreateTrueCondition().unwrap()).unwrap();
                    for k in 0..kids.Length().unwrap() {
                        let btn = kids.GetElement(k).unwrap();
                        if btn.CurrentName().unwrap().to_string() == "Close" {
                            let inv: IUIAutomationInvokePattern = btn.GetCurrentPatternAs(UIA_InvokePatternId).unwrap();
                            inv.Invoke().unwrap();
                            println!("closed tab");
                        }
                    }
                }
            }
        }
    }

    #[cfg(test)]
    pub fn dump_tree(exe: &str, needle: &str) {
        use windows::Win32::UI::Accessibility::{UIA_DocumentControlTypeId};
        let wins = windows_of(exe);
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let automation = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER).unwrap();
            let walker = automation.ControlViewWalker().unwrap();
            for w in wins.iter().filter(|w| w.title.to_lowercase().contains(needle)) {
                println!("WINDOW {:?}", w.title);
                let root = automation.ElementFromHandle(HWND(w.hwnd)).unwrap();
                fn rec(
                    walker: &windows::Win32::UI::Accessibility::IUIAutomationTreeWalker,
                    el: &IUIAutomationElement,
                    depth: usize,
                    doc: i32,
                ) {
                    if depth > 9 {
                        return;
                    }
                    let ct = unsafe { el.CurrentControlType().map(|c| c.0).unwrap_or(0) };
                    let name = unsafe { el.CurrentName().map(|b| b.to_string()).unwrap_or_default() };
                    let class = unsafe { el.CurrentClassName().map(|b| b.to_string()).unwrap_or_default() };
                    println!("{}{} [{}] {:?}", "  ".repeat(depth), ct, class, name.chars().take(90).collect::<String>());
                    if ct == 50019 {
                        let help = unsafe { el.CurrentHelpText().map(|b| b.to_string()).unwrap_or_default() };
                        let status = unsafe { el.CurrentItemStatus().map(|b| b.to_string()).unwrap_or_default() };
                        let desc = unsafe { el.CurrentAriaProperties().map(|b| b.to_string()).unwrap_or_default() };
                        let loc = unsafe { el.CurrentLocalizedControlType().map(|b| b.to_string()).unwrap_or_default() };
                        println!("{}  help={:?} status={:?} aria={:?} loc={:?}", "  ".repeat(depth), help, status, desc, loc);
                        if let Ok(e6) = windows::core::Interface::cast::<windows::Win32::UI::Accessibility::IUIAutomationElement6>(el) {
                            let fd = unsafe { e6.CurrentFullDescription().map(|b| b.to_string()).unwrap_or_default() };
                            println!("{}  fulldesc={:?}", "  ".repeat(depth), fd);
                        }
                    }
                    if class == "AlertIndicatorButton" {
                        let off = unsafe { el.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(false) };
                        let en = unsafe { el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(false) };
                        let rect = unsafe { el.CurrentBoundingRectangle().map(|r| (r.left, r.top, r.right, r.bottom)).unwrap_or_default() };
                        let help = unsafe { el.CurrentHelpText().map(|b| b.to_string()).unwrap_or_default() };
                        println!("{}  offscreen={} enabled={} rect={:?} help={:?}", "  ".repeat(depth), off, en, rect, help);
                    }
                    if ct == doc {
                        return;
                    }
                    let mut child = unsafe { walker.GetFirstChildElement(el).ok() };
                    while let Some(c) = child {
                        rec(walker, &c, depth + 1, doc);
                        child = unsafe { walker.GetNextSiblingElement(&c).ok() };
                    }
                }
                rec(&walker, &root, 0, UIA_DocumentControlTypeId.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_names() {
        assert_eq!(parse_tab_name("Meet - abc-defg-hij"), ("Meet - abc-defg-hij".to_string(), false));
        assert_eq!(
            parse_tab_name("Meet - abc-defg-hij - Microphone recording"),
            ("Meet - abc-defg-hij".to_string(), true)
        );
        assert_eq!(
            parse_tab_name("Meet \u{2013} Weekly sync - Camera and microphone recording"),
            ("Meet \u{2013} Weekly sync".to_string(), true)
        );
        assert_eq!(
            parse_tab_name("Meet - abc-defg-hij - Audio playing - Microphone recording"),
            ("Meet - abc-defg-hij".to_string(), true)
        );
        assert_eq!(parse_tab_name("Inbox - Gmail - Audio playing"), ("Inbox - Gmail".to_string(), false));
        assert_eq!(parse_tab_name("Inbox - Gmail"), ("Inbox - Gmail".to_string(), false));
        assert_eq!(
            parse_tab_name("Meet - abc-defg-hij - Memory usage - 17.3 MB"),
            ("Meet - abc-defg-hij".to_string(), false)
        );
        assert_eq!(parse_tab_name("Q3 - 2 MB"), ("Q3 - 2 MB".to_string(), false));
    }

    #[test]
    #[ignore]
    fn dump_uia_tree() {
        let exe = std::env::var("UIA_EXE").unwrap_or_else(|_| "chrome.exe".into());
        let needle = std::env::var("UIA_NEEDLE").unwrap_or_else(|_| "abc-defg-hij".into()).to_lowercase();
        #[cfg(target_os = "windows")]
        win::dump_tree(&exe, &needle);
        let _ = (exe, needle);
    }

    /// Test helper: close the fake Meet tab of the test browser window (its title has "aiwahtest").
    #[test]
    #[ignore]
    fn close_test_meet_tab() {
        #[cfg(target_os = "windows")]
        win::close_test_tab("meet - abc-defg-hij");
    }
}
