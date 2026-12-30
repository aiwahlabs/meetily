//! AIWAH: follow the operating system's default microphone and output while recording, so
//! plugging headphones in or out (wired, USB, Bluetooth) moves the capture streams without
//! stopping the recording. A device the user picked explicitly is kept, except that it falls
//! back to the default when it disappears.
//!
//! This file holds the pure decision and debounce logic (unit tested), the platform change
//! watchers, and the controller task. The stream swap itself lives in `recording_commands`
//! because it needs the global recording manager. Linux has its own follower there.
#![cfg_attr(target_os = "linux", allow(dead_code))]

use serde::Serialize;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A new default must stay put this long before we switch (Bluetooth profile flaps).
pub const SETTLE: Duration = Duration::from_millis(600);
/// Failed swaps to one target are retried with these waits, then abandoned until the target changes.
const RETRY_WAITS: [Duration; 4] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];
const MAX_FAILURES: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Microphone,
    System,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Keep,
    Switch(String),
}

/// Which device should this role capture from, given what the OS reports?
/// `active_present` is `None` when device presence is unknown (never switch on unknown).
pub fn decide(
    follow_default: bool,
    active: Option<&str>,
    default: Option<&str>,
    active_present: Option<bool>,
) -> Decision {
    let Some(default) = default else { return Decision::Keep };
    if active == Some(default) {
        return Decision::Keep;
    }
    if follow_default || active_present == Some(false) {
        return Decision::Switch(default.to_string());
    }
    Decision::Keep
}

/// Debounce and retry state for one role.
#[derive(Debug)]
pub struct Follower {
    settle: Duration,
    pending: Option<(String, Instant)>,
    failures: u32,
    retry_at: Option<Instant>,
}

impl Follower {
    pub fn new(settle: Duration) -> Self {
        Self { settle, pending: None, failures: 0, retry_at: None }
    }

    /// Feed the current wanted target (`None` = nothing to do). Returns the target to switch
    /// to once it has been stable for the settle time and no retry wait is running.
    pub fn poll(&mut self, candidate: Option<&str>, now: Instant) -> Option<String> {
        let Some(target) = candidate else {
            *self = Self::new(self.settle);
            return None;
        };
        if self.pending.as_ref().map(|(t, _)| t.as_str()) != Some(target) {
            self.pending = Some((target.to_string(), now));
            self.failures = 0;
            self.retry_at = None;
        }
        let since = self.pending.as_ref().map(|(_, s)| *s)?;
        if now.duration_since(since) < self.settle
            || self.failures >= MAX_FAILURES
            || self.retry_at.is_some_and(|t| now < t)
        {
            return None;
        }
        Some(target.to_string())
    }

    /// A switch attempt failed. Returns true when this was the last allowed attempt.
    pub fn failed(&mut self, now: Instant) -> bool {
        self.failures += 1;
        let wait = RETRY_WAITS[(self.failures as usize - 1).min(RETRY_WAITS.len() - 1)];
        self.retry_at = Some(now + wait);
        self.failures >= MAX_FAILURES
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }
}

// ---------------------------------------------------------------------------------------------
// What the UI shows: the devices in use right now and whether each follows the OS default.
// ---------------------------------------------------------------------------------------------

static FOLLOW_FLAGS: Mutex<(bool, bool)> = Mutex::new((true, true));

