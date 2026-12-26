# VIAmbience v0.1.0 Beta 9 (`v0.1.0-beta.9`)

Wireless 2.4G/Bluetooth connect reliability and linear-light saturation matching for VIA keyboards (including Elecfox **INKY75 `320f:5088`**). ROYUAN (`0x3151` / YUNZII B75 PRO) support is unchanged.

## What's Fixed
- **2.4G / Bluetooth `sync_on_connect` settle gap (`src/hid.rs`):** Added a short inter-command gap (`60 ms` on 2.4G, `100 ms` on Bluetooth, `0 ms` on USB) between `set_static_mode()`, `set_brightness()`, and `set_color()` so wireless dongles do not drop back-to-back initial setup packets.
- **Linear-light saturation for VIA HSV (`src/hid.rs`):** Added `srgb_sat_to_linear` inside `ViaHidSink::set_color` so raw VIA keyboards driving linear PWM LEDs match the preview swatch instead of washing out low-saturation colors to pale teal/white.
- Updated `viambience-probe.exe --test-via-colors` for clean Ch3 diagnostics (`src/bin/probe.rs`).

---

# VIAmbience v0.1.0 Beta 8 (`v0.1.0-beta.8`)

Calmer, more gradual two-stage color transitions and faithful ambient color matching inspired by laptop Adaptive Color (ASUS ROG Flow X16).

## What's Improved
- **Two-stage critically damped RGB glide (`src/color.rs`):** When `rgb_tween` is active (`Cinema`, `Average`, and `ROYUAN`), colors now pass through two cascaded RGB smoothing stages. Brief flashes and busy multi-color spikes are filtered out before pulling the keyboard, and sustained scene cuts accelerate smoothly from zero velocity instead of snapping.
- **Faithful screen-matched saturation (`src/color.rs`, `src/config.rs`):**
  - `Average` uses pure linear-light mean RGB (`vec_s` directly, zero `pixel_mean_s` mixing or `powf` lift).
  - `Cinema` uses gentle weighting (`0.85 + chroma * 0.30`) and proportional saturation (`vec_s * sat_boost.min(1.12)`) so white, gray, and mixed screens stay soft warm-white or pastel while bold movie scenes stay rich.
  - Kept `Vivid` and `Bottom` punchier for accent chasing (with softened `s^0.75` boost curve).
  - Updated defaults: `DEFAULT_SATURATION_BOOST = 1.15`, `DEFAULT_TAU_SECONDS = 1.20`.
- **Calmer fade presets (`src/panel.rs`, `src/main.rs`):** Updated presets to **Snappy (`0.55s`)**, **Balanced (`1.20s`)**, and **Cinema (`2.20s`)**, with a `2.0s` color floor and `1.50s` brightness fade in `Cinema` mode.

---

# VIAmbience v0.1.0 Beta 7 (`v0.1.0-beta.7`)

Linear-light RGB color matching for **ROYUAN (`0x3151`)** keyboards so keycap saturation and hue match the preview swatch in VIAmbience.

## What's Fixed
- **sRGB-to-linear RGB conversion on `SET_SCREEN_COLOR` (`0x0E`):** Keyboard PWM SMD LEDs are linear whereas the UI swatch is sRGB (gamma ~2.2). Sending raw sRGB lifted lower channels and washed out mid-saturated colors. `hs_to_royuan_linear_rgb` in `src/royuan.rs` now converts through the existing `srgb_u8_to_linear` LUT before brightness scaling and clamps pure white to `0xFAFAFA`.
- **Removed duplicate warm-hue shift on ROYUAN:** Skipped `calibrate_led_hue` for ROYUAN `0x0E` in `src/main.rs` so oranges and reds match the exact hue shown on the software swatch instead of shifting overly red.

---

# VIAmbience v0.1.0 Beta 6 (`v0.1.0-beta.6`)

Smooth, zero-blink, RAM-only RGB streaming on **ROYUAN (`0x3151`)** keyboards including **YUNZII B75 PRO (`3151:4015`, ID `1882`)**.

## What's Fixed & Improved
- **Mode 21 (`ScreenSync`) + `SET_SCREEN_COLOR` (`0x0E`) streaming (`src/royuan.rs`):**
  - Enters lighting **Mode 21** once on connect via `SET_LEDPARAM` (`0x07`) with `flags = self.fixed_flag` (`7` on YUNZII/most boards, `8` on swapped Akko/MonsGeek boards) and `RGB = (8, 8, 8)`. Using `flags = 0` caused `yc500` firmware to lock onto preset color 0 (red) and ignore `0x0E`.
  - Streams live RAM-only RGB via **`SET_SCREEN_COLOR` (`0x0E`)** with Bit7 checksum at payload byte 7 (`50 ms` min interval, up to `10 Hz` capture by default). Verified live on **YUNZII B75 PRO (`3151:4015`, ID `1882`)**: 160 consecutive `20 Hz` frames, zero dark blink, zero flash writes, and zero `os error 31` stalls.
  - Scales brightness (`0..=9`) in RGB space inside `0x0E` (including `0, 0, 0` dim-off in Cinema auto-dim) so brightness changes never trigger a renderer-resetting `SET_LEDPARAM` (`0x07`) blink.
  - Restored full `cfg.capture_fps` (`10 Hz`) capture pacing for ROYUAN keyboards.
