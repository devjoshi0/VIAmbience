#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hidapi::HidApi;
#[cfg(feature = "dxgi-capture")]
use viambience::capture::DxgiCapturer;
use viambience::capture::{enumerate_monitors, CaptureError, GdiCapturer, MonitorInfo};
use viambience::color::{
    calibrate_led_hue, compute_auto_brightness, AmbientSmoother, CINEMA_DEADBAND_HUE,
    CINEMA_DEADBAND_SAT, DEADBAND_HUE, DEADBAND_SAT, FLASH_SAFE_DEADBAND_HUE,
    FLASH_SAFE_DEADBAND_SAT,
};
use viambience::config::{
    parse_via_json_profile, AmbienceMode, CaptureBackend, Config, ProbeMode, ProbeRecord,
};
use viambience::file_dialog::pick_via_json_file;
use viambience::hid::{
    available_via_devices, select_preferred_device, HidCandidate, KeyboardSink, Transport,
    ViaHidSink,
};
use viambience::log_util::log_line;
use viambience::mutex::SingleInstanceGuard;
use viambience::openrgb::OpenRgbSink;
use viambience::royuan::{
    available_royuan_devices, RoyuanCandidate, RoyuanHidSink, ROYUAN_DEADBAND_HUE,
    ROYUAN_DEADBAND_SAT, ROYUAN_MIN_STREAM_INTERVAL, ROYUAN_STALL_RECOVERY,
};
use viambience::panel::{CompactPanel, PanelAction, PanelSnapshot};
use viambience::startup::{is_run_on_startup_enabled, set_run_on_startup};
use viambience::tray::{
    TrayIconKind, TrayState, MENU_ID_OPEN_PANEL, MENU_ID_PAUSE, MENU_ID_QUIT,
    MENU_ID_REFRESH_MONITORS, MENU_ID_STARTUP, MENU_ID_UPDATE, MENU_PREFIX_BRIGHTNESS,
    MENU_PREFIX_MONITOR,
};
use viambience::updater::{
    check_for_update, cleanup_old_binary, download_and_replace, spawn_relaunched, UpdateInfo,
    CURRENT_VERSION,
};
use tray_icon::menu::MenuEvent;
use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, PostMessageW, PostQuitMessage,
    RegisterClassW, RegisterWindowMessageW, TranslateMessage, MSG, WM_APP, WM_DISPLAYCHANGE,
    WM_QUIT, WNDCLASSW, WS_POPUP,
};

const WM_WORKER_EVENT: u32 = WM_APP + 1;
const WM_TRAY_MENU_EVENT: u32 = WM_APP + 2;
const WM_TRAY_ICON_EVENT: u32 = WM_APP + 3;
const WM_PANEL_ACTION: u32 = WM_APP + 4;
const WM_DEVICECHANGE: u32 = 0x0219;
const WM_DEVICE_CHANGED: u32 = WM_APP + 5;
const WM_UPDATE_EVENT: u32 = WM_APP + 6;

#[derive(Debug, Clone)]
enum UpdateEvent {
    CheckDone {
        result: Result<Option<UpdateInfo>, String>,
        manual: bool,
    },
    InstallFailed(String),
    InstallSucceeded,
}

#[derive(Debug, Clone)]
enum WorkerCommand {
    TestConnection,
    TestColorTeal,
    SaveVerdict(ProbeMode),
    CycleProfile,
    LoadViaJson(std::path::PathBuf),
    ClearVerdictHold,
    RescanDevices,
}

#[derive(Debug, Clone)]
struct SharedState {
    config: Config,
    paused: bool,
    quit: bool,
    monitor_dirty: bool,
    brightness_dirty: bool,
}

#[derive(Debug, Clone)]
enum UiUpdate {
    Status {
        text: String,
        kind: TrayIconKind,
        connected: bool,
        device_name: String,
        transport_label: String,
        profile_label: String,
        probe_mode: ProbeMode,
        flash_safe_active: bool,
        flash_min_interval_s: u64,
    },
    PreviewHs {
        hue: u8,
        sat: u8,
        live_brightness: u8,
    },
    LastSent {
        text: String,
    },
    TestResult {
        message: String,
        ok: Option<bool>,
        awaiting_verdict: bool,
    },
}

fn wake(hwnd_raw: usize, msg: u32) {
    if hwnd_raw != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd_raw as *mut _)), msg, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_DEVICECHANGE {
        let _ = PostMessageW(Some(hwnd), WM_DEVICE_CHANGED, WPARAM(0), LPARAM(0));
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn create_hidden_popup_window() -> Result<HWND, String> {
    let hinstance = unsafe { GetModuleHandleW(None) }
        .map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
    let class_name = w!("VIAmbienceHiddenWindow");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: class_name,
        ..Default::default()
    };
    unsafe { RegisterClassW(&wc) };

    // Top-level WS_POPUP (never shown) receives both WM_DISPLAYCHANGE and TaskbarCreated.
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            class_name,
            w!("VIAmbience"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
    }
    .map_err(|e| format!("CreateWindowExW failed: {e}"))?;
    Ok(hwnd)
}

fn next_backoff(current: Duration) -> Duration {
    match current.as_secs() {
        0 | 1 => Duration::from_secs(2),
        _ => Duration::from_secs(5),
    }
}

fn active_monitor_label(monitors: &[MonitorInfo], active_id: &str) -> String {
    if monitors.is_empty() {
        return "No monitor".into();
    }
    if !active_id.is_empty() {
        if let Some(m) = monitors.iter().find(|m| m.id == active_id) {
            return m.menu_label();
        }
    }
    monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
        .map(|m| m.menu_label())
        .unwrap_or_else(|| "Primary".into())
}

