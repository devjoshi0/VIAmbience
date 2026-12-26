# VIAmbience

Lightweight, single-executable Windows tray app in Rust for calm, screen-synced ambient RGB lighting on **any VIA-compatible keyboard** (wired USB, 2.4 GHz wireless dongle, or Bluetooth).

## Download & Run
Download `VIAmbience.exe` from the [GitHub Releases](https://github.com/devjoshi0/VIAmbience/releases) page and launch it:
- **Starts silently in the system tray** (no console window, no popup on launch). Pass `--show` if you want controls opened immediately.
- **Left-click the tray ring icon** to toggle the compact dark controls panel.
- **Right-click the tray ring icon** for quick access (`Open Controls`, `Monitor`, `Brightness`, `Pause / Resume`, `Run on Startup`, `Quit`).

## Quick Setup
1. Launch `VIAmbience.exe`. It starts silently in the system tray.
2. Connect any VIA-compatible keyboard via **wired USB**, **2.4 GHz dongle**, or **Bluetooth**. `WM_DEVICECHANGE` detects mode switches automatically.
3. Click the tray icon. VIAmbience automatically runs the read-only **Step 1** connection self-test (`0x08` GET, zero writes) and reports your live brightness, effect, and color.
4. Click **Test Color (Teal)**, power-cycle the keyboard, and choose **Reverted (Safe)** or **Persisted (Flash)**. Once marked RAM-only, streaming unlocks permanently for that `VID:PID`.

## Compatibility & Safety
- **Tier 1 (Universal QMK/VIA):** Automatically discovers any connected keyboard exposing **VIA Raw HID (`0xFF60:0x61`)** across wired USB, 2.4 GHz dongles, and Bluetooth. Supports **RGB Matrix (Ch3)** and **RGBLight (Ch2)**, **0-255 QMK** and **0-9 discrete** brightness scaling, and a one-click **Load JSON** button for sideloaded VIA definitions (Yunzii B75 Pro Max/V2, Keychron, NuPhy, Epomaker, MonsGeek, Akko, Elecfox, etc.).
- **Tier 2 (ROYUAN Native: YUNZII B75 PRO & `0x3151` boards):** Auto-detects non-VIA ROYUAN keyboards (`0xFFFF:0x0002` on `0x3151`/`0x38A9`/`0x39AB`, including **YUNZII B75 PRO**, `AL75PRO`, `L75`, `RT68`/`RT75`, Attack Shark `K86`, Akko, MonsGeek, Ajazz, Epomaker). Enters **Mode 21 (`ScreenSync`)** once on connect (with board-specific fixed-color flag `7` or `8`) and streams smooth, zero-blink, RAM-only RGB via **`SET_SCREEN_COLOR` (`0x0E`)** at up to `10 Hz` (`20 Hz` ceiling verified with zero `error 31` stalls). Brightness and auto-dim scale directly in RGB space so playback never resets the LED renderer or writes flash.
- **Tier 3 (OpenRGB Direct Mode):** If no VIA or ROYUAN keyboard is active and OpenRGB's SDK Server is running on `127.0.0.1:6742`, VIAmbience connects automatically in RAM-only **Direct Mode** (supporting Razer, Corsair, Logitech, SteelSeries, ASUS, Redragon, SonixQMK, and OpenRGB-flashed boards).
- Rate caps and capture pacing adapt automatically per transport: **USB / OpenRGB (10 Hz)**, **2.4 GHz (3 Hz / 6 Hz Cinema)**, and **Bluetooth (2 Hz / 3 Hz Cinema)** to save CPU and battery.
- When multiple transports are available at the same safety status, VIAmbience prefers **USB > OpenRGB > 2.4G > Bluetooth**.
- Note: some tri-mode keyboard firmwares disable VIA Raw HID (`0xFF60:0x61`) in Bluetooth mode; if so, switch to 2.4 GHz or wired USB.
- Never sends `id_custom_save` (`0x09`) during runtime streaming.
- Per-`VID:PID` safety gate blocks continuous VIA writes until you verify the keyboard is RAM-only using `Test Color (Teal)` and a quick power-cycle check.

## Controls & Hover Help
Hover any control inside the panel to see a short description of what it does:
- **Update button (header & tray menu)** - Automatically checks GitHub Releases on launch (zero idle RAM) and lets you download, verify, replace, and restart in one click.
- **Test Connection** - Read-only VIA `0x08` GET check with stale-report draining, echo verification, and retry for wireless wake-up. Zero writes.
- **Test Color (Teal)** - Sends one static teal `0x07` packet (no save) and pauses streaming so you can power-cycle and mark `Reverted (Safe)` or `Persisted (Flash)`.
- **Screen Ambience (`ON` / `OFF`)** - Syncs keyboard color to your selected monitor in real time.
- **Ambience Modes** - `Vivid` (weights saturated accents), `Average` (even average of non-black pixels), `Bottom` (bottom 30% of screen), `Cinema` (smooth RGB blending with softer dimming).
- **Auto-Dim (`ON` / `OFF`)** - Scales brightness with screen luminance; pitch black turns LEDs off and dark scenes dim to 1.
- **Monitor** - Click to cycle attached displays (auto-saved).
- **Brightness (`0..=9`)** - Hardware brightness cap (auto-saved).
- **Fade Speed** - `Snappy` (`0.25s`), `Balanced` (`0.55s`), `Cinema` (`1.10s`).
- **Run on Startup (`ON` / `OFF`)** - Adds or removes `VIAmbience` in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` so it launches into the tray at login.

## Low RAM & CPU Footprint
- Default capture uses a persistent **32x18 GDI buffer (~2.3 KB)**, a 256-entry sRGB LUT (zero per-pixel `powf`), and Win32 `EnumDisplayMonitors`.
- DXGI is feature-gated behind `--features dxgi-capture` so `d3d11.dll` and `dxgi.dll` are not even imported in the default `.exe`.
- `WM_DEVICECHANGE` handles plug/unplug/mode-switch detection instantaneously while connected scans back off to `15s`.
- Offscreen panel double-buffer bitmap is released whenever the panel is hidden in the tray.
- Log file rotates cleanly at 256 KB with zero per-frame disk writes.
- Optional DXGI build (for exclusive fullscreen or HDR): `cargo build --release --features dxgi-capture` and set `capture_backend = "dxgi"` in `%APPDATA%\VIAmbience\config.toml`.

## Config & Logs
- Config: `%APPDATA%\VIAmbience\config.toml` (auto-migrates from `%APPDATA%\inky-ambient\config.toml` if present)
- Log: `%APPDATA%\VIAmbience\viambience.log`

## Build From Source
```powershell
cargo test
cargo build --release
```
Outputs:
- `target\release\VIAmbience.exe`
- `target\release\viambience-probe.exe` (optional CLI helper: `--list-hid`, `--all`)