/// Called once per recording with (microphone follows default, system follows default).
pub fn set_follow_flags(flags: (bool, bool)) {
    *FOLLOW_FLAGS.lock().unwrap() = flags;
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DeviceInUse {
    pub name: String,
    pub label: String,
    pub following_default: bool,
}

#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq)]
pub struct DevicesInUse {
    pub microphone: Option<DeviceInUse>,
    pub system: Option<DeviceInUse>,
}

pub fn devices_in_use(session: &super::RecordingState) -> DevicesInUse {
    let (follow_mic, follow_system) = *FOLLOW_FLAGS.lock().unwrap();
    let describe = |device: Option<std::sync::Arc<super::AudioDevice>>, following_default| {
        device.map(|d| DeviceInUse {
            label: d.label.clone().unwrap_or_else(|| super::devices::device_label(&d.name)),
            name: d.name.clone(),
            following_default,
        })
    };
    DevicesInUse {
        microphone: describe(session.get_microphone_device(), follow_mic),
        system: describe(session.get_system_device(), follow_system),
    }
}

/// Tell the UI which devices are in use (start of recording and after every switch).
pub fn emit_devices_changed<R: tauri::Runtime>(app: &tauri::AppHandle<R>, session: &super::RecordingState) {
    use tauri::Emitter;
    let _ = app.emit("recording-devices-changed", devices_in_use(session));
}

// ---------------------------------------------------------------------------------------------
// Platform change watchers: wake the controller the moment a default device changes.
// ---------------------------------------------------------------------------------------------

#[cfg(windows)]
mod watcher {
    use log::{info, warn};
    use std::sync::{mpsc, Arc};
    use tokio::sync::Notify;
    use windows::core::{implement, PCWSTR};
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::Media::Audio::{
        EDataFlow, ERole, IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl,
        MMDeviceEnumerator, DEVICE_STATE,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    #[implement(IMMNotificationClient)]
    struct Client {
        notify: Arc<Notify>,
    }

    // Any default, add, remove or state change is enough to wake the controller; it re-reads the defaults.
    impl IMMNotificationClient_Impl for Client_Impl {
        fn OnDeviceStateChanged(&self, _id: &PCWSTR, _state: DEVICE_STATE) -> windows::core::Result<()> {
            self.notify.notify_one();
            Ok(())
        }
        fn OnDeviceAdded(&self, _id: &PCWSTR) -> windows::core::Result<()> {
            self.notify.notify_one();
            Ok(())
        }
        fn OnDeviceRemoved(&self, _id: &PCWSTR) -> windows::core::Result<()> {
            self.notify.notify_one();
            Ok(())
        }
        fn OnDefaultDeviceChanged(&self, _flow: EDataFlow, _role: ERole, _id: &PCWSTR) -> windows::core::Result<()> {
            self.notify.notify_one();
            Ok(())
        }
        fn OnPropertyValueChanged(&self, _id: &PCWSTR, _key: &PROPERTYKEY) -> windows::core::Result<()> {
            Ok(())
        }
    }

    /// Owns a COM thread holding the endpoint notification registration.
    pub struct Guard {
        stop: Option<mpsc::Sender<()>>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    pub fn start(notify: Arc<Notify>) -> Option<Guard> {
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let (ready_tx, ready_rx) = mpsc::channel::<bool>();
        let thread = std::thread::Builder::new()
            .name("default-device-watcher".into())
            .spawn(move || unsafe {
                let com_ready = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
                {
                    let registered = (|| -> windows::core::Result<_> {
                        let enumerator: IMMDeviceEnumerator =
                            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                        let client: IMMNotificationClient = Client { notify }.into();
                        enumerator.RegisterEndpointNotificationCallback(&client)?;
                        Ok((enumerator, client))
                    })();
                    match registered {
                        Ok((enumerator, client)) => {
                            let _ = ready_tx.send(true);
                            let _ = stop_rx.recv();
                            let _ = enumerator.UnregisterEndpointNotificationCallback(&client);
                        }
                        Err(e) => {
                            warn!("Default-device notifications unavailable ({e}); polling only");
                            let _ = ready_tx.send(false);
                        }
                    }
                }
                if com_ready {
                    CoUninitialize();
                }
            })
            .ok()?;
        match ready_rx.recv_timeout(std::time::Duration::from_secs(3)) {
            Ok(true) => {
                info!("Default-device change notifications registered");
                Some(Guard { stop: Some(stop_tx), thread: Some(thread) })
            }
            _ => None,
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            drop(self.stop.take());
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod watcher {
    use cidre::{core_audio as ca, os};
    use log::{info, warn};
    use std::sync::Arc;
    use tokio::sync::Notify;

    struct CallbackData {
        notify: Arc<Notify>,
    }

    extern "C-unwind" fn default_device_changed(
        _obj_id: ca::Obj,
        _number_addresses: u32,
        _addresses: *const ca::PropAddr,
        client_data: *mut (),
    ) -> os::Status {
        let data = unsafe { &*(client_data as *const CallbackData) };
        data.notify.notify_one();
        os::Status::NO_ERR
    }

    const SELECTORS: [ca::PropSelector; 2] =
        [ca::PropSelector::HW_DEFAULT_INPUT_DEVICE, ca::PropSelector::HW_DEFAULT_OUTPUT_DEVICE];

    pub struct Guard {
        data_ptr: *mut CallbackData,
    }

    // SAFETY: the pointer is only used to unregister on drop; the data is Send + Sync.
    unsafe impl Send for Guard {}

    pub fn start(notify: Arc<Notify>) -> Option<Guard> {
        let data_ptr = Box::into_raw(Box::new(CallbackData { notify }));
        let ptr = data_ptr as *mut ();
        let mut registered = 0;
        for selector in SELECTORS {
            match ca::System::OBJ.add_prop_listener(&selector.global_addr(), default_device_changed, ptr) {
                Ok(()) => registered += 1,
                Err(e) => warn!("Failed to register default-device listener: {:?}", e),
            }
        }
        if registered == 0 {
            unsafe { let _ = Box::from_raw(data_ptr); }
            return None;
        }
        info!("Default-device change listeners registered ({})", registered);
        Some(Guard { data_ptr })
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            let ptr = self.data_ptr as *mut ();
            for selector in SELECTORS {
                let _ = ca::System::OBJ.remove_prop_listener(&selector.global_addr(), default_device_changed, ptr);
            }
            // Leaked on purpose: an in-flight callback may still read it (same as device_monitor.rs).
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod watcher {
    pub struct Guard;
    pub fn start(_notify: std::sync::Arc<tokio::sync::Notify>) -> Option<Guard> {
        None
    }
}

// ---------------------------------------------------------------------------------------------
// Controller (Windows and macOS; Linux follows defaults in recording_commands).
// ---------------------------------------------------------------------------------------------

#[cfg(not(target_os = "linux"))]
mod controller {
    use super::*;
    use crate::audio::recording_commands::{session_live, swap_role_stream, SwapOutcome};
    use crate::audio::recording_state::RecordingState;
    use crate::audio::{default_input_device, default_output_device};
    use log::{info, warn};
    use std::sync::Arc;
    use tauri::{AppHandle, Emitter, Runtime};

    /// Safety-net poll when no notification arrives, and the cadence while a change settles.
    const IDLE_POLL: Duration = Duration::from_secs(3);
    const SETTLING_POLL: Duration = Duration::from_millis(250);
    const QUERY_TIMEOUT: Duration = Duration::from_secs(3);

    async fn query_defaults() -> Option<(Option<String>, Option<String>)> {
        let query = tokio::task::spawn_blocking(|| {
            (
                default_input_device().ok().map(|d| d.name),
                default_output_device().ok().map(|d| d.name),
            )
        });
        // A stalled device query (seen during Bluetooth transitions) must not wedge the loop.
        tokio::time::timeout(QUERY_TIMEOUT, query).await.ok()?.ok()
    }

    fn active_name(session: &RecordingState, microphone: bool) -> Option<String> {
        let device = if microphone { session.get_microphone_device() } else { session.get_system_device() };
        device.map(|d| d.name.clone())
    }

    async fn switch<R: Runtime>(
        app: &AppHandle<R>,
        session: &Arc<RecordingState>,
        microphone: bool,
        target: &str,
        expected: Option<&str>,
    ) -> Result<bool, String> {
        #[cfg(target_os = "macos")]
        // A sleeping Bluetooth output can leave the new input silent; same wake as the disconnect fallback.
        if let Err(e) = crate::audio::recording_manager::wake_audio_connection_for_swap(target).await {
            log::debug!("Pre-swap audio wake failed: {e}");
        }
        match swap_role_stream(microphone, target, expected, session).await? {
            SwapOutcome::Skipped => Ok(false),
            SwapOutcome::Done => {
                let payload = serde_json::json!({
                    "device_name": target,
                    "device_label": crate::audio::devices::device_label(target),
                });
                let _ = app.emit(if microphone { "mic-device-switched" } else { "system-device-switched" }, payload);
                super::emit_devices_changed(app, session);
                Ok(true)
            }
        }
    }

    /// Follow the OS defaults for the roles the user left on Automatic until the session ends.
    pub fn spawn_follow_task<R: Runtime>(app: AppHandle<R>, session: Arc<RecordingState>, follow: (bool, bool)) {
        if !follow.0 && !follow.1 {
            return;
        }
        tokio::spawn(async move {
            let notify = Arc::new(tokio::sync::Notify::new());
            let _watcher = watcher::start(notify.clone());
            let mut followers = [Follower::new(SETTLE), Follower::new(SETTLE)];
            info!("[DEVICE_FOLLOW] Following defaults (microphone: {}, system: {})", follow.0, follow.1);
            let mut next_wait = IDLE_POLL;
            loop {
                tokio::select! {
                    _ = notify.notified() => {}
                    _ = tokio::time::sleep(next_wait) => {}
                }
                if !session_live(&session) {
                    break;
                }
                let Some((default_mic, default_system)) = query_defaults().await else { continue };
                for (index, (follows, default)) in [(follow.0, default_mic), (follow.1, default_system)].into_iter().enumerate() {
                    if !follows {
                        continue;
                    }
                    let microphone = index == 0;
                    let active = active_name(&session, microphone);
                    let wanted = match decide(true, active.as_deref(), default.as_deref(), None) {
                        Decision::Switch(target) => Some(target),
                        Decision::Keep => None,
                    };
                    let Some(target) = followers[index].poll(wanted.as_deref(), Instant::now()) else { continue };
                    info!("[DEVICE_FOLLOW] {} default changed: {:?} -> '{}'",
                        if microphone { "Microphone" } else { "System audio" }, active, target);
                    match switch(&app, &session, microphone, &target, active.as_deref()).await {
                        Ok(_) => {}
                        Err(e) => {
                            warn!("[DEVICE_FOLLOW] Switch to '{}' failed: {}", target, e);
                            if !session_live(&session) {
                                break;
                            }
                            if followers[index].failed(Instant::now()) {
                                let _ = app.emit("mic-swap-failed", serde_json::json!({
                                    "error": e,
                                    "device_name": target,
                                    "device_label": crate::audio::devices::device_label(&target),
                                    "role": if microphone { "microphone" } else { "system" },
                                }));
                            }
                        }
                    }
                }
                next_wait = if followers.iter().any(Follower::is_pending) { SETTLING_POLL } else { IDLE_POLL };
            }
            info!("[DEVICE_FOLLOW] Stopped");
        });
    }

    /// The system-audio device the user picked is gone: capture the default output instead.
    pub async fn fallback_system_to_default<R: Runtime>(
        app: AppHandle<R>,
        session: Arc<RecordingState>,
        missing: String,
    ) {
        if active_name(&session, false).as_deref() != Some(missing.as_str()) {
            return;
        }
        let Some((_, Some(default))) = query_defaults().await else { return };
        if default == missing || !session_live(&session) {
            return;
        }
        info!("[DEVICE_FOLLOW] System audio device '{}' disappeared; using '{}'", missing, default);
        if let Err(e) = switch(&app, &session, false, &default, Some(&missing)).await {
            warn!("[DEVICE_FOLLOW] System audio fallback failed: {}", e);
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub(super) use controller::{fallback_system_to_default, spawn_follow_task};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_role_follows_the_default() {
        assert_eq!(decide(true, Some("Built-in Mic"), Some("Headset Mic"), None), Decision::Switch("Headset Mic".into()));
        assert_eq!(decide(true, Some("Headset Mic"), Some("Headset Mic"), None), Decision::Keep);
    }

    #[test]
    fn missing_active_device_is_replaced_when_following() {
        assert_eq!(decide(true, None, Some("Speakers"), None), Decision::Switch("Speakers".into()));
    }

    #[test]
    fn unknown_default_never_switches() {
        assert_eq!(decide(true, Some("A"), None, None), Decision::Keep);
        assert_eq!(decide(false, Some("A"), None, Some(false)), Decision::Keep);
    }

    #[test]
    fn explicit_choice_is_kept_while_present_or_unknown() {
        assert_eq!(decide(false, Some("USB Mic"), Some("Headset Mic"), Some(true)), Decision::Keep);
        assert_eq!(decide(false, Some("USB Mic"), Some("Headset Mic"), None), Decision::Keep);
    }

    #[test]
    fn explicit_choice_falls_back_to_default_when_it_disappears() {
        assert_eq!(decide(false, Some("USB Mic"), Some("Built-in Mic"), Some(false)), Decision::Switch("Built-in Mic".into()));
        // Already on the default: nothing to do even if reported missing.
        assert_eq!(decide(false, Some("Built-in Mic"), Some("Built-in Mic"), Some(false)), Decision::Keep);
    }

    #[test]
    fn change_waits_for_the_settle_time() {
        let t0 = Instant::now();
        let mut f = Follower::new(Duration::from_millis(600));
        assert_eq!(f.poll(Some("B"), t0), None);
        assert_eq!(f.poll(Some("B"), t0 + Duration::from_millis(599)), None);
        assert_eq!(f.poll(Some("B"), t0 + Duration::from_millis(600)), Some("B".into()));
    }

    #[test]
    fn flapping_target_restarts_the_settle_timer() {
        let t0 = Instant::now();
        let mut f = Follower::new(Duration::from_millis(600));
        f.poll(Some("B"), t0);
        // Bluetooth flips to the hands-free endpoint before B settled.
        assert_eq!(f.poll(Some("C"), t0 + Duration::from_millis(500)), None);
        assert_eq!(f.poll(Some("C"), t0 + Duration::from_millis(1000)), None);
        assert_eq!(f.poll(Some("C"), t0 + Duration::from_millis(1100)), Some("C".into()));
    }

    #[test]
    fn change_that_reverts_before_settling_is_ignored() {
        let t0 = Instant::now();
        let mut f = Follower::new(Duration::from_millis(600));
        f.poll(Some("B"), t0);
        assert_eq!(f.poll(None, t0 + Duration::from_millis(300)), None);
        assert!(!f.is_pending());
        // A later change starts a fresh timer.
        assert_eq!(f.poll(Some("B"), t0 + Duration::from_millis(900)), None);
    }

    #[test]
    fn failures_back_off_then_give_up_until_the_target_changes() {
        let t0 = Instant::now();
        let mut f = Follower::new(Duration::ZERO);
        let mut now = t0;
        assert_eq!(f.poll(Some("B"), now), Some("B".into()));
        assert!(!f.failed(now));
        assert_eq!(f.poll(Some("B"), now + Duration::from_millis(900)), None);
        now += Duration::from_secs(1);
        assert_eq!(f.poll(Some("B"), now), Some("B".into()));
        f.failed(now);
        now += Duration::from_secs(2);
        assert_eq!(f.poll(Some("B"), now), Some("B".into()));
        f.failed(now);
        now += Duration::from_secs(4);
        assert_eq!(f.poll(Some("B"), now), Some("B".into()));
        f.failed(now);
        now += Duration::from_secs(8);
        assert_eq!(f.poll(Some("B"), now), Some("B".into()));
        assert!(f.failed(now));
        now += Duration::from_secs(60);
        assert_eq!(f.poll(Some("B"), now), None);
        // A different default is a new attempt.
        assert_eq!(f.poll(Some("C"), now), Some("C".into()));
    }

    #[test]
    fn devices_in_use_reports_labels_and_follow_flags() {
        use crate::audio::{AudioDevice, DeviceType, RecordingState};
        let state = RecordingState::new();
        state.set_microphone_device(std::sync::Arc::new(AudioDevice::new("Headset Mic".into(), DeviceType::Input)));
        set_follow_flags((true, false));
        let in_use = devices_in_use(&state);
        let mic = in_use.microphone.unwrap();
        assert_eq!((mic.name.as_str(), mic.following_default), ("Headset Mic", true));
        assert!(in_use.system.is_none());
        state.set_system_device(std::sync::Arc::new(AudioDevice::new("Speakers".into(), DeviceType::Output)));
        assert!(!devices_in_use(&state).system.unwrap().following_default);
        set_follow_flags((true, true));
    }

    /// Prints what the OS currently reports as default devices. Run by hand:
    /// `cargo test --release --lib -- --ignored --nocapture print_current_default_devices`
    #[test]
    #[ignore = "needs real audio hardware"]
    fn print_current_default_devices() {
        let mic = crate::audio::default_input_device().map(|d| d.name);
        let out = crate::audio::default_output_device().map(|d| d.name);
        println!("default microphone: {:?}", mic);
        println!("default output:     {:?}", out);
        assert!(mic.is_ok() || out.is_ok(), "no default input or output device found");
    }
}
