use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, FrameRect, GetDC,
    InvalidateRect, ReleaseDC, SelectObject, SetBkMode, SetTextColor, DT_CENTER, DT_END_ELLIPSIS,
    DT_LEFT, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, HBITMAP, HDC, HFONT, HGDIOBJ,
    PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetCursorPos, GetWindowLongPtrW, IsWindowVisible,
    LoadCursorW, RegisterClassW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    SystemParametersInfoW, HTCAPTION, HTCLIENT, HWND_TOPMOST, IDC_ARROW, IDC_HAND,
    SPI_GETWORKAREA, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

use crate::color::hs_to_rgb_u8;
use crate::config::{AmbienceMode, ProbeMode};

pub const PANEL_W: i32 = 340;
pub const PANEL_H: i32 = 592;

#[derive(Debug, Clone, PartialEq)]
pub struct PanelSnapshot {
    pub status_text: String,
    pub connected: bool,
    pub probe_mode: ProbeMode,
    pub device_name: String,
    pub transport_label: String,
    pub preview_hue: u8,
    pub preview_sat: u8,
    pub ambience_enabled: bool,
    pub ambience_mode: AmbienceMode,
    pub auto_brightness: bool,
    pub run_on_startup: bool,
    pub live_brightness: u8,
    pub monitor_label: String,
    pub profile_label: String,
    pub brightness: u8,
    pub tau_s: f32,
    pub test_message: String,
    pub last_sent_text: String,
    pub awaiting_verdict: bool,
    pub test_ok: Option<bool>,
    pub flash_safe_active: bool,
    pub flash_min_interval_s: u64,
    pub update_version: Option<String>,
    pub updating: bool,
}