fn worker_loop(
    shared: Arc<(Mutex<SharedState>, Condvar)>,
    cmd_rx: Receiver<WorkerCommand>,
    ui_tx: Sender<UiUpdate>,
    hwnd_raw: usize,
) {
    let mut last_status_key = String::new();
    let mut send_status = |text: String,
                           kind: TrayIconKind,
                           connected: bool,
                           device_name: String,
                           label: String,
                           profile_label: String,
                           mode: ProbeMode,
                           flash_safe_active: bool,
                           flash_min_interval_s: u64| {
        let key = format!(
            "{text}|{kind:?}|{connected}|{device_name}|{label}|{profile_label}|{mode:?}|{flash_safe_active}|{flash_min_interval_s}"
        );
        if key != last_status_key {
            last_status_key = key;
            let _ = ui_tx.send(UiUpdate::Status {
                text,
                kind,
                connected,
                device_name,
                transport_label: label,
                profile_label,
                probe_mode: mode,
                flash_safe_active,
                flash_min_interval_s,
            });
            wake(hwnd_raw, WM_WORKER_EVENT);
        }
    };

    let mut api = match HidApi::new() {
        Ok(a) => a,
        Err(e) => {
            log_line("hid", &format!("HidApi::new failed: {e}"));
            send_status(
                "HID init failed".into(),
                TrayIconKind::Disconnected,
                false,
                "VIA Keyboard".into(),
                "None".into(),
                "QMK (0-255, FX 1)".into(),
                ProbeMode::Unverified,
                false,
                10,
            );
            return;
        }
    };

    let mut sink: Option<Box<dyn KeyboardSink>> = None;
    let mut active_device: Option<HidCandidate> = None;
    let mut active_royuan: Option<RoyuanCandidate> = None;
    let mut active_openrgb_name: Option<String> = None;
    let mut active_flash_safe = false;
    let mut last_seen_device: Option<HidCandidate> = None;
    let mut last_seen_royuan: Option<RoyuanCandidate> = None;
    let mut last_auto_tested_key: Option<(u16, u16, Transport)> = None;
    let mut verdict_hold = false;
    let mut last_openrgb_try: Option<Instant> = None;

    let mut gdi_capturer: Option<GdiCapturer> = None;
    #[cfg(feature = "dxgi-capture")]
    let mut dxgi_capturer: Option<DxgiCapturer> = None;
    let mut active_backend: Option<CaptureBackend> = None;
    #[cfg(feature = "dxgi-capture")]
    let mut last_dxgi_retry_at: Option<Instant> = None;

    let mut smoother = AmbientSmoother::new();
    let mut backoff = Duration::from_secs(1);
    let mut last_retry_at: Option<Instant> = None;
    let mut last_send_at: Option<Instant> = None;
    let mut last_preview_at = Instant::now();
    let mut last_preview_val: Option<(u8, u8, u8)> = None;
    let mut last_tick_at = Instant::now();
    let mut last_brightness_send_at: Option<Instant> = None;
    let mut last_stats: Option<viambience::color::SampleStats> = None;
    let mut pending_color: Option<viambience::color::HsColor> = None;
    let mut active_brightness = 5u8;

    loop {
        // Drain interactive UI test commands promptly (even while ambience is OFF/paused).
        while let Ok(cmd) = cmd_rx.try_recv() {
            if matches!(cmd, WorkerCommand::ClearVerdictHold) {
                verdict_hold = false;
                last_retry_at = None;
                continue;
            }
            if matches!(cmd, WorkerCommand::RescanDevices) {
                last_retry_at = None;
                last_auto_tested_key = None;
                backoff = Duration::from_secs(1);
                continue;
            }

            let _ = api.refresh_devices();
            let avail = available_via_devices(&api);
            let live_cfg = shared.0.lock().unwrap().config.clone();
            let selected = select_preferred_device(&avail, &live_cfg);

            match cmd {
                WorkerCommand::TestConnection => {
                    verdict_hold = false;
                    sink = None;
                    active_device = None;
                    active_royuan = None;
                    active_openrgb_name = None;
                    let Some((dev, mode)) = selected else {
                        if let Some(roy) = available_royuan_devices(&api).into_iter().next() {
                            let rmode = live_cfg.probe_mode(roy.vid, roy.pid);
                            last_seen_royuan = Some(roy.clone());
                            match RoyuanHidSink::open_candidate(&api, &roy)
                                .and_then(|mut s| s.read_device_state())
                            {
                                Ok(rb) => {
                                    let (h, s) = rb.hs_255();
                                    let msg = format!(
                                        "OK ({} ID {}) - Mode {} Bri {} Flag {} RGB({},{},{})",
                                        roy.short_label(),
                                        rb.device_id,
                                        rb.mode,
                                        rb.brightness,
                                        rb.flags,
                                        rb.r,
                                        rb.g,
                                        rb.b
                                    );
                                    log_line("test", &format!("TestConnection ROYUAN: {msg}"));
                                    send_status(
                                        format!("{} (ROYUAN)", roy.short_label()),
                                        if rmode == ProbeMode::RamOnly {
                                            TrayIconKind::Connected
                                        } else {
                                            TrayIconKind::Blocked
                                        },
                                        true,
                                        roy.display_name(),
                                        roy.transport.label().into(),
                                        "ROYUAN (0-4, FX 1)".into(),
                                        rmode,
                                        live_cfg.allow_flash_safe_mode
                                            && rmode == ProbeMode::FlashWrite,
                                        live_cfg.flash_min_interval_s,
                                    );
                                    let _ = ui_tx.send(UiUpdate::PreviewHs {
                                        hue: h,
                                        sat: s,
                                        live_brightness: (rb.brightness * 2).min(9),
                                    });
                                    let _ = ui_tx.send(UiUpdate::TestResult {
                                        message: msg,
                                        ok: Some(true),
                                        awaiting_verdict: false,
                                    });
                                }
                                Err(e) => {
                                    log_line("test", &format!("ROYUAN test failed: {e}"));
                                    let user_msg = if e.contains("os error 31") {
                                        "Keyboard endpoint stalled (error 31). Unplug & replug USB cable."
                                            .to_string()
                                    } else {
                                        format!("ROYUAN read failed: {e}")
                                    };
                                    let _ = ui_tx.send(UiUpdate::TestResult {
                                        message: user_msg,
                                        ok: Some(false),
                                        awaiting_verdict: false,
                                    });
                                }
                            }
                            last_retry_at = None;
                            wake(hwnd_raw, WM_WORKER_EVENT);
                            continue;
                        }
                        if let Ok(Some(orgb)) = OpenRgbSink::try_connect_default() {
                            let name = orgb.device_name().to_string();
                            let msg = format!("OK (OpenRGB Direct: {name}) - RAM-only mode ready.");
                            log_line("test", &format!("TestConnection: {msg}"));
                            send_status(
                                format!("Connected: {name} (OpenRGB)"),
                                TrayIconKind::Connected,
                                true,
                                name,
                                "OpenRGB".into(),
                                "Direct (RAM)".into(),
                                ProbeMode::RamOnly,
                                false,
                                live_cfg.flash_min_interval_s,
                            );
                            let _ = ui_tx.send(UiUpdate::TestResult {
                                message: msg,
                                ok: Some(true),
                                awaiting_verdict: false,
                            });
                            last_retry_at = None;
                            wake(hwnd_raw, WM_WORKER_EVENT);
                            continue;
                        }
                        log_line("test", "TestConnection: no VIA Raw HID or OpenRGB device found");
                        let _ = ui_tx.send(UiUpdate::TestResult {
                            message:
                                "No VIA (0xFF60:0x61) or OpenRGB server found. Check USB, 2.4G, BT, or OpenRGB."
                                    .into(),
                            ok: Some(false),
                            awaiting_verdict: false,
                        });
                        wake(hwnd_raw, WM_WORKER_EVENT);
                        continue;
                    };
                    last_seen_device = Some(dev.clone());
                    let initial_profile = live_cfg.via_profile_for(dev.vid, dev.pid);
                    match ViaHidSink::open_with_profile(&api, &dev, initial_profile)
                        .and_then(|mut s| s.read_device_state_auto())
                    {
                        Ok((rb, detected)) => {
                            if !live_cfg.has_explicit_profile(dev.vid, dev.pid)
                                && detected != initial_profile
                            {
                                let mut guard = shared.0.lock().unwrap();
                                guard.config.set_via_profile(dev.vid, dev.pid, detected);
                                let _ = guard.config.save();
                            }
                            let msg = format!(
                                "OK ({} {} Ch{}) - Bright {} FX {} H {} S {}",
                                rb.name,
                                rb.transport.label(),
                                rb.channel_id,
                                rb.brightness,
                                rb.effect,
                                rb.hue,
                                rb.sat
                            );
                            log_line("test", &format!("TestConnection: {msg}"));
                            send_status(
                                format!("Connected: {} {}", rb.name, rb.transport.label()),
                                if mode == ProbeMode::RamOnly {
                                    TrayIconKind::Connected
                                } else {
                                    TrayIconKind::Blocked
                                },
                                true,
                                rb.name,
                                rb.transport.label().into(),
                                detected.short_label(),
                                mode,
                                live_cfg.allow_flash_safe_mode && mode == ProbeMode::FlashWrite,
                                live_cfg.flash_min_interval_s,
                            );
                            let _ = ui_tx.send(UiUpdate::TestResult {
                                message: msg,
                                ok: Some(true),
                                awaiting_verdict: false,
                            });
                            let _ = ui_tx.send(UiUpdate::PreviewHs {
                                hue: rb.hue,
                                sat: rb.sat,
                                live_brightness: rb.brightness,
                            });
                        }
                        Err(e) => {
                            log_line("test", &format!("TestConnection failed: {e}"));
                            let _ = ui_tx.send(UiUpdate::TestResult {
                                message: format!("Keyboard offline/no reply: {e}"),
                                ok: Some(false),
                                awaiting_verdict: false,
                            });
                        }
                    }
                    last_retry_at = None;
                    wake(hwnd_raw, WM_WORKER_EVENT);
                }
                WorkerCommand::TestColorTeal => {
                    let Some((dev, _)) = selected else {
                        if let Some(roy) = available_royuan_devices(&api).into_iter().next() {
                            sink = None;
                            active_device = None;
                            active_royuan = None;
                            active_openrgb_name = None;
                            verdict_hold = true;
                            last_seen_royuan = Some(roy.clone());
                            match RoyuanHidSink::open_candidate(&api, &roy).and_then(|mut s| {
                                s.set_brightness(active_brightness.max(5))?;
                                s.set_color(128, 255)
                            }) {
                                Ok(()) => {
                                    let _ = ui_tx.send(UiUpdate::PreviewHs {
                                        hue: 128,
                                        sat: 255,
                                        live_brightness: active_brightness.max(5),
                                    });
                                    let _ = ui_tx.send(UiUpdate::TestResult {
                                        message: format!(
                                            "Sent teal ({} ROYUAN). Power-cycle keyboard, then pick below:",
                                            roy.display_name()
                                        ),
                                        ok: None,
                                        awaiting_verdict: true,
                                    });
                                }
                                Err(e) => {
                                    verdict_hold = false;
                                    let _ = ui_tx.send(UiUpdate::TestResult {
                                        message: format!("ROYUAN color test failed: {e}"),
                                        ok: Some(false),
                                        awaiting_verdict: false,
                                    });
                                }
                            }
                            wake(hwnd_raw, WM_WORKER_EVENT);
                            continue;
                        }
                        let _ = ui_tx.send(UiUpdate::TestResult {
                            message: "No VIA or ROYUAN keyboard connected to test.".into(),
                            ok: Some(false),
                            awaiting_verdict: false,
                        });
                        wake(hwnd_raw, WM_WORKER_EVENT);
                        continue;
                    };
                    sink = None;
                    active_device = None;
                    active_openrgb_name = None;
                    verdict_hold = true;
                    last_seen_device = Some(dev.clone());
                    let profile = live_cfg.via_profile_for(dev.vid, dev.pid);
                    match ViaHidSink::open_with_profile(&api, &dev, profile).and_then(|mut s| {
                        s.set_static_mode()?;
                        s.set_brightness(active_brightness.max(5))?;
                        s.set_color(128, 255)
                    }) {
                        Ok(()) => {
                            let _ = ui_tx.send(UiUpdate::PreviewHs {
                                hue: 128,
                                sat: 255,
                                live_brightness: active_brightness.max(5),
                            });
                            let _ = ui_tx.send(UiUpdate::TestResult {
                                message: format!(
                                    "Sent teal ({}). Power-cycle keyboard, then pick below:",
                                    dev.short_label()
                                ),
                                ok: None,
                                awaiting_verdict: true,
                            });
                        }
                        Err(e) => {
                            verdict_hold = false;
                            let _ = ui_tx.send(UiUpdate::TestResult {
                                message: format!("Color test failed: {e}"),
                                ok: Some(false),
                                awaiting_verdict: false,
                            });
                        }
                    }
                    wake(hwnd_raw, WM_WORKER_EVENT);
                }
                WorkerCommand::CycleProfile => {
                    let target = selected
                        .map(|(d, _)| d)
                        .or_else(|| last_seen_device.clone());
                    let Some(dev) = target else {
                        let _ = ui_tx.send(UiUpdate::TestResult {
                            message: "Connect a VIA keyboard first to switch its profile.".into(),
                            ok: Some(false),
                            awaiting_verdict: false,
                        });
                        wake(hwnd_raw, WM_WORKER_EVENT);
                        continue;
                    };
                    let next = live_cfg.via_profile_for(dev.vid, dev.pid).next_preset();
                    {
                        let mut guard = shared.0.lock().unwrap();
                        guard.config.set_via_profile(dev.vid, dev.pid, next);
                        let _ = guard.config.save();
                    }
                    sink = None;
                    active_device = None;
                    last_retry_at = None;
                    let _ = ui_tx.send(UiUpdate::TestResult {
                        message: format!(
                            "Profile set for {}: {}",
                            dev.display_name(),
                            next.short_label()
                        ),
                        ok: Some(true),
                        awaiting_verdict: false,
                    });
                    send_status(
                        format!("{} ({})", dev.display_name(), dev.transport.label()),
                        if live_cfg.probe_mode(dev.vid, dev.pid) == ProbeMode::RamOnly {
                            TrayIconKind::Connected
                        } else {
                            TrayIconKind::Blocked
                        },
                        true,
                        dev.display_name(),
                        dev.transport.label().into(),
                        next.short_label(),
                        live_cfg.probe_mode(dev.vid, dev.pid),
                        active_flash_safe,
                        live_cfg.flash_min_interval_s,
                    );
                    wake(hwnd_raw, WM_WORKER_EVENT);
                }
                WorkerCommand::LoadViaJson(path) => {
                    let target = selected
                        .map(|(d, _)| d)
                        .or_else(|| last_seen_device.clone());
                    let Some(dev) = target else {
                        let _ = ui_tx.send(UiUpdate::TestResult {
                            message: "Connect a VIA keyboard first before loading its JSON.".into(),
                            ok: Some(false),
                            awaiting_verdict: false,
                        });
                        wake(hwnd_raw, WM_WORKER_EVENT);
                        continue;
                    };
                    match std::fs::read_to_string(&path)
                        .map_err(|e| format!("Failed to read JSON: {e}"))
                        .and_then(|raw| {
                            parse_via_json_profile(&raw).ok_or_else(|| {
                                "No RGB Matrix or RGBLight settings found in that JSON.".to_string()
                            })
                        }) {
                        Ok(prof) => {
                            {
                                let mut guard = shared.0.lock().unwrap();
                                guard.config.set_via_profile(dev.vid, dev.pid, prof);
                                let _ = guard.config.save();
                            }
                            sink = None;
                            active_device = None;
                            last_retry_at = None;
                            let msg = format!(
                                "Loaded JSON for {}: {}",
                                dev.display_name(),
                                prof.short_label()
                            );
                            log_line("profile", &msg);
                            send_status(
                                format!("{} ({})", dev.display_name(), dev.transport.label()),
                                if live_cfg.probe_mode(dev.vid, dev.pid) == ProbeMode::RamOnly {
                                    TrayIconKind::Connected
                                } else {
                                    TrayIconKind::Blocked
                                },
                                true,
                                dev.display_name(),
                                dev.transport.label().into(),
                                prof.short_label(),
                                live_cfg.probe_mode(dev.vid, dev.pid),
                                active_flash_safe,
                                live_cfg.flash_min_interval_s,
                            );
                            let _ = ui_tx.send(UiUpdate::TestResult {
                                message: msg,
                                ok: Some(true),
                                awaiting_verdict: false,
                            });
                        }
                        Err(e) => {
                            let _ = ui_tx.send(UiUpdate::TestResult {
                                message: e,
                                ok: Some(false),
                                awaiting_verdict: false,
                            });
                        }
                    }
                    wake(hwnd_raw, WM_WORKER_EVENT);
                }
                WorkerCommand::SaveVerdict(mode) => {
                    let via_target = selected
                        .map(|(d, _)| (d.vid, d.pid, d.short_label()))
                        .or_else(|| last_seen_device.as_ref().map(|d| (d.vid, d.pid, d.short_label())))
                        .or_else(|| last_seen_royuan.as_ref().map(|d| (d.vid, d.pid, d.short_label())));
                    let Some((vid, pid, label)) = via_target else {
                        let _ = ui_tx.send(UiUpdate::TestResult {
                            message: "Reconnect keyboard before saving verdict.".into(),
                            ok: Some(false),
                            awaiting_verdict: false,
                        });
                        wake(hwnd_raw, WM_WORKER_EVENT);
                        continue;
                    };
                    let ts = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    {
                        let mut guard = shared.0.lock().unwrap();
                        guard.config.set_probe_record(
                            vid,
                            pid,
                            ProbeRecord {
                                mode,
                                verified_at: format!("unix:{ts}"),
                                firmware_note: "ui-probe".into(),
                                profile: None,
                            },
                        );
                        let _ = guard.config.save();
                    }
                    verdict_hold = false;
                    last_retry_at = None;
                    let (msg, ok) = match mode {
                        ProbeMode::RamOnly => (
                            format!("Saved {label} as RAM-only. Ambience unlocked."),
                            Some(true),
                        ),
                        _ => (
                            format!(
                                "Saved {label} as flash-write. Streaming stays blocked."
                            ),
                            Some(false),
                        ),
                    };
                    log_line("probe", &msg);
                    let _ = ui_tx.send(UiUpdate::TestResult {
                        message: msg,
                        ok,
                        awaiting_verdict: false,
                    });
                    wake(hwnd_raw, WM_WORKER_EVENT);
                }
                WorkerCommand::ClearVerdictHold | WorkerCommand::RescanDevices => {}
            }
        }

        let (cfg, paused, quit, monitor_dirty, brightness_dirty) = {
            let (lock, cvar) = &*shared;
            let mut guard = lock.lock().unwrap();
            let inactive = guard.paused || !guard.config.ambience_enabled || verdict_hold;
            if inactive && !guard.quit {
                gdi_capturer = None;
                #[cfg(feature = "dxgi-capture")]
                {
                    dxgi_capturer = None;
                }
                active_backend = None;
                let status_str = if verdict_hold {
                    "Awaiting safety test verdict"
                } else if guard.paused {
                    "Paused"
                } else {
                    "Ambience Off"
                };
                let probe_mode = last_seen_device
                    .as_ref()
                    .map(|d| guard.config.probe_mode(d.vid, d.pid))
                    .unwrap_or(ProbeMode::Unverified);
                let d_name = last_seen_device
                    .as_ref()
                    .map(|d| d.display_name())
                    .unwrap_or_else(|| "VIA Keyboard".into());
                let t_label = last_seen_device
                    .as_ref()
                    .map(|d| d.transport.label().to_string())
                    .unwrap_or_else(|| "None".into());
                let fs_active =
                    guard.config.allow_flash_safe_mode && probe_mode == ProbeMode::FlashWrite;
                let fs_interval = guard.config.flash_min_interval_s;
                let p_label = last_seen_device
                    .as_ref()
                    .map(|d| guard.config.via_profile_for(d.vid, d.pid).short_label())
                    .unwrap_or_else(|| "QMK (0-255, FX 1)".into());
                drop(guard);
                send_status(
                    status_str.into(),
                    TrayIconKind::Paused,
                    last_seen_device.is_some(),
                    d_name,
                    t_label,
                    p_label,
                    probe_mode,
                    fs_active,
                    fs_interval,
                );
                let guard = lock.lock().unwrap();
                let (guard, _) = cvar
                    .wait_timeout(guard, Duration::from_millis(120))
                    .unwrap();
                last_tick_at = Instant::now();
                let mon_d = guard.monitor_dirty;
                let bri_d = guard.brightness_dirty;
                (guard.config.clone(), guard.paused, guard.quit, mon_d, bri_d)
            } else {
                let mon_d = guard.monitor_dirty;
                let bri_d = guard.brightness_dirty;
                guard.monitor_dirty = false;
                guard.brightness_dirty = false;
                (guard.config.clone(), guard.paused, guard.quit, mon_d, bri_d)
            }
        };

        if quit {
            log_line("app", "worker exiting cleanly");
            return;
        }
        if paused || !cfg.ambience_enabled || verdict_hold {
            continue;
        }

        if monitor_dirty || active_backend != Some(cfg.capture_backend) {
            gdi_capturer = None;
            #[cfg(feature = "dxgi-capture")]
            {
                dxgi_capturer = None;
            }
            active_backend = Some(cfg.capture_backend);
            last_stats = None;
            pending_color = None;
        }

        // Instant rescan happens on WM_DEVICECHANGE; while connected with no hardware event,
        // only run a slow safety check every 15s instead of hammering SetupAPI every 2s.
        let scan_interval = if sink.is_some() {
            Duration::from_secs(15)
        } else {
            backoff
        };
        let should_scan_hid = last_retry_at
            .map(|t| t.elapsed() >= scan_interval)
            .unwrap_or(true);

        if should_scan_hid {
            last_retry_at = Some(Instant::now());
            let _ = api.refresh_devices();
            let avail = available_via_devices(&api);

            match select_preferred_device(&avail, &cfg) {
                None => {
                    // Fallback Tier 3: check ROYUAN (`0x3151`/`0x38A9`/`0x39AB`, `0xFFFF:0x0002`)
                    // keyboards such as YUNZII B75 PRO, Attack Shark K86, Akko, MonsGeek, Ajazz.
                    if let Some(roy) = available_royuan_devices(&api).into_iter().next() {
                        active_openrgb_name = None;
                        let rmode = cfg.probe_mode(roy.vid, roy.pid);
                        last_seen_royuan = Some(roy.clone());
                        if rmode == ProbeMode::RamOnly
                            || (rmode == ProbeMode::FlashWrite && cfg.allow_flash_safe_mode)
                        {
                            let is_flash_safe = rmode == ProbeMode::FlashWrite;
                            let same_roy = active_royuan
                                .as_ref()
                                .map(|d| d.vid == roy.vid && d.pid == roy.pid && d.path == roy.path)
                                .unwrap_or(false);
                            if !same_roy || sink.is_none() || active_flash_safe != is_flash_safe {
                                match RoyuanHidSink::open_candidate(&api, &roy) {
                                    Ok(mut new_sink) => match new_sink.read_device_state() {
                                        Ok(rb) => {
                                            smoother.clear_last_sent();
                                            let cur = smoother.current_hs();
                                            if new_sink
                                                .sync_on_connect(cfg.brightness, cur.hue, cur.sat)
                                                .is_ok()
                                            {
                                                log_line(
                                                    "royuan",
                                                    &format!(
                                                        "verified {} {:04x}:{:04x} ID={} mode={} bri={} flag={}",
                                                        roy.short_label(),
                                                        roy.vid,
                                                        roy.pid,
                                                        rb.device_id,
                                                        rb.mode,
                                                        rb.brightness,
                                                        rb.flags
                                                    ),
                                                );
                                                active_brightness = cfg.brightness;
                                                active_device = None;
                                                active_royuan = Some(roy.clone());
                                                active_flash_safe = is_flash_safe;
                                                sink = Some(Box::new(new_sink));
                                                backoff = Duration::from_secs(1);
                                                last_send_at = Some(Instant::now());
                                                send_status(
                                                    format!(
                                                        "Connected: {} (ROYUAN)",
                                                        roy.short_label()
                                                    ),
                                                    TrayIconKind::Connected,
                                                    true,
                                                    roy.display_name(),
                                                    roy.transport.label().into(),
                                                    "ROYUAN (0-4, FX 1)".into(),
                                                    rmode,
                                                    is_flash_safe,
                                                    cfg.flash_min_interval_s,
                                                );
                                            }
                                        }
                                        Err(e) => {
                                            log_line("royuan", &format!("readback failed: {e}"));
                                            if e.contains("os error 31") {
                                                send_status(
                                                    format!("Recovering {} (waiting 12s)", roy.display_name()),
                                                    TrayIconKind::Blocked,
                                                    false,
                                                    roy.display_name(),
                                                    roy.transport.label().into(),
                                                    "ROYUAN (0-4, FX 1)".into(),
                                                    rmode,
                                                    false,
                                                    cfg.flash_min_interval_s,
                                                );
                                                let _ = ui_tx.send(UiUpdate::TestResult {
                                                    message: "Endpoint busy (error 31). Auto-recovering in 12s (or replug USB).".into(),
                                                    ok: Some(false),
                                                    awaiting_verdict: false,
                                                });
                                                wake(hwnd_raw, WM_WORKER_EVENT);
                                                backoff = ROYUAN_STALL_RECOVERY;
                                            } else {
                                                backoff = next_backoff(backoff);
                                            }
                                        }
                                    },
                                    Err(e) => {
                                        log_line("royuan", &e);
                                        backoff = next_backoff(backoff);
                                    }
                                }
                            }
                        } else {
                            let key = (roy.vid, roy.pid, roy.transport);
                            sink = None;
                            active_device = None;
                            active_royuan = None;
                            active_flash_safe = false;
                            send_status(
                                format!("Setup needed: {} ({})", roy.short_label(), rmode.as_str()),
                                TrayIconKind::Blocked,
                                true,
                                roy.display_name(),
                                roy.transport.label().into(),
                                "ROYUAN (0-4, FX 1)".into(),
                                rmode,
                                false,
                                cfg.flash_min_interval_s,
                            );
                            if last_auto_tested_key != Some(key) {
                                last_auto_tested_key = Some(key);
                                match RoyuanHidSink::open_candidate(&api, &roy)
                                    .and_then(|mut s| s.read_device_state())
                                {
                                    Ok(rb) => {
                                        let (h, s) = rb.hs_255();
                                        let msg = format!(
                                            "Step 1 OK ({} ID {}) - Mode {} Bri {} Flag {}. Click Test Color (Teal).",
                                            roy.display_name(),
                                            rb.device_id,
                                            rb.mode,
                                            rb.brightness,
                                            rb.flags
                                        );
                                        log_line("setup", &msg);
                                        let _ = ui_tx.send(UiUpdate::PreviewHs {
                                            hue: h,
                                            sat: s,
                                            live_brightness: (rb.brightness * 2).min(9),
                                        });
                                        let _ = ui_tx.send(UiUpdate::TestResult {
                                            message: msg,
                                            ok: Some(true),
                                            awaiting_verdict: false,
                                        });
                                    }
                                    Err(e) => {
                                        log_line("setup", &format!("ROYUAN auto-test failed: {e}"));
                                        let _ = ui_tx.send(UiUpdate::TestResult {
                                            message: format!(
                                                "Detected {}, waiting for reply: {e}",
                                                roy.short_label()
                                            ),
                                            ok: Some(false),
                                            awaiting_verdict: false,
                                        });
                                    }
                                }
                                wake(hwnd_raw, WM_WORKER_EVENT);
                            }
                            backoff = next_backoff(backoff);
                        }
                    } else {
                        active_royuan = None;
                        // Fallback Tier 2: check if a local OpenRGB SDK server (`127.0.0.1:6742`)
                        // is running with a Direct-mode keyboard (RAM-only, zero flash writes).
                        let can_try_orgb = active_openrgb_name.is_some()
                            || last_openrgb_try
                                .map(|t| t.elapsed() >= Duration::from_secs(15))
                                .unwrap_or(true);
                        if sink.is_none() && can_try_orgb {
                            last_openrgb_try = Some(Instant::now());
                            if let Ok(Some(mut orgb)) = OpenRgbSink::try_connect_default() {
                                smoother.clear_last_sent();
                                let cur = smoother.current_hs();
                                if orgb.sync_on_connect(cfg.brightness, cur.hue, cur.sat).is_ok() {
                                    let name = orgb.device_name().to_string();
                                    log_line("openrgb", &format!("connected Direct mode: {name}"));
                                    active_brightness = cfg.brightness;
                                    active_device = None;
                                    active_flash_safe = false;
                                    active_openrgb_name = Some(name.clone());
                                    sink = Some(Box::new(orgb));
                                    backoff = Duration::from_secs(1);
                                    send_status(
                                        format!("Connected: {name} (OpenRGB)"),
                                        TrayIconKind::Connected,
                                        true,
                                        name,
                                        "OpenRGB".into(),
                                        "Direct (RAM)".into(),
                                        ProbeMode::RamOnly,
                                        false,
                                        cfg.flash_min_interval_s,
                                    );
                                }
                            }
                        }

                        if active_openrgb_name.is_none() {
                            sink = None;
                            active_device = None;
                            active_flash_safe = false;
                            last_seen_device = None;
                            last_seen_royuan = None;
                            last_auto_tested_key = None;
                            send_status(
                                "Disconnected".into(),
                                TrayIconKind::Disconnected,
                                false,
                                "VIA Keyboard".into(),
                                "None".into(),
                                "QMK (0-255, FX 1)".into(),
                                ProbeMode::Unverified,
                                false,
                                cfg.flash_min_interval_s,
                            );
                            let _ = ui_tx.send(UiUpdate::TestResult {
                                message: "Plug in USB, 2.4G dongle, pair BT, or enable OpenRGB Server (port 6742).".into(),
                                ok: None,
                                awaiting_verdict: false,
                            });
                            wake(hwnd_raw, WM_WORKER_EVENT);
                            backoff = next_backoff(backoff);
                        }
                    }
                }
                Some((chosen, mode))
                    if mode == ProbeMode::RamOnly
                        || (mode == ProbeMode::FlashWrite && cfg.allow_flash_safe_mode) =>
                {
                    active_openrgb_name = None;
                    let is_flash_safe = mode == ProbeMode::FlashWrite;
                    let initial_profile = cfg.via_profile_for(chosen.vid, chosen.pid);
                    last_seen_device = Some(chosen.clone());
                    let same_device = active_device
                        .as_ref()
                        .map(|d| d.vid == chosen.vid && d.pid == chosen.pid && d.path == chosen.path)
                        .unwrap_or(false);
                    if !same_device || sink.is_none() || active_flash_safe != is_flash_safe {
                        match ViaHidSink::open_with_profile(&api, &chosen, initial_profile) {
                            Ok(mut new_sink) => match new_sink.read_device_state_auto() {
                                Err(e) => {
                                    log_line(
                                        "hid",
                                        &format!(
                                            "{} open, keyboard did not reply to 0x08: {e}",
                                            chosen.short_label()
                                        ),
                                    );
                                    sink = None;
                                    active_device = None;
                                    active_flash_safe = false;
                                    send_status(
                                        format!("{} offline (no reply)", chosen.short_label()),
                                        TrayIconKind::Disconnected,
                                        false,
                                        chosen.display_name(),
                                        chosen.transport.label().into(),
                                        initial_profile.short_label(),
                                        mode,
                                        false,
                                        cfg.flash_min_interval_s,
                                    );
                                    backoff = next_backoff(backoff);
                                }
                                Ok((rb, detected)) => {
                                    if !cfg.has_explicit_profile(chosen.vid, chosen.pid)
                                        && detected != initial_profile
                                    {
                                        let mut guard = shared.0.lock().unwrap();
                                        guard.config.set_via_profile(chosen.vid, chosen.pid, detected);
                                        let _ = guard.config.save();
                                    }
                                    smoother.clear_last_sent();
                                    let cur = smoother.current_hs();
                                    if let Err(e) =
                                        new_sink.sync_on_connect(cfg.brightness, cur.hue, cur.sat)
                                    {
                                        log_line("hid", &format!("sync_on_connect failed: {e}"));
                                        sink = None;
                                        active_device = None;
                                        active_flash_safe = false;
                                        send_status(
                                            "Disconnected".into(),
                                            TrayIconKind::Disconnected,
                                            false,
                                            "VIA Keyboard".into(),
                                            "None".into(),
                                            "QMK (0-255, FX 1)".into(),
                                            ProbeMode::Unverified,
                                            false,
                                            cfg.flash_min_interval_s,
                                        );
                                        backoff = next_backoff(backoff);
                                    } else {
                                        log_line(
                                            "hid",
                                            &format!(
                                                "verified {} {:04x}:{:04x} Ch{} (prev bri={} fx={} H={} S={}), profile={}, mode={}",
                                                chosen.short_label(),
                                                chosen.vid,
                                                chosen.pid,
                                                rb.channel_id,
                                                rb.brightness,
                                                rb.effect,
                                                rb.hue,
                                                rb.sat,
                                                detected.short_label(),
                                                if is_flash_safe {
                                                    "flash_safe"
                                                } else {
                                                    "ram_only"
                                                }
                                            ),
                                        );
                                        active_brightness = cfg.brightness;
                                        active_device = Some(chosen.clone());
                                        active_flash_safe = is_flash_safe;
                                        sink = Some(Box::new(new_sink));
                                        backoff = Duration::from_secs(1);
                                        last_send_at = Some(Instant::now());
                                        let text = if is_flash_safe {
                                            format!(
                                                "{} (Flash-Safe {}s)",
                                                chosen.short_label(),
                                                cfg.flash_min_interval_s
                                            )
                                        } else {
                                            match chosen.transport {
                                                Transport::Usb => {
                                                    format!("Connected: {}", chosen.short_label())
                                                }
                                                Transport::Wireless24g => format!(
                                                    "Connected: {} (3 Hz)",
                                                    chosen.short_label()
                                                ),
                                                Transport::Bluetooth => format!(
                                                    "Connected: {} (2 Hz)",
                                                    chosen.short_label()
                                                ),
                                                Transport::OpenRgb => {
                                                    format!("Connected: {}", chosen.short_label())
                                                }
                                            }
                                        };
                                        send_status(
                                            text,
                                            TrayIconKind::Connected,
                                            true,
                                            chosen.display_name(),
                                            chosen.transport.label().into(),
                                            detected.short_label(),
                                            mode,
                                            is_flash_safe,
                                            cfg.flash_min_interval_s,
                                        );
                                    }
                                }
                            },
                            Err(e) => {
                                log_line("hid", &e);
                                sink = None;
                                active_device = None;
                                active_flash_safe = false;
                                send_status(
                                    "Disconnected".into(),
                                    TrayIconKind::Disconnected,
                                    false,
                                    "VIA Keyboard".into(),
                                    "None".into(),
                                    "QMK (0-255, FX 1)".into(),
                                    ProbeMode::Unverified,
                                    false,
                                    cfg.flash_min_interval_s,
                                );
                                backoff = next_backoff(backoff);
                            }
                        }
                    }
                }
                Some((chosen, mode)) => {
                    active_openrgb_name = None;
                    let key = (chosen.vid, chosen.pid, chosen.transport);
                    let initial_profile = cfg.via_profile_for(chosen.vid, chosen.pid);
                    last_seen_device = Some(chosen.clone());
                    sink = None;
                    active_device = None;
                    active_flash_safe = false;
                    send_status(
                        format!(
                            "Setup needed: {} ({})",
                            chosen.short_label(),
                            mode.as_str()
                        ),
                        TrayIconKind::Blocked,
                        true,
                        chosen.display_name(),
                        chosen.transport.label().into(),
                        initial_profile.short_label(),
                        mode,
                        false,
                        cfg.flash_min_interval_s,
                    );
                    if last_auto_tested_key != Some(key) {
                        last_auto_tested_key = Some(key);
                        match ViaHidSink::open_with_profile(&api, &chosen, initial_profile)
                            .and_then(|mut s| s.read_device_state_auto())
                        {
                            Ok((rb, detected)) => {
                                if !cfg.has_explicit_profile(chosen.vid, chosen.pid)
                                    && detected != initial_profile
                                {
                                    let mut guard = shared.0.lock().unwrap();
                                    guard.config.set_via_profile(chosen.vid, chosen.pid, detected);
                                    let _ = guard.config.save();
                                }
                                let msg = format!(
                                    "Step 1 OK ({} {} Ch{}) - Bright {} FX {} H {} S {}. Click Test Color (Teal).",
                                    rb.name,
                                    rb.transport.label(),
                                    rb.channel_id,
                                    rb.brightness,
                                    rb.effect,
                                    rb.hue,
                                    rb.sat
                                );
                                log_line("setup", &msg);
                                let _ = ui_tx.send(UiUpdate::PreviewHs {
                                    hue: rb.hue,
                                    sat: rb.sat,
                                    live_brightness: rb.brightness,
                                });
                                let _ = ui_tx.send(UiUpdate::TestResult {
                                    message: msg,
                                    ok: Some(true),
                                    awaiting_verdict: false,
                                });
                            }
                            Err(e) => {
                                log_line("setup", &format!("auto-test waiting on {}: {e}", chosen.short_label()));
                                let _ = ui_tx.send(UiUpdate::TestResult {
                                    message: format!(
                                        "Detected {}, waiting for reply. Wake keyboard or click Test Connection.",
                                        chosen.short_label()
                                    ),
                                    ok: Some(false),
                                    awaiting_verdict: false,
                                });
                            }
                        }
                        wake(hwnd_raw, WM_WORKER_EVENT);
                    }
                    backoff = next_backoff(backoff);
                }
            }
        }

        // Skip screen capture completely while no keyboard is actively unlocked for streaming.
        let is_streaming = sink.is_some()
            && (active_device.is_some() || active_royuan.is_some() || active_openrgb_name.is_some());
        if !is_streaming {
            gdi_capturer = None;
            #[cfg(feature = "dxgi-capture")]
            {
                dxgi_capturer = None;
            }
            thread::sleep(Duration::from_millis(250));
            continue;
        }

        let is_cinema = cfg.ambience_mode == AmbienceMode::Cinema;
        let is_royuan = active_royuan.is_some();
        let active_transport = sink
            .as_ref()
            .map(|s| s.transport())
            .unwrap_or(Transport::Usb);
        let eff_fps = if is_royuan {
            cfg.capture_fps
        } else {
            match active_transport {
                Transport::Usb | Transport::OpenRgb => cfg.capture_fps,
                Transport::Wireless24g => cfg.capture_fps.min(if is_cinema { 6 } else { 3 }),
                Transport::Bluetooth => cfg.capture_fps.min(if is_cinema { 3 } else { 2 }),
            }
        }
        .max(1);
        let frame_period = Duration::from_secs_f64(1.0 / eff_fps as f64);
        let tick_start = Instant::now();
        let dt_s = tick_start
            .duration_since(last_tick_at)
            .as_secs_f32()
            .clamp(0.001, 1.0);
        last_tick_at = tick_start;

        let fresh_stats = match cfg.capture_backend {
            CaptureBackend::Gdi => {
                if gdi_capturer.is_none() {
                    match GdiCapturer::open(&cfg.monitor_id) {
                        Ok(c) => gdi_capturer = Some(c),
                        Err(CaptureError::NoMonitor) => {
                            send_status(
                                "No monitor available".into(),
                                TrayIconKind::Disconnected,
                                last_seen_device.is_some() || active_openrgb_name.is_some(),
                                last_seen_device
                                    .as_ref()
                                    .map(|d| d.display_name())
                                    .unwrap_or_else(|| "VIA Keyboard".into()),
                                last_seen_device
                                    .as_ref()
                                    .map(|d| d.transport.label().into())
                                    .unwrap_or_else(|| "None".into()),
                                "QMK (0-255, FX 1)".into(),
                                last_seen_device
                                    .as_ref()
                                    .map(|d| cfg.probe_mode(d.vid, d.pid))
                                    .unwrap_or(ProbeMode::Unverified),
                                active_flash_safe,
                                cfg.flash_min_interval_s,
                            );
                        }
                        Err(e) => {
                            log_line("capture", &format!("GDI open failed: {e:?}"));
                        }
                    }
                }
                gdi_capturer
                    .as_mut()
                    .and_then(|c| c.sample_frame(cfg.ambience_mode, cfg.saturation_boost))
            }
            CaptureBackend::Dxgi => {
                #[cfg(feature = "dxgi-capture")]
                {
                    let timeout_ms = frame_period.as_millis().clamp(16, 120) as u32;
                    let can_retry_dxgi = last_dxgi_retry_at
                        .map(|t| t.elapsed() >= Duration::from_secs(3))
                        .unwrap_or(true);
                    if dxgi_capturer.is_none() && can_retry_dxgi {
                        last_dxgi_retry_at = Some(Instant::now());
                        match DxgiCapturer::open(&cfg.monitor_id) {
                            Ok(c) => dxgi_capturer = Some(c),
                            Err(e) => {
                                log_line(
                                    "capture",
                                    &format!("DXGI open failed (GDI fallback): {e:?}"),
                                );
                            }
                        }
                    }
                    if let Some(cap) = dxgi_capturer.as_mut() {
                        match cap.sample_frame(timeout_ms, cfg.ambience_mode, cfg.saturation_boost)
                        {
                            Ok(Some(s)) => Some(s),
                            Ok(None) => None,
                            Err(CaptureError::UnsupportedFormat(fmt)) => {
                                log_line("capture", &format!("unsupported DXGI format: {fmt}"));
                                None
                            }
                            Err(e) => {
                                log_line("capture", &format!("DXGI error, retrying: {e:?}"));
                                dxgi_capturer = None;
                                last_dxgi_retry_at = Some(Instant::now());
                                None
                            }
                        }
                    } else {
                        if gdi_capturer.is_none() {
                            gdi_capturer = GdiCapturer::open(&cfg.monitor_id).ok();
                        }
                        gdi_capturer
                            .as_mut()
                            .and_then(|c| c.sample_frame(cfg.ambience_mode, cfg.saturation_boost))
                    }
                }
                #[cfg(not(feature = "dxgi-capture"))]
                {
                    if gdi_capturer.is_none() {
                        gdi_capturer = GdiCapturer::open(&cfg.monitor_id).ok();
                    }
                    gdi_capturer
                        .as_mut()
                        .and_then(|c| c.sample_frame(cfg.ambience_mode, cfg.saturation_boost))
                }
            }
        };

        if let Some(s) = fresh_stats {
            last_stats = Some(s);
        }

        if let Some(stats) = last_stats {
            let is_cinema = cfg.ambience_mode == AmbienceMode::Cinema;
            let (db_h, db_s) = if active_flash_safe {
                (FLASH_SAFE_DEADBAND_HUE, FLASH_SAFE_DEADBAND_SAT)
            } else if is_royuan {
                (ROYUAN_DEADBAND_HUE, ROYUAN_DEADBAND_SAT)
            } else if is_cinema {
                (CINEMA_DEADBAND_HUE, CINEMA_DEADBAND_SAT)
            } else {
                (DEADBAND_HUE, DEADBAND_SAT)
            };
            let eff_tau_s = if is_cinema {
                cfg.smoothing_tau_s.max(2.0)
            } else {
                cfg.smoothing_tau_s
            };
            let use_rgb_tween =
                is_cinema || is_royuan || cfg.ambience_mode == AmbienceMode::Average;
            if let Some(hs) =
                smoother.update_with_options(stats, dt_s, eff_tau_s, db_h, db_s, use_rgb_tween)
            {
                pending_color = Some(hs);
            }
            let cur = smoother.current_hs();
            let raw_target_brightness = if cfg.auto_brightness {
                compute_auto_brightness(
                    stats.mean_luma,
                    smoother.is_dark_hold(),
                    stats.target_hs.is_some(),
                    cfg.brightness,
                )
            } else {
                cfg.brightness
            };
            let target_brightness = if is_cinema && cfg.auto_brightness {
                smoother.smooth_brightness(raw_target_brightness, dt_s, 1.50)
            } else {
                raw_target_brightness
            };

            let preview_val = (cur.hue, cur.sat, target_brightness);
            if last_preview_val != Some(preview_val)
                && last_preview_at.elapsed() >= Duration::from_millis(120)
            {
                last_preview_at = Instant::now();
                last_preview_val = Some(preview_val);
                let _ = ui_tx.send(UiUpdate::PreviewHs {
                    hue: cur.hue,
                    sat: cur.sat,
                    live_brightness: target_brightness,
                });
                wake(hwnd_raw, WM_WORKER_EVENT);
            }

            if let Some(transport) = sink.as_ref().map(|s| s.transport()) {
                let bri_interval = if active_flash_safe {
                    Duration::from_secs(cfg.flash_min_interval_s)
                } else {
                    Duration::from_millis(400)
                };
                let can_send_bri = brightness_dirty
                    || last_brightness_send_at
                        .map(|t| t.elapsed() >= bri_interval)
                        .unwrap_or(true);

                if target_brightness != active_brightness && can_send_bri {
                    if let Some(active_sink) = sink.as_mut() {
                        match active_sink.set_brightness(target_brightness) {
                            Ok(()) => {
                                active_brightness = target_brightness;
                                last_brightness_send_at = Some(Instant::now());
                                if is_royuan {
                                    // ROYUAN applies brightness in RGB inside `0x0E`, so push current color (including 0,0,0 dim-off).
                                    if target_brightness == 0 {
                                        let led_hue = if is_royuan {
                                            cur.hue
                                        } else {
                                            calibrate_led_hue(cur.hue)
                                        };
                                        if let Err(e) = active_sink.set_color(led_hue, cur.sat) {
                                            log_line("hid", &format!("royuan dim-off failed: {e}"));
                                            sink = None;
                                            active_device = None;
                                            active_royuan = None;
                                            active_openrgb_name = None;
                                        }
                                    } else {
                                        pending_color = Some(cur);
                                    }
                                }
                            }
                            Err(e) => {
                                log_line("hid", &format!("set_brightness failed: {e}"));
                                sink = None;
                                active_device = None;
                                active_openrgb_name = None;
                            }
                        }
                    }
                }

                if target_brightness > 0 {
                    if let Some(hs) = pending_color {
                        let min_interval = if active_flash_safe {
                            Duration::from_secs(cfg.flash_min_interval_s)
                        } else if is_royuan {
                            ROYUAN_MIN_STREAM_INTERVAL
                        } else if is_cinema {
                            transport.cinema_min_interval()
                        } else {
                            transport.min_send_interval()
                        };
                        let can_send = last_send_at
                            .map(|t| t.elapsed() >= min_interval)
                            .unwrap_or(true);
                        if can_send {
                            if let Some(active_sink) = sink.as_mut() {
                                // ROYUAN `0x0E` already linearizes sRGB -> PWM LEDs, so skip the
                                // HSV orange hue shift to keep exact hue and saturation match.
                                let led_hue = if is_royuan {
                                    hs.hue
                                } else {
                                    calibrate_led_hue(hs.hue)
                                };
                                if let Err(e) = active_sink.set_color(led_hue, hs.sat) {
                                    log_line("hid", &format!("set_color failed: {e}"));
                                    if e.contains("os error 31") {
                                        let _ = ui_tx.send(UiUpdate::TestResult {
                                            message: "Endpoint busy (error 31). Auto-recovering in 12s (or replug USB).".into(),
                                            ok: Some(false),
                                            awaiting_verdict: false,
                                        });
                                        wake(hwnd_raw, WM_WORKER_EVENT);
                                        backoff = ROYUAN_STALL_RECOVERY;
                                    }
                                    sink = None;
                                    active_device = None;
                                    active_royuan = None;
                                    active_openrgb_name = None;
                                } else {
                                    pending_color = None;
                                    last_send_at = Some(Instant::now());
                                    let _ = ui_tx.send(UiUpdate::LastSent {
                                        text: format!(
                                            "Last sent: H {led_hue}  S {}  Bri {active_brightness}",
                                            hs.sat
                                        ),
                                    });
                                    wake(hwnd_raw, WM_WORKER_EVENT);
                                }
                            }
                        }
                    }
                }
            }
        }

        thread::sleep(frame_period.saturating_sub(Duration::from_millis(1)));
    }
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        log_line("panic", &format!("{info}"));
    }));
    let after_update = std::env::args().any(|a| a == "--after-update");
    let _instance_guard = if after_update {
        // Wait briefly for the previous process to finish exiting and release the mutex.
        let mut acquired = None;
        for _ in 0..30 {
            if let Some(g) = SingleInstanceGuard::try_acquire() {
                acquired = Some(g);
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        match acquired {
            Some(g) => g,
            None => return,
        }
    } else {
        match SingleInstanceGuard::try_acquire() {
            Some(g) => g,
            None => return,
        }
    };
    cleanup_old_binary();

    let hwnd = match create_hidden_popup_window() {
        Ok(h) => h,
        Err(e) => {
            log_line("app", &e);
            return;
        }
    };
    let hwnd_raw = hwnd.0 as usize;
    let taskbar_created_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };

    let config = Config::load();
    let run_on_startup = is_run_on_startup_enabled();
    let mut monitors = enumerate_monitors();
    let mut tray = match TrayState::new(
        &monitors,
        &config.monitor_id,
        config.brightness,
        false,
        run_on_startup,
    ) {
        Ok(t) => t,
        Err(e) => {
            log_line("tray", &e);
            return;
        }
    };

    let initial_snap = PanelSnapshot {
        ambience_enabled: config.ambience_enabled,
        ambience_mode: config.ambience_mode,
        auto_brightness: config.auto_brightness,
        run_on_startup,
        live_brightness: config.brightness,
        monitor_label: active_monitor_label(&monitors, &config.monitor_id),
        brightness: config.brightness,
        tau_s: config.smoothing_tau_s,
        flash_min_interval_s: config.flash_min_interval_s,
        ..PanelSnapshot::default()
    };
    let snap = Rc::new(RefCell::new(initial_snap.clone()));

    let (action_tx, action_rx) = mpsc::channel::<PanelAction>();
    let action_tx_cb = action_tx.clone();
    let mut panel = match CompactPanel::create(initial_snap, move |action| {
        let _ = action_tx_cb.send(action);
        wake(hwnd_raw, WM_PANEL_ACTION);
    }) {
        Ok(p) => p,
        Err(e) => {
            log_line("panel", &e);
            return;
        }
    };

    let shared = Arc::new((
        Mutex::new(SharedState {
            config: config.clone(),
            paused: false,
            quit: false,
            monitor_dirty: false,
            brightness_dirty: false,
        }),
        Condvar::new(),
    ));

    let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCommand>();
    let (ui_tx, ui_rx) = mpsc::channel::<UiUpdate>();
    let (upd_tx, upd_rx) = mpsc::channel::<UpdateEvent>();
    let mut pending_update: Option<UpdateInfo> = None;
    let mut update_in_flight = false;
    let (menu_tx, menu_rx) = mpsc::channel::<MenuEvent>();
    let (tray_tx, tray_rx) = mpsc::channel::<TrayIconEvent>();
    let menu_tx = Mutex::new(menu_tx);
    let tray_tx = Mutex::new(tray_tx);

    // Forward events through our own channels because `set_event_handler(Some(...))`
    // bypasses `MenuEvent::receiver()` and `TrayIconEvent::receiver()` in muda/tray-icon.
    MenuEvent::set_event_handler(Some(move |evt| {
        if let Ok(tx) = menu_tx.lock() {
            let _ = tx.send(evt);
        }
        wake(hwnd_raw, WM_TRAY_MENU_EVENT);
    }));
    TrayIconEvent::set_event_handler(Some(move |evt| {
        if let Ok(tx) = tray_tx.lock() {
            let _ = tx.send(evt);
        }
        wake(hwnd_raw, WM_TRAY_ICON_EVENT);
    }));

    // Tray-only by default: opens silently into the system tray. Pass `--show` to open controls on launch.
    let show_on_launch = std::env::args().any(|a| a == "--show");
    log_line("app", "VIAmbience started");
    if show_on_launch {
        panel.show_near_tray();
    }

    let worker_shared = Arc::clone(&shared);
    let worker = thread::spawn(move || worker_loop(worker_shared, cmd_rx, ui_tx, hwnd_raw));

    // One-shot silent update check shortly after launch (exits immediately, zero idle RAM).
    let startup_upd_tx = upd_tx.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(3));
        let result = check_for_update();
        let _ = startup_upd_tx.send(UpdateEvent::CheckDone {
            result,
            manual: false,
        });
        wake(hwnd_raw, WM_UPDATE_EVENT);
    });

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_QUIT {
                break;
            }
            if msg.message == WM_DISPLAYCHANGE {
                monitors = enumerate_monitors();
                let active_id = shared.0.lock().unwrap().config.monitor_id.clone();
                tray.rebuild_monitors(&monitors, &active_id);
                shared.0.lock().unwrap().monitor_dirty = true;
                snap.borrow_mut().monitor_label = active_monitor_label(&monitors, &active_id);
                panel.update(snap.borrow().clone());
            } else if msg.message == WM_DEVICE_CHANGED {
                let _ = cmd_tx.send(WorkerCommand::RescanDevices);
                shared.1.notify_all();
            } else if msg.message == WM_UPDATE_EVENT {
                while let Ok(evt) = upd_rx.try_recv() {
                    match evt {
                        UpdateEvent::CheckDone { result, manual } => match result {
                            Ok(Some(info)) => {
                                log_line("update", &format!("update available: {}", info.tag));
                                tray.set_update_label(
                                    &format!("Update to {}", info.tag),
                                    true,
                                );
                                {
                                    let mut s = snap.borrow_mut();
                                    s.update_version = Some(info.version.clone());
                                    s.updating = false;
                                    if manual {
                                        s.test_message = format!(
                                            "Update {} available. Click Update in the header.",
                                            info.tag
                                        );
                                        s.test_ok = Some(true);
                                    }
                                }
                                pending_update = Some(info);
                                panel.update(snap.borrow().clone());
                            }
                            Ok(None) => {
                                pending_update = None;
                                tray.set_update_label("Check for Updates", true);
                                {
                                    let mut s = snap.borrow_mut();
                                    s.update_version = None;
                                    s.updating = false;
                                    if manual {
                                        s.test_message =
                                            format!("You're up to date (v{CURRENT_VERSION}).");
                                        s.test_ok = Some(true);
                                    }
                                }
                                panel.update(snap.borrow().clone());
                            }
                            Err(e) => {
                                log_line("update", &e);
                                if manual {
                                    {
                                        let mut s = snap.borrow_mut();
                                        s.test_message = e;
                                        s.test_ok = Some(false);
                                    }
                                    panel.update(snap.borrow().clone());
                                }
                            }
                        },
                        UpdateEvent::InstallFailed(e) => {
                            update_in_flight = false;
                            log_line("update", &e);
                            tray.set_update_label(
                                pending_update
                                    .as_ref()
                                    .map(|u| format!("Update to {}", u.tag))
                                    .as_deref()
                                    .unwrap_or("Check for Updates"),
                                true,
                            );
                            {
                                let mut s = snap.borrow_mut();
                                s.updating = false;
                                s.test_message = e;
                                s.test_ok = Some(false);
                            }
                            panel.update(snap.borrow().clone());
                        }
                        UpdateEvent::InstallSucceeded => {
                            let (lock, cvar) = &*shared;
                            let mut guard = lock.lock().unwrap();
                            guard.quit = true;
                            guard.paused = false;
                            cvar.notify_all();
                            PostQuitMessage(0);
                        }
                    }
                }
            } else if taskbar_created_msg != 0 && msg.message == taskbar_created_msg {
                tray.recreate_icon();
            } else if msg.message == WM_TRAY_ICON_EVENT {
                while let Ok(evt) = tray_rx.try_recv() {
                    match evt {
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        }
                        | TrayIconEvent::DoubleClick {
                            button: MouseButton::Left,
                            ..
                        } => {
                            panel.toggle_near_tray();
                        }
                        _ => {}
                    }
                }
            } else if msg.message == WM_PANEL_ACTION {
                while let Ok(action) = action_rx.try_recv() {
                    match action {
                        PanelAction::Close => panel.hide(),
                        PanelAction::Quit => {
                            let (lock, cvar) = &*shared;
                            let mut guard = lock.lock().unwrap();
                            guard.quit = true;
                            guard.paused = false;
                            cvar.notify_all();
                            PostQuitMessage(0);
                        }
                        PanelAction::TestConnection => {
                            snap.borrow_mut().test_message = "Testing VIA readback...".into();
                            snap.borrow_mut().test_ok = None;
                            snap.borrow_mut().awaiting_verdict = false;
                            panel.update(snap.borrow().clone());
                            let _ = cmd_tx.send(WorkerCommand::TestConnection);
                            shared.1.notify_all();
                        }
                        PanelAction::TestColorTeal => {
                            snap.borrow_mut().test_message = "Sending teal test packet...".into();
                            snap.borrow_mut().test_ok = None;
                            panel.update(snap.borrow().clone());
                            let _ = cmd_tx.send(WorkerCommand::TestColorTeal);
                            shared.1.notify_all();
                        }
                        PanelAction::VerdictRamOnly => {
                            let _ = cmd_tx.send(WorkerCommand::SaveVerdict(ProbeMode::RamOnly));
                            shared.1.notify_all();
                        }
                        PanelAction::VerdictFlashWrite => {
                            let _ = cmd_tx.send(WorkerCommand::SaveVerdict(ProbeMode::FlashWrite));
                            shared.1.notify_all();
                        }
                        PanelAction::ToggleAmbience => {
                            let enabled = {
                                let (lock, cvar) = &*shared;
                                let mut guard = lock.lock().unwrap();
                                guard.config.ambience_enabled = !guard.config.ambience_enabled;
                                if guard.config.ambience_enabled {
                                    guard.paused = false;
                                }
                                let _ = guard.config.save();
                                let e = guard.config.ambience_enabled;
                                cvar.notify_all();
                                e
                            };
                            if enabled {
                                let _ = cmd_tx.send(WorkerCommand::ClearVerdictHold);
                            }
                            tray.set_paused(!enabled);
                            snap.borrow_mut().ambience_enabled = enabled;
                            panel.update(snap.borrow().clone());
                        }
                        PanelAction::SetAmbienceMode(idx) => {
                            let mode = AmbienceMode::from_index(idx);
                            {
                                let (lock, cvar) = &*shared;
                                let mut guard = lock.lock().unwrap();
                                guard.config.ambience_mode = mode;
                                let _ = guard.config.save();
                                cvar.notify_all();
                            }
                            snap.borrow_mut().ambience_mode = mode;
                            panel.update(snap.borrow().clone());
                        }
                        PanelAction::ToggleAutoBrightness => {
                            let enabled = {
                                let (lock, cvar) = &*shared;
                                let mut guard = lock.lock().unwrap();
                                guard.config.auto_brightness = !guard.config.auto_brightness;
                                guard.brightness_dirty = true;
                                let _ = guard.config.save();
                                let e = guard.config.auto_brightness;
                                cvar.notify_all();
                                e
                            };
                            snap.borrow_mut().auto_brightness = enabled;
                            panel.update(snap.borrow().clone());
                        }
                        PanelAction::ToggleRunOnStartup => {
                            let target = !is_run_on_startup_enabled();
                            match set_run_on_startup(target) {
                                Ok(()) => {
                                    tray.set_startup_checked(target);
                                    snap.borrow_mut().run_on_startup = target;
                                }
                                Err(e) => {
                                    log_line("startup", &e);
                                    snap.borrow_mut().test_message = e;
                                    snap.borrow_mut().test_ok = Some(false);
                                }
                            }
                            panel.update(snap.borrow().clone());
                        }
                        PanelAction::InstallUpdate => {
                            if !update_in_flight {
                                if let Some(info) = pending_update.clone() {
                                    update_in_flight = true;
                                    tray.set_update_label("Downloading update...", false);
                                    {
                                        let mut s = snap.borrow_mut();
                                        s.updating = true;
                                        s.test_message =
                                            format!("Downloading {} from GitHub...", info.tag);
                                        s.test_ok = None;
                                    }
                                    panel.update(snap.borrow().clone());
                                    let tx = upd_tx.clone();
                                    thread::spawn(move || {
                                        let res = download_and_replace(&info)
                                            .and_then(|path| spawn_relaunched(&path));
                                        match res {
                                            Ok(()) => {
                                                let _ = tx.send(UpdateEvent::InstallSucceeded);
                                            }
                                            Err(e) => {
                                                let _ = tx.send(UpdateEvent::InstallFailed(e));
                                            }
                                        }
                                        wake(hwnd_raw, WM_UPDATE_EVENT);
                                    });
                                }
                            }
                        }
                        PanelAction::CycleMonitor => {
                            monitors = enumerate_monitors();
                            if !monitors.is_empty() {
                                let next_id = {
                                    let (lock, cvar) = &*shared;
                                    let mut guard = lock.lock().unwrap();
                                    let cur_idx = monitors
                                        .iter()
                                        .position(|m| m.id == guard.config.monitor_id)
                                        .unwrap_or(0);
                                    let next = &monitors[(cur_idx + 1) % monitors.len()];
                                    guard.config.monitor_id = next.id.clone();
                                    guard.monitor_dirty = true;
                                    let _ = guard.config.save();
                                    cvar.notify_all();
                                    next.id.clone()
                                };
                                tray.rebuild_monitors(&monitors, &next_id);
                                snap.borrow_mut().monitor_label =
                                    active_monitor_label(&monitors, &next_id);
                                panel.update(snap.borrow().clone());
                            }
                        }
                        PanelAction::CycleProfile => {
                            let _ = cmd_tx.send(WorkerCommand::CycleProfile);
                            shared.1.notify_all();
                        }
                        PanelAction::LoadViaJson => {
                            if let Some(path) = pick_via_json_file() {
                                let _ = cmd_tx.send(WorkerCommand::LoadViaJson(path));
                                shared.1.notify_all();
                            }
                        }
                        PanelAction::SetBrightness(level) => {
                            let clamped = level.min(9);
                            {
                                let (lock, cvar) = &*shared;
                                let mut guard = lock.lock().unwrap();
                                guard.config.brightness = clamped;
                                guard.brightness_dirty = true;
                                let _ = guard.config.save();
                                cvar.notify_all();
                            }
                            tray.set_brightness_checked(clamped);
                            snap.borrow_mut().brightness = clamped;
                            panel.update(snap.borrow().clone());
                        }
                        PanelAction::SetFadePreset(preset) => {
                            let tau = match preset {
                                0 => 0.55,
                                2 => 2.20,
                                _ => 1.20,
                            };
                            {
                                let mut guard = shared.0.lock().unwrap();
                                guard.config.smoothing_tau_s = tau;
                                let _ = guard.config.save();
                            }
                            snap.borrow_mut().tau_s = tau;
                            panel.update(snap.borrow().clone());
                        }
                    }
                }
            } else if msg.message == WM_WORKER_EVENT {
                while let Ok(update) = ui_rx.try_recv() {
                    match update {
                        UiUpdate::Status {
                            text,
                            kind,
                            connected,
                            device_name,
                            transport_label,
                            profile_label,
                            probe_mode,
                            flash_safe_active,
                            flash_min_interval_s,
                        } => {
                            tray.set_status(&text, kind);
                            let mut s = snap.borrow_mut();
                            s.status_text = text;
                            s.connected = connected;
                            s.device_name = device_name;
                            s.transport_label = transport_label;
                            s.profile_label = profile_label;
                            s.probe_mode = probe_mode;
                            s.flash_safe_active = flash_safe_active;
                            s.flash_min_interval_s = flash_min_interval_s;
                        }
                        UiUpdate::PreviewHs {
                            hue,
                            sat,
                            live_brightness,
                        } => {
                            let mut s = snap.borrow_mut();
                            s.preview_hue = hue;
                            s.preview_sat = sat;
                            s.live_brightness = live_brightness;
                        }
                        UiUpdate::LastSent { text } => {
                            snap.borrow_mut().last_sent_text = text;
                        }
                        UiUpdate::TestResult {
                            message,
                            ok,
                            awaiting_verdict,
                        } => {
                            let mut s = snap.borrow_mut();
                            s.test_message = message;
                            s.test_ok = ok;
                            s.awaiting_verdict = awaiting_verdict;
                        }
                    }
                }
                panel.update(snap.borrow().clone());
            } else if msg.message == WM_TRAY_MENU_EVENT {
                while let Ok(event) = menu_rx.try_recv() {
                    let id = event.id.0.as_str();
                    if id == MENU_ID_OPEN_PANEL {
                        panel.show_near_tray();
                    } else if id == MENU_ID_QUIT {
                        let (lock, cvar) = &*shared;
                        let mut guard = lock.lock().unwrap();
                        guard.quit = true;
                        guard.paused = false;
                        cvar.notify_all();
                        PostQuitMessage(0);
                    } else if id == MENU_ID_STARTUP {
                        let target = !is_run_on_startup_enabled();
                        if set_run_on_startup(target).is_ok() {
                            tray.set_startup_checked(target);
                            snap.borrow_mut().run_on_startup = target;
                            panel.update(snap.borrow().clone());
                        }
                    } else if id == MENU_ID_UPDATE {
                        if let Some(info) = pending_update.clone() {
                            if !update_in_flight {
                                update_in_flight = true;
                                tray.set_update_label("Downloading update...", false);
                                {
                                    let mut s = snap.borrow_mut();
                                    s.updating = true;
                                    s.test_message =
                                        format!("Downloading {} from GitHub...", info.tag);
                                    s.test_ok = None;
                                }
                                panel.show_near_tray();
                                panel.update(snap.borrow().clone());
                                let tx = upd_tx.clone();
                                thread::spawn(move || {
                                    let res = download_and_replace(&info)
                                        .and_then(|path| spawn_relaunched(&path));
                                    match res {
                                        Ok(()) => {
                                            let _ = tx.send(UpdateEvent::InstallSucceeded);
                                        }
                                        Err(e) => {
                                            let _ = tx.send(UpdateEvent::InstallFailed(e));
                                        }
                                    }
                                    wake(hwnd_raw, WM_UPDATE_EVENT);
                                });
                            }
                        } else {
                            let tx = upd_tx.clone();
                            thread::spawn(move || {
                                let result = check_for_update();
                                let _ = tx.send(UpdateEvent::CheckDone {
                                    result,
                                    manual: true,
                                });
                                wake(hwnd_raw, WM_UPDATE_EVENT);
                            });
                        }
                    } else if id == MENU_ID_PAUSE {
                        let (lock, cvar) = &*shared;
                        let mut guard = lock.lock().unwrap();
                        guard.paused = !guard.paused;
                        let paused = guard.paused;
                        cvar.notify_all();
                        drop(guard);
                        tray.set_paused(paused);
                    } else if id == MENU_ID_REFRESH_MONITORS {
                        monitors = enumerate_monitors();
                        let active_id = shared.0.lock().unwrap().config.monitor_id.clone();
                        tray.rebuild_monitors(&monitors, &active_id);
                        snap.borrow_mut().monitor_label =
                            active_monitor_label(&monitors, &active_id);
                        panel.update(snap.borrow().clone());
                    } else if let Some(mon_id) = id.strip_prefix(MENU_PREFIX_MONITOR) {
                        let mut guard = shared.0.lock().unwrap();
                        guard.config.monitor_id = mon_id.to_string();
                        guard.monitor_dirty = true;
                        let _ = guard.config.save();
                        drop(guard);
                        tray.set_monitor_checked(mon_id);
                        snap.borrow_mut().monitor_label = active_monitor_label(&monitors, mon_id);
                        panel.update(snap.borrow().clone());
                    } else if let Some(level_str) = id.strip_prefix(MENU_PREFIX_BRIGHTNESS) {
                        if let Ok(level) = level_str.parse::<u8>() {
                            let clamped = level.min(9);
                            let mut guard = shared.0.lock().unwrap();
                            guard.config.brightness = clamped;
                            guard.brightness_dirty = true;
                            let _ = guard.config.save();
                            drop(guard);
                            tray.set_brightness_checked(clamped);
                            snap.borrow_mut().brightness = clamped;
                            panel.update(snap.borrow().clone());
                        }
                    }
                }
            } else {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    {
        let (lock, cvar) = &*shared;
        let mut guard = lock.lock().unwrap();
        guard.quit = true;
        guard.paused = false;
        cvar.notify_all();
    }
    let _ = worker.join();
}