- Updated `viambience-probe.exe --test-royuan-stream` to run a clean Mode 21 + `0x0E` 20 Hz fade test.

---

# VIAmbience v0.1.0 Beta 5 (`v0.1.0-beta.5`)

Native **ROYUAN** keyboard support — unlocks **YUNZII B75 PRO (`3151:4015`)** and other non-VIA `0x3151` boards directly inside VIAmbience without OpenRGB or extra software.

## What's New
- **Built-in `RoyuanHidSink` (`src/royuan.rs`):**
  - Auto-detects ROYUAN vendor command interfaces (`0xFFFF:0x0002` on `0x3151`, `0x38A9`, `0x39AB`), covering **YUNZII B75 PRO**, `AL75PRO`, `L75`, `RT68`/`RT75`, Attack Shark (`K86`, `X85PRO`, `X86`), Akko, MonsGeek, Ajazz, Epomaker, and Gamakay.
  - Uses verified 64-byte HID Feature Reports (report ID `0x00`): `0x8F` (Identify), `0x87` (`GET_LEDPARAM`), and `0x07` (`SET_LEDPARAM` with Bit8 checksum at byte 8, `mode = 1` static color, pure-white `0xFAFAFA` clamp, and `0..=4` brightness scaling).
  - Enforces `80 ms` minimum command spacing, a calm `4 s` minimum update interval (`H 14 / S 28` deadband), and automatic `12 s` recovery backoff on `error 31`. Measured directly on YUNZII B75 PRO (`3151:4015`, ID `1882`): `100 ms` stalled in ~6s and `450 ms` stalled in ~10s inside stock `yc500` firmware.
  - Never sends flash-heavy per-key `USERPIC` pages; keeps the exact same power-cycle RAM-vs-flash safety gate (`Test Connection` -> `Test Color (Teal)` -> `Reverted (Safe)` / `Persisted (Flash)`).
  - **Hardware note on `yc500` boards (like YUNZII B75 PRO):** stock firmware has no smooth real-time streaming mode — every `SET_LEDPARAM` (`0x07`) resets the LED renderer (brief blink) and stalls under rapid writes.
- Added `--probe-royuan` read-only CLI check to `viambience-probe.exe`.

---

# VIAmbience v0.1.0 Beta 4 (`v0.1.0-beta.4`)

Universal keyboard compatibility update adding **QMK/VIA profiles**, a **VIA JSON loader**, **RGBLight (Ch2)** fallback, and a zero-dependency **OpenRGB SDK client**.

## What's New
- **Tier 1 — Universal QMK/VIA profiles (`src/config.rs`, `src/hid.rs`, `src/panel.rs`):**
  - Supports **standard QMK RGB Matrix** (`Ch3`, brightness `0..=255`, static `FX 1`), **Discrete Telink/Elecfox** (`Ch3`, `0..=9`, `FX 6`), and **QMK RGBLight** (`Ch2`, `0..=255`, `FX 1`).
  - Auto-probes `Ch3` then `Ch2` on connect and automatically switches to `0..=255` scaling when readback brightness exceeds `9`.
  - Added **Profile** preset toggle and **Load JSON** button (native Windows file dialog) so sideloaded VIA boards not listed on `usevia.app` (including Yunzii B75 Pro Max / V2 / AL-series, Keychron, NuPhy, Epomaker, MonsGeek, and Akko) configure cleanly in one click.
- **Tier 2 — OpenRGB Direct Mode fallback (`src/openrgb.rs`):**
  - Pure `std::net::TcpStream` client targeting `127.0.0.1:6742` (zero extra crates, zero idle RAM when OpenRGB is closed).
  - Unlocks RAM-only ambient lighting for Razer, Corsair, Logitech, SteelSeries, ASUS, Redragon, SonixQMK, and OpenRGB-flashed keyboards (such as `yunzii-b75-pro-max-openrgb`) whenever OpenRGB's SDK Server is running.

---

# VIAmbience v0.1.0 Beta 3 (`v0.1.0-beta.3`)

Hotfix release resolving the crash 3 seconds after launch.

## What's Fixed
- **Fixed crash ~3 seconds after launch (`0xc0000409` / tray icon disappearing):** When the background update check finished with "no update available" (or failed), `RefCell::borrow_mut()` was still held while calling `panel.update(snap.borrow().clone())`, causing a panic. Scoped all three `borrow_mut()` blocks cleanly (`Ok(None)`, `Err`, `InstallFailed`).
- Added a panic-to-log hook writing to `%APPDATA%\VIAmbience\viambience.log` so any future error is recorded cleanly.