impl Default for PanelSnapshot {
    fn default() -> Self {
        Self {
            status_text: "Scanning for VIA keyboard...".into(),
            connected: false,
            probe_mode: ProbeMode::Unverified,
            device_name: "VIA Keyboard".into(),
            transport_label: "None".into(),
            preview_hue: 28,
            preview_sat: 160,
            ambience_enabled: true,
            ambience_mode: AmbienceMode::Vivid,
            auto_brightness: true,
            run_on_startup: false,
            live_brightness: 5,
            monitor_label: "Primary monitor".into(),
            profile_label: "QMK (0-255, FX 1)".into(),
            brightness: 5,
            tau_s: 1.20,
            test_message: "Auto-detecting VIA keyboard (USB, 2.4G, or Bluetooth)...".into(),
            last_sent_text: String::new(),
            awaiting_verdict: false,
            test_ok: None,
            flash_safe_active: false,
            flash_min_interval_s: 10,
            update_version: None,
            updating: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelAction {
    Close,
    Quit,
    TestConnection,
    TestColorTeal,
    VerdictRamOnly,
    VerdictFlashWrite,
    ToggleAmbience,
    SetAmbienceMode(u8), // 0=Vivid, 1=Average, 2=Bottom, 3=Cinema
    ToggleAutoBrightness,
    ToggleRunOnStartup,
    InstallUpdate,
    CycleMonitor,
    CycleProfile,
    LoadViaJson,
    SetBrightness(u8),
    SetFadePreset(u8), // 0 = Snappy (0.55s), 1 = Balanced (1.20s), 2 = Cinema (2.20s)
}

const RGB_BG: COLORREF = colorref(0x17, 0x16, 0x14);
const RGB_SURFACE: COLORREF = colorref(0x21, 0x1F, 0x1C);
const RGB_SURFACE_HOVER: COLORREF = colorref(0x2A, 0x27, 0x23);
const RGB_BORDER: COLORREF = colorref(0x36, 0x32, 0x2C);
const RGB_TEXT: COLORREF = colorref(0xF2, 0xED, 0xE4);
const RGB_MUTED: COLORREF = colorref(0x9C, 0x96, 0x8B);
const RGB_AMBER: COLORREF = colorref(0xD6, 0x9E, 0x4C);
const RGB_GREEN: COLORREF = colorref(0x6B, 0xA3, 0x68);
const RGB_RUST: COLORREF = colorref(0xCC, 0x58, 0x42);

const fn colorref(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitId {
    Close,
    TestConn,
    TestTeal,
    VerdictSafe,
    VerdictFlash,
    ToggleAmbience,
    AmbienceMode(u8),
    ToggleAutoBrightness,
    CycleMonitor,
    CycleProfile,
    LoadViaJson,
    Brightness(u8),
    FadePreset(u8),
    ToggleStartup,
    UpdateBtn,
    HideBtn,
    QuitBtn,
}

pub fn hover_description(hit: Option<HitId>) -> &'static str {
    match hit {
        Some(HitId::AmbienceMode(idx)) => AmbienceMode::from_index(idx).description(),
        Some(HitId::ToggleAmbience) => {
            "Syncs keyboard color to your selected monitor in real time. Turn off to freeze updates."
        }
        Some(HitId::ToggleAutoBrightness) => {
            "Scales brightness with screen luminance. Pitch black turns LEDs off; dark scenes dim to 1."
        }
        Some(HitId::FadePreset(0)) => {
            "Snappy (0.55s): Responsive yet smooth color shifts for gaming and fast scenes."
        }
        Some(HitId::FadePreset(1)) => {
            "Balanced (1.20s): Calm, gradual everyday pace for browsing, music, and mixed content."
        }
        Some(HitId::FadePreset(2)) => {
            "Cinema (2.20s): Slow two-stage glide so busy cuts never snap to sudden colors."
        }
        Some(HitId::FadePreset(_)) => "Sets how quickly colors transition between frames.",
        Some(HitId::TestConn) => {
            "Read-only VIA GET check (brightness, effect, color). Sends zero lighting writes."
        }
        Some(HitId::TestTeal) => {
            "Sends one static teal packet without saving. Power-cycle to test RAM vs flash safety."
        }
        Some(HitId::VerdictSafe) => {
            "Marks this VID:PID as RAM-only so continuous ambient streaming is unlocked."
        }
        Some(HitId::VerdictFlash) => {
            "Marks this VID:PID as flash-writing so streaming stays blocked to protect EEPROM."
        }
        Some(HitId::CycleMonitor) => {
            "Click to cycle which attached monitor is sampled for ambient color."
        }
        Some(HitId::CycleProfile) => {
            "Cycles lighting protocol: QMK (0-255, FX 1), Discrete (0-9, FX 6), or RGBLight (Ch2)."
        }
        Some(HitId::LoadViaJson) => {
            "Loads a brand VIA .json file to auto-set channel, brightness range, and static effect."
        }
        Some(HitId::Brightness(_)) => {
            "Sets max hardware brightness (0-9). Auto-Dim scales between 0 and this cap."
        }
        Some(HitId::ToggleStartup) => {
            "Adds or removes VIAmbience in Windows startup (HKCU Run) so it opens in the tray."
        }
        Some(HitId::UpdateBtn) => {
            "Downloads the new release from GitHub, replaces this exe, and restarts VIAmbience."
        }
        Some(HitId::Close) | Some(HitId::HideBtn) => {
            "Hides this panel back to the system tray. Ambience keeps running silently."
        }
        Some(HitId::QuitBtn) => {
            "Exits VIAmbience cleanly and leaves your keyboard lighting unchanged."
        }
        None => "Hover any control to see what it does.",
    }
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

fn pt_in_rect(x: i32, y: i32, r: RECT) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn r_close() -> RECT {
    rect(PANEL_W - 36, 10, 26, 26)
}
fn r_update_btn() -> RECT {
    rect(PANEL_W - 160, 11, 118, 22)
}
fn r_test_conn() -> RECT {
    rect(16, 136, 148, 30)
}
fn r_test_teal() -> RECT {
    rect(176, 136, 148, 30)
}
fn r_verdict_safe() -> RECT {
    rect(16, 202, 148, 28)
}
fn r_verdict_flash() -> RECT {
    rect(176, 202, 148, 28)
}
fn r_toggle_ambience() -> RECT {
    rect(248, 256, 76, 24)
}
fn r_mode_btn(idx: u8) -> RECT {
    let w = 74;
    let gap = 4;
    rect(16 + (idx as i32) * (w + gap), 286, w, 24)
}
fn r_auto_brightness() -> RECT {
    rect(248, 316, 76, 24)
}
fn r_cycle_monitor() -> RECT {
    rect(16, 346, 308, 26)
}
fn r_cycle_profile() -> RECT {
    rect(16, 378, 224, 24)
}
fn r_load_json() -> RECT {
    rect(246, 378, 78, 24)
}
fn r_brightness_seg(level: u8) -> RECT {
    let total_w = 308;
    let gap = 4;
    let seg_w = (total_w - gap * 9) / 10;
    let x = 16 + (level as i32) * (seg_w + gap);
    rect(x, 428, seg_w, 18)
}
fn r_fade_preset(idx: u8) -> RECT {
    let w = 98;
    let gap = 7;
    rect(16 + (idx as i32) * (w + gap), 454, w, 24)
}
fn r_toggle_startup() -> RECT {
    rect(248, 486, 76, 24)
}
fn r_hide_btn() -> RECT {
    rect(16, 566, 148, 20)
}
fn r_quit_btn() -> RECT {
    rect(256, 566, 68, 20)
}

fn hit_test(x: i32, y: i32, awaiting_verdict: bool, has_update: bool) -> Option<HitId> {
    if pt_in_rect(x, y, r_close()) {
        return Some(HitId::Close);
    }
    if has_update && pt_in_rect(x, y, r_update_btn()) {
        return Some(HitId::UpdateBtn);
    }
    if pt_in_rect(x, y, r_test_conn()) {
        return Some(HitId::TestConn);
    }
    if pt_in_rect(x, y, r_test_teal()) {
        return Some(HitId::TestTeal);
    }
    if awaiting_verdict {
        if pt_in_rect(x, y, r_verdict_safe()) {
            return Some(HitId::VerdictSafe);
        }
        if pt_in_rect(x, y, r_verdict_flash()) {
            return Some(HitId::VerdictFlash);
        }
    }
    if pt_in_rect(x, y, r_toggle_ambience()) {
        return Some(HitId::ToggleAmbience);
    }
    for idx in 0..4u8 {
        if pt_in_rect(x, y, r_mode_btn(idx)) {
            return Some(HitId::AmbienceMode(idx));
        }
    }
    if pt_in_rect(x, y, r_auto_brightness()) {
        return Some(HitId::ToggleAutoBrightness);
    }
    if pt_in_rect(x, y, r_cycle_monitor()) {
        return Some(HitId::CycleMonitor);
    }
    if pt_in_rect(x, y, r_cycle_profile()) {
        return Some(HitId::CycleProfile);
    }
    if pt_in_rect(x, y, r_load_json()) {
        return Some(HitId::LoadViaJson);
    }
    for level in 0..=9u8 {
        if pt_in_rect(x, y, r_brightness_seg(level)) {
            return Some(HitId::Brightness(level));
        }
    }
    for idx in 0..3u8 {
        if pt_in_rect(x, y, r_fade_preset(idx)) {
            return Some(HitId::FadePreset(idx));
        }
    }
    if pt_in_rect(x, y, r_toggle_startup()) {
        return Some(HitId::ToggleStartup);
    }
    if pt_in_rect(x, y, r_hide_btn()) {
        return Some(HitId::HideBtn);
    }
    if pt_in_rect(x, y, r_quit_btn()) {
        return Some(HitId::QuitBtn);
    }
    None
}

struct CachedFonts {
    title: HFONT,
    body: HFONT,
    bold: HFONT,
    label: HFONT,
    mono: HFONT,
}

impl CachedFonts {
    unsafe fn new() -> Self {
        Self {
            title: make_font(-14, 600, w!("Segoe UI")),
            body: make_font(-12, 400, w!("Segoe UI")),
            bold: make_font(-12, 600, w!("Segoe UI")),
            label: make_font(-10, 600, w!("Segoe UI")),
            mono: make_font(-11, 400, w!("Consolas")),
        }
    }
}

impl Drop for CachedFonts {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.title.into());
            let _ = DeleteObject(self.body.into());
            let _ = DeleteObject(self.bold.into());
            let _ = DeleteObject(self.label.into());
            let _ = DeleteObject(self.mono.into());
        }
    }
}

struct BackBuffer {
    dc: HDC,
    bmp: HBITMAP,
    old_obj: HGDIOBJ,
}

impl BackBuffer {
    unsafe fn new(hwnd: HWND) -> Option<Self> {
        let screen_dc = GetDC(Some(hwnd));
        if screen_dc.0.is_null() {
            return None;
        }
        let dc = CreateCompatibleDC(Some(screen_dc));
        let bmp = CreateCompatibleBitmap(screen_dc, PANEL_W, PANEL_H);
        ReleaseDC(Some(hwnd), screen_dc);
        if dc.0.is_null() || bmp.0.is_null() {
            if !bmp.0.is_null() {
                let _ = DeleteObject(bmp.into());
            }
            if !dc.0.is_null() {
                let _ = DeleteDC(dc);
            }
            return None;
        }
        let old_obj = SelectObject(dc, bmp.into());
        Some(Self { dc, bmp, old_obj })
    }
}

impl Drop for BackBuffer {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old_obj);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

struct PanelInner {
    snapshot: PanelSnapshot,
    hover: Option<HitId>,
    tracking_leave: bool,
    fonts: CachedFonts,
    back_buffer: Option<BackBuffer>,
    on_action: Box<dyn FnMut(PanelAction)>,
}

pub struct CompactPanel {
    hwnd: HWND,
    inner: Box<PanelInner>,
}

impl CompactPanel {
    pub fn create<F>(initial: PanelSnapshot, on_action: F) -> Result<Box<Self>, String>
    where
        F: FnMut(PanelAction) + 'static,
    {
        let hinstance =
            unsafe { GetModuleHandleW(None) }.map_err(|e| format!("GetModuleHandleW: {e}"))?;
        let class_name = w!("VIAmbienceCompactPanel");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(panel_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            ..Default::default()
        };
        unsafe { RegisterClassW(&wc) };

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class_name,
                w!("VIAmbience controls"),
                WS_POPUP,
                0,
                0,
                PANEL_W,
                PANEL_H,
                None,
                None,
                Some(hinstance.into()),
                None,
            )
        }
        .map_err(|e| format!("CreateWindowExW panel: {e}"))?;

        let fonts = unsafe { CachedFonts::new() };
        let mut panel = Box::new(Self {
            hwnd,
            inner: Box::new(PanelInner {
                snapshot: initial,
                hover: None,
                tracking_leave: false,
                fonts,
                back_buffer: None,
                on_action: Box::new(on_action),
            }),
        });

        let ptr: *mut PanelInner = &mut *panel.inner;
        unsafe {
            SetWindowLongPtrW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                ptr as isize,
            );
        }
        Ok(panel)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn update(&mut self, snapshot: PanelSnapshot) {
        if self.inner.snapshot == snapshot {
            return;
        }
        self.inner.snapshot = snapshot;
        unsafe {
            if IsWindowVisible(self.hwnd).as_bool() {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    pub fn toggle_near_tray(&mut self) {
        unsafe {
            if IsWindowVisible(self.hwnd).as_bool() {
                self.hide();
            } else {
                self.show_near_tray();
            }
        }
    }

    pub fn hide(&mut self) {
        self.inner.hover = None;
        self.inner.tracking_leave = false;
        // Free offscreen GDI bitmap while hidden in the tray so idle RAM stays minimal.
        self.inner.back_buffer = None;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub fn show_near_tray(&mut self) {
        unsafe {
            let mut work = RECT::default();
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut work as *mut _ as *mut _),
                Default::default(),
            );
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);

            let margin = 10;
            let mut x = pt.x - PANEL_W / 2;
            let mut y = work.bottom - PANEL_H - margin;
            if x + PANEL_W > work.right - margin {
                x = work.right - PANEL_W - margin;
            }
            if x < work.left + margin {
                x = work.left + margin;
            }
            if y < work.top + margin {
                y = work.top + margin;
            }
            if self.inner.back_buffer.is_none() {
                self.inner.back_buffer = BackBuffer::new(self.hwnd);
            }
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                PANEL_W,
                PANEL_H,
                SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }
}

unsafe extern "system" fn panel_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(
        hwnd,
        windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
    ) as *mut PanelInner;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let inner = &mut *ptr;

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_NCHITTEST => {
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut wr = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut wr);
            let lx = sx - wr.left;
            let ly = sy - wr.top;
            let has_update = inner.snapshot.update_version.is_some();
            if ly < 42
                && !pt_in_rect(lx, ly, r_close())
                && !(has_update && pt_in_rect(lx, ly, r_update_btn()))
            {
                return LRESULT(HTCAPTION as isize);
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_MOUSEMOVE => {
            if !inner.tracking_leave {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut tme).is_ok() {
                    inner.tracking_leave = true;
                }
            }
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let hit = hit_test(
                x,
                y,
                inner.snapshot.awaiting_verdict,
                inner.snapshot.update_version.is_some(),
            );
            if hit != inner.hover {
                inner.hover = hit;
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            if hit.is_some() {
                if let Ok(cur) = LoadCursorW(None, IDC_HAND) {
                    let _ = windows::Win32::UI::WindowsAndMessaging::SetCursor(Some(cur));
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            inner.tracking_leave = false;
            if inner.hover.is_some() {
                inner.hover = None;
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            if let Some(hit) = hit_test(
                x,
                y,
                inner.snapshot.awaiting_verdict,
                inner.snapshot.update_version.is_some(),
            ) {
                let action = match hit {
                    HitId::Close | HitId::HideBtn => PanelAction::Close,
                    HitId::QuitBtn => PanelAction::Quit,
                    HitId::TestConn => PanelAction::TestConnection,
                    HitId::TestTeal => PanelAction::TestColorTeal,
                    HitId::VerdictSafe => PanelAction::VerdictRamOnly,
                    HitId::VerdictFlash => PanelAction::VerdictFlashWrite,
                    HitId::ToggleAmbience => PanelAction::ToggleAmbience,
                    HitId::AmbienceMode(m) => PanelAction::SetAmbienceMode(m),
                    HitId::ToggleAutoBrightness => PanelAction::ToggleAutoBrightness,
                    HitId::CycleMonitor => PanelAction::CycleMonitor,
                    HitId::CycleProfile => PanelAction::CycleProfile,
                    HitId::LoadViaJson => PanelAction::LoadViaJson,
                    HitId::Brightness(l) => PanelAction::SetBrightness(l),
                    HitId::FadePreset(p) => PanelAction::SetFadePreset(p),
                    HitId::ToggleStartup => PanelAction::ToggleRunOnStartup,
                    HitId::UpdateBtn => PanelAction::InstallUpdate,
                };
                (inner.on_action)(action);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 == 0x1B {
                (inner.on_action)(PanelAction::Close);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if inner.back_buffer.is_none() {
                inner.back_buffer = BackBuffer::new(hwnd);
            }
            if let Some(bb) = inner.back_buffer.as_ref() {
                paint_panel(bb.dc, &inner.snapshot, inner.hover, &inner.fonts);
                let _ = BitBlt(hdc, 0, 0, PANEL_W, PANEL_H, Some(bb.dc), 0, 0, SRCCOPY);
            } else {
                paint_panel(hdc, &inner.snapshot, inner.hover, &inner.fonts);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn fill_rect(hdc: HDC, r: RECT, color: COLORREF) {
    let brush = CreateSolidBrush(color);
    FillRect(hdc, &r, brush);
    let _ = DeleteObject(brush.into());
}

unsafe fn frame_rect(hdc: HDC, r: RECT, color: COLORREF) {
    let brush = CreateSolidBrush(color);
    FrameRect(hdc, &r, brush);
    let _ = DeleteObject(brush.into());
}

unsafe fn draw_hline(hdc: HDC, x1: i32, x2: i32, y: i32, color: COLORREF) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old = SelectObject(hdc, pen.into());
    let _ = windows::Win32::Graphics::Gdi::MoveToEx(hdc, x1, y, None);
    let _ = windows::Win32::Graphics::Gdi::LineTo(hdc, x2, y);
    SelectObject(hdc, old);
    let _ = DeleteObject(pen.into());
}

unsafe fn make_font(height: i32, weight: i32, face: PCWSTR) -> HFONT {
    use windows::Win32::Graphics::Gdi::{
        FONT_CHARSET, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FONT_QUALITY,
    };
    CreateFontW(
        height,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        FONT_CHARSET(0),
        FONT_OUTPUT_PRECISION(0),
        FONT_CLIP_PRECISION(0),
        FONT_QUALITY(5),
        0,
        face,
    )
}

unsafe fn draw_text(hdc: HDC, text: &str, mut r: RECT, color: COLORREF, flags: u32) {
    SetTextColor(hdc, color);
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    DrawTextW(
        hdc,
        &mut wide,
        &mut r,
        windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(flags),
    );
}

unsafe fn draw_button(
    hdc: HDC,
    r: RECT,
    label: &str,
    bg: COLORREF,
    border: COLORREF,
    fg: COLORREF,
) {
    fill_rect(hdc, r, bg);
    frame_rect(hdc, r, border);
    draw_text(
        hdc,
        label,
        r,
        fg,
        (DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS).0,
    );
}

unsafe fn paint_panel(hdc: HDC, snap: &PanelSnapshot, hover: Option<HitId>, fonts: &CachedFonts) {
    SetBkMode(hdc, TRANSPARENT);
    fill_rect(hdc, rect(0, 0, PANEL_W, PANEL_H), RGB_BG);
    frame_rect(hdc, rect(0, 0, PANEL_W, PANEL_H), RGB_BORDER);

    // Header bar
    let old_font = SelectObject(hdc, fonts.title.into());
    draw_text(
        hdc,
        "VIAMBIENCE",
        rect(16, 12, 160, 22),
        RGB_TEXT,
        (DT_LEFT | DT_VCENTER | DT_SINGLELINE).0,
    );
    if let Some(ver) = &snap.update_version {
        SelectObject(hdc, fonts.label.into());
        let label = if snap.updating {
            "Updating...".to_string()
        } else {
            format!("Update {ver}")
        };
        let bg = if snap.updating {
            RGB_SURFACE
        } else if hover == Some(HitId::UpdateBtn) {
            colorref(0xE0, 0xAC, 0x5E)
        } else {
            RGB_AMBER
        };
        let fg = if snap.updating { RGB_MUTED } else { RGB_BG };
        draw_button(hdc, r_update_btn(), &label, bg, RGB_BORDER, fg);
        SelectObject(hdc, fonts.title.into());
    }
    let close_bg = if hover == Some(HitId::Close) {
        RGB_SURFACE_HOVER
    } else {
        RGB_BG
    };
    fill_rect(hdc, r_close(), close_bg);
    draw_text(
        hdc,
        "x",
        r_close(),
        RGB_MUTED,
        (DT_CENTER | DT_VCENTER | DT_SINGLELINE).0,
    );
    draw_hline(hdc, 0, PANEL_W, 44, RGB_BORDER);

    // Connection status + live sampled color swatch
    let dot_color =
        if snap.connected && snap.probe_mode == ProbeMode::RamOnly && snap.ambience_enabled {
            RGB_GREEN
        } else if snap.connected && snap.flash_safe_active && snap.ambience_enabled {
            RGB_AMBER
        } else if snap.probe_mode == ProbeMode::FlashWrite {
            RGB_RUST
        } else if snap.connected {
            RGB_AMBER
        } else {
            RGB_MUTED
        };
    fill_rect(hdc, rect(16, 60, 9, 9), dot_color);

    SelectObject(hdc, fonts.bold.into());
    let conn_line = if snap.connected {
        format!("{} ({})", snap.device_name, snap.transport_label)
    } else {
        snap.status_text.clone()
    };
    draw_text(
        hdc,
        &conn_line,
        rect(32, 54, 226, 20),
        RGB_TEXT,
        (DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS).0,
    );

    SelectObject(hdc, fonts.body.into());
    let gate_line = match snap.probe_mode {
        ProbeMode::RamOnly => "Safety gate: Verified RAM-only".to_string(),
        ProbeMode::FlashWrite if snap.flash_safe_active => {
            format!("Flash-Safe mode: {}s cap", snap.flash_min_interval_s)
        }
        ProbeMode::FlashWrite => "Safety gate: Blocked (writes flash)".to_string(),
        ProbeMode::Unverified if snap.connected => {
            "Setup: Click Test Color (Teal) to verify".to_string()
        }
        ProbeMode::Unverified => "Waiting for VIA keyboard (0xFF60:0x61)".to_string(),
    };
    draw_text(
        hdc,
        &gate_line,
        rect(32, 74, 226, 17),
        RGB_MUTED,
        (DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS).0,
    );

    if !snap.last_sent_text.is_empty() {
        SelectObject(hdc, fonts.mono.into());
        draw_text(
            hdc,
            &snap.last_sent_text,
            rect(32, 91, 226, 16),
            RGB_MUTED,
            (DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS).0,
        );
    }

    // Live color swatch
    let (sr, sg, sb) = hs_to_rgb_u8(snap.preview_hue, snap.preview_sat);
    let sw = rect(282, 55, 42, 32);
    fill_rect(hdc, sw, colorref(sr, sg, sb));
    frame_rect(hdc, sw, RGB_BORDER);
    SelectObject(hdc, fonts.mono.into());
    draw_text(
        hdc,
        &format!("#{sr:02X}{sg:02X}{sb:02X}"),
        rect(266, 89, 58, 16),
        RGB_MUTED,
        (DT_RIGHT | DT_VCENTER | DT_SINGLELINE).0,
    );

    draw_hline(hdc, 16, PANEL_W - 16, 112, RGB_BORDER);

    // Tests section
    SelectObject(hdc, fonts.label.into());
    draw_text(
        hdc,
        "CONNECTION & SAFETY TEST",
        rect(16, 118, 308, 15),
        RGB_MUTED,
        (DT_LEFT | DT_VCENTER | DT_SINGLELINE).0,
    );

    SelectObject(hdc, fonts.bold.into());
    draw_button(
        hdc,
        r_test_conn(),
        "Test Connection",
        if hover == Some(HitId::TestConn) {
            RGB_SURFACE_HOVER
        } else {
            RGB_SURFACE
        },
        RGB_BORDER,
        RGB_TEXT,
    );
    draw_button(
        hdc,
        r_test_teal(),
        "Test Color (Teal)",
        if hover == Some(HitId::TestTeal) {
            RGB_SURFACE_HOVER
        } else {
            RGB_SURFACE
        },
        RGB_BORDER,
        RGB_TEXT,
    );

    let msg_color = match snap.test_ok {
        Some(true) => RGB_GREEN,
        Some(false) => RGB_RUST,
        None => RGB_MUTED,
    };
    SelectObject(hdc, fonts.body.into());
    draw_text(
        hdc,
        &snap.test_message,
        rect(16, 171, 308, 28),
        msg_color,
        (DT_LEFT | DT_WORDBREAK).0,
    );

    if snap.awaiting_verdict {
        SelectObject(hdc, fonts.bold.into());
        draw_button(
            hdc,
            r_verdict_safe(),
            "Reverted (Safe)",
            if hover == Some(HitId::VerdictSafe) {
                colorref(0x28, 0x3D, 0x28)
            } else {
                colorref(0x1E, 0x2E, 0x1E)
            },
            RGB_GREEN,
            RGB_TEXT,
        );
        draw_button(
            hdc,
            r_verdict_flash(),
            "Persisted (Flash)",
            if hover == Some(HitId::VerdictFlash) {
                colorref(0x45, 0x26, 0x20)
            } else {
                colorref(0x33, 0x1D, 0x19)
            },
            RGB_RUST,
            RGB_TEXT,
        );
    }

    draw_hline(hdc, 16, PANEL_W - 16, 236, RGB_BORDER);

    // Dynamic Ambience section
    SelectObject(hdc, fonts.label.into());
    draw_text(
        hdc,
        "DYNAMIC AMBIENCE",
        rect(16, 240, 220, 14),
        RGB_MUTED,
        (DT_LEFT | DT_VCENTER | DT_SINGLELINE).0,
    );

    SelectObject(hdc, fonts.body.into());
    draw_text(
        hdc,
        "Screen Ambience",
        rect(16, 258, 210, 20),
        RGB_TEXT,
        (DT_LEFT | DT_VCENTER | DT_SINGLELINE).0,
    );
    SelectObject(hdc, fonts.bold.into());
    let amb_label = if snap.ambience_enabled { "ON" } else { "OFF" };
    let amb_bg = if snap.ambience_enabled {
        RGB_AMBER
    } else if hover == Some(HitId::ToggleAmbience) {
        RGB_SURFACE_HOVER
    } else {
        RGB_SURFACE
    };
    let amb_fg = if snap.ambience_enabled {
        RGB_BG
    } else {
        RGB_MUTED
    };
    draw_button(
        hdc,
        r_toggle_ambience(),
        amb_label,
        amb_bg,
        RGB_BORDER,
        amb_fg,
    );

    // Dynamic ambience mode selector
    SelectObject(hdc, fonts.label.into());
    for idx in 0..4u8 {
        let m = AmbienceMode::from_index(idx);
        let selected = snap.ambience_mode == m;
        let bg = if selected || hover == Some(HitId::AmbienceMode(idx)) {
            RGB_SURFACE_HOVER
        } else {
            RGB_SURFACE
        };
        let border = if selected { RGB_AMBER } else { RGB_BORDER };
        let fg = if selected { RGB_TEXT } else { RGB_MUTED };
        draw_button(hdc, r_mode_btn(idx), m.label(), bg, border, fg);
    }

    // Auto-Dim toggle
    SelectObject(hdc, fonts.body.into());
    draw_text(
        hdc,
        "Auto-Dim (Dark = Min Accent)",
        rect(16, 318, 224, 20),
        RGB_TEXT,
        (DT_LEFT | DT_VCENTER | DT_SINGLELINE).0,
    );
    SelectObject(hdc, fonts.bold.into());
    let ab_label = if snap.auto_brightness { "ON" } else { "OFF" };
    let ab_bg = if snap.auto_brightness {
        RGB_AMBER
    } else if hover == Some(HitId::ToggleAutoBrightness) {
        RGB_SURFACE_HOVER
    } else {
        RGB_SURFACE
    };
    let ab_fg = if snap.auto_brightness {
        RGB_BG
    } else {
        RGB_MUTED
    };
    draw_button(
        hdc,
        r_auto_brightness(),
        ab_label,
        ab_bg,
        RGB_BORDER,
        ab_fg,
    );

    // Monitor cycle selector
    SelectObject(hdc, fonts.body.into());
    draw_button(
        hdc,
        r_cycle_monitor(),
        &format!("Monitor: {}", snap.monitor_label),
        if hover == Some(HitId::CycleMonitor) {
            RGB_SURFACE_HOVER
        } else {
            RGB_SURFACE
        },
        RGB_BORDER,
        RGB_TEXT,
    );

    // VIA profile preset & JSON loader row
    SelectObject(hdc, fonts.label.into());
    draw_button(
        hdc,
        r_cycle_profile(),
        &format!("Profile: {}", snap.profile_label),
        if hover == Some(HitId::CycleProfile) {
            RGB_SURFACE_HOVER
        } else {
            RGB_SURFACE
        },
        RGB_BORDER,
        RGB_TEXT,
    );
    draw_button(
        hdc,
        r_load_json(),
        "Load JSON",
        if hover == Some(HitId::LoadViaJson) {
            RGB_SURFACE_HOVER
        } else {
            RGB_SURFACE
        },
        RGB_BORDER,
        RGB_TEXT,
    );

    // Brightness discrete segments 0..=9
    SelectObject(hdc, fonts.body.into());
    let bri_title = if snap.auto_brightness {
        "Max Brightness"
    } else {
        "Brightness"
    };
    draw_text(
        hdc,
        bri_title,
        rect(16, 408, 160, 18),
        RGB_TEXT,
        (DT_LEFT | DT_VCENTER | DT_SINGLELINE).0,
    );
    SelectObject(hdc, fonts.mono.into());
    let bri_val = if snap.auto_brightness {
        format!("live {} / max {}", snap.live_brightness, snap.brightness)
    } else {
        format!("{} / 9", snap.brightness)
    };
    draw_text(
        hdc,
        &bri_val,
        rect(176, 408, 148, 18),
        RGB_MUTED,
        (DT_RIGHT | DT_VCENTER | DT_SINGLELINE).0,
    );

    for level in 0..=9u8 {
        let seg = r_brightness_seg(level);
        let active = level <= snap.brightness;
        let bg = if active {
            RGB_AMBER
        } else if hover == Some(HitId::Brightness(level)) {
            RGB_SURFACE_HOVER
        } else {
            RGB_SURFACE
        };
        fill_rect(hdc, seg, bg);
        frame_rect(hdc, seg, RGB_BORDER);
    }

    // Fade presets
    SelectObject(hdc, fonts.label.into());
    let presets = [
        (0u8, "Snappy", 0.55f32),
        (1, "Balanced", 1.20),
        (2, "Cinema", 2.20),
    ];
    for (idx, name, tau) in presets {
        let selected = (snap.tau_s - tau).abs() < 0.08;
        let bg = if selected || hover == Some(HitId::FadePreset(idx)) {
            RGB_SURFACE_HOVER
        } else {
            RGB_SURFACE
        };
        let border = if selected { RGB_AMBER } else { RGB_BORDER };
        let fg = if selected { RGB_TEXT } else { RGB_MUTED };
        draw_button(hdc, r_fade_preset(idx), name, bg, border, fg);
    }

    // Run on Startup toggle
    SelectObject(hdc, fonts.body.into());
    draw_text(
        hdc,
        "Run on Startup",
        rect(16, 488, 210, 20),
        RGB_TEXT,
        (DT_LEFT | DT_VCENTER | DT_SINGLELINE).0,
    );
    SelectObject(hdc, fonts.bold.into());
    let st_label = if snap.run_on_startup { "ON" } else { "OFF" };
    let st_bg = if snap.run_on_startup {
        RGB_AMBER
    } else if hover == Some(HitId::ToggleStartup) {
        RGB_SURFACE_HOVER
    } else {
        RGB_SURFACE
    };
    let st_fg = if snap.run_on_startup {
        RGB_BG
    } else {
        RGB_MUTED
    };
    draw_button(hdc, r_toggle_startup(), st_label, st_bg, RGB_BORDER, st_fg);

    // Flicker-free inline hover description strip
    draw_hline(hdc, 0, PANEL_W, 516, RGB_BORDER);
    fill_rect(hdc, rect(1, 517, PANEL_W - 2, 44), RGB_SURFACE);
    SelectObject(hdc, fonts.body.into());
    draw_text(
        hdc,
        hover_description(hover),
        rect(16, 521, 308, 36),
        RGB_MUTED,
        (DT_LEFT | DT_WORDBREAK).0,
    );

    // Footer
    draw_hline(hdc, 0, PANEL_W, 562, RGB_BORDER);
    SelectObject(hdc, fonts.body.into());
    let hide_fg = if hover == Some(HitId::HideBtn) {
        RGB_TEXT
    } else {
        RGB_MUTED
    };
    draw_text(
        hdc,
        "Hide to Tray (Esc)",
        r_hide_btn(),
        hide_fg,
        (DT_LEFT | DT_VCENTER | DT_SINGLELINE).0,
    );
    let quit_fg = if hover == Some(HitId::QuitBtn) {
        RGB_RUST
    } else {
        RGB_MUTED
    };
    draw_text(
        hdc,
        "Quit",
        r_quit_btn(),
        quit_fg,
        (DT_RIGHT | DT_VCENTER | DT_SINGLELINE).0,
    );

    SelectObject(hdc, old_font);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_descriptions_cover_requested_controls() {
        for hit in [
            HitId::ToggleAmbience,
            HitId::AmbienceMode(0),
            HitId::AmbienceMode(1),
            HitId::AmbienceMode(2),
            HitId::AmbienceMode(3),
            HitId::ToggleAutoBrightness,
            HitId::FadePreset(0),
            HitId::FadePreset(1),
            HitId::FadePreset(2),
            HitId::CycleProfile,
            HitId::LoadViaJson,
            HitId::ToggleStartup,
            HitId::UpdateBtn,
            HitId::TestConn,
            HitId::TestTeal,
        ] {
            let desc = hover_description(Some(hit));
            assert!(!desc.is_empty(), "empty description for {hit:?}");
            assert!(!desc.contains("hover any control"), "missing copy for {hit:?}");
        }
    }
}