---

# VIAmbience v0.1.0 Beta 2 (`v0.1.0-beta.2`)

Hotfix release fixing **Open Controls** and all system-tray click/menu actions.

## What's Fixed & Added
- **Fixed tray icon left-click and right-click menu actions doing nothing** (`Open Controls`, `Monitor`, `Brightness`, `Pause / Resume`, `Run on Startup`, `Quit`). `muda`/`tray-icon` skip their default `receiver()` channel whenever `set_event_handler` is installed; events now forward through dedicated channels cleanly.
- **Built-in one-click auto-updater:** Checks GitHub Releases once in the background after launch (zero new crates, zero idle RAM). When a newer release exists, an **Update** button appears in the panel header and in the right-click tray menu (`Update to v...` / `Check for Updates`). Clicking downloads `VIAmbience.exe`, verifies its `MZ` header and download URL allowlist, swaps the running binary via rename, relaunches cleanly, and cleans up `.old` on startup.
- Added left double-click support on the tray icon in addition to left single-click.

---

# VIAmbience v0.1.0 Beta (`v0.1.0-beta.1`)

Lightweight Windows system-tray app in Rust for calm, screen-synced ambient RGB lighting on **VIA-compatible mechanical keyboards** (wired USB, 2.4 GHz dongle, and Bluetooth).

> **Beta notice:** This is the first public beta (`0.1.0-beta.1`). Wired USB and 2.4 GHz dongles exposing standard VIA Raw HID (`0xFF60:0x61`) are supported out of the box. Bluetooth works for keyboards whose firmware exposes `0xFF60:0x61` over Bluetooth (some tri-mode boards disable VIA in Bluetooth mode).

## Download
- **`VIAmbience.exe`** - Single portable Windows executable (tray-only, no installer, no console window).
- **`viambience-probe.exe`** *(optional)* - CLI helper for listing VIA Raw HID interfaces (`--list-hid`, `--all`).

## Quick Setup
1. Run `VIAmbience.exe` (it starts silently in the Windows system tray; pass `--show` to open controls on launch).
2. Connect your VIA-compatible keyboard over **wired USB**, **2.4 GHz dongle**, or **Bluetooth**.
3. Left-click the tray ring icon. VIAmbience automatically detects the transport and runs a **read-only connection self-test** (`0x08` GET, zero writes).
4. Click **Test Color (Teal)**, power-cycle the keyboard, and click **Reverted (Safe)** or **Persisted (Flash)** to save the per-`VID:PID` safety verdict. Once verified RAM-only, live ambient lighting unlocks automatically.

## Highlights
- **Universal VIA discovery** across any vendor exposing Raw HID (`0xFF60:0x61`), with automatic detection of wired USB, 2.4 GHz dongles, and Bluetooth (Classic HID and BLE HOGP).
- **Automatic transport pacing** to protect battery and radio stability:
  - USB: up to `10 Hz`
  - 2.4 GHz: up to `3 Hz` (`6 Hz` in Cinema mode)
  - Bluetooth: up to `2 Hz` (`3 Hz` in Cinema mode)
  - Preference when multiple links tie: **USB > 2.4G > Bluetooth**
- **EEPROM/flash safety gate:** Never sends `id_custom_save` (`0x09`) during runtime streaming and blocks continuous writes until verified per `VID:PID`.
- **Flicker-free compact panel:** Double-buffered rendering, cached GDI fonts, zero background polling when hidden, and an inline hover description bar explaining `Screen Ambience`, `Vivid`, `Average`, `Bottom`, `Cinema`, `Auto-Dim`, `Snappy`, `Balanced`, `Cinema` fade, `Monitor`, `Brightness`, and `Run on Startup`.
- **Run on Startup toggle** in both the right-click tray menu and the controls panel (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).
- **Minimal footprint:** Persistent `32x18` GDI capture buffer, 256-entry sRGB LUT, `WM_DEVICECHANGE` hot-plug detection, zero D3D11/DXGI DLLs imported by default, and rotating 256 KB log file.

## Config & Logs
- Config: `%APPDATA%\VIAmbience\config.toml`
- Log: `%APPDATA%\VIAmbience\viambience.log`

## Optional DXGI Build (HDR / Exclusive Fullscreen)
```powershell
cargo build --release --features dxgi-capture
```
Then set `capture_backend = "dxgi"` in `%APPDATA%\VIAmbience\config.toml`.

## Known Beta Limitations
- Windows 10/11 (x64) only; binary is unsigned (Windows SmartScreen may prompt once on first run).
- DRM-protected video playback (some browser streaming apps) renders black frames during screen capture.
- Keyboards that do not expose `0xFF60:0x61` in Bluetooth mode must use 2.4 GHz or wired USB.
