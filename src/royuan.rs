use hidapi::{HidApi, HidDevice};
use std::ffi::CString;
use std::thread;
use std::time::{Duration, Instant};

use crate::color::{hs_to_rgb_u8, rgb_to_hs_255, srgb_u8_to_linear};
use crate::hid::{detect_transport, KeyboardSink, Transport};

pub const ROYUAN_USAGE_PAGE: u16 = 0xFFFF;
pub const ROYUAN_USAGE_CMD: u16 = 0x0002;
pub const ROYUAN_USAGE_ALT: u16 = 0x0001;

pub const ROYUAN_REPORT_LEN: usize = 65; // 1 byte report ID (0x00) + 64 byte payload
pub const ROYUAN_CMD_SET_LEDPARAM: u8 = 0x07;
pub const ROYUAN_CMD_SET_SCREEN_COLOR: u8 = 0x0E;
pub const ROYUAN_CMD_GET_LEDPARAM: u8 = 0x87;
pub const ROYUAN_CMD_IDENTIFY: u8 = 0x8F;

pub const ROYUAN_MODE_STATIC: u8 = 1;
pub const ROYUAN_MODE_SCREEN_SYNC: u8 = 21;
pub const ROYUAN_SAFE_SPEED: u8 = 3; // Valid on both yc500 (1..=5) and gen2 (0..=4)
pub const ROYUAN_FLAG_FIXED_DEFAULT: u8 = 7;
pub const ROYUAN_FLAG_FIXED_SWAPPED: u8 = 8;
pub const ROYUAN_MAX_BRIGHTNESS: u8 = 4;
/// Minimum spacing between feature reports on ROYUAN control endpoints.
pub const ROYUAN_MIN_CMD_GAP: Duration = Duration::from_millis(20);
/// Screen Sync (`0x0E`, Mode 21) streams RAM-only RGB with zero renderer reset or flash write.
/// 50 ms (20 Hz ceiling) was verified live with 0 stalls across 160 consecutive frames.
pub const ROYUAN_MIN_STREAM_INTERVAL: Duration = Duration::from_millis(50);
pub const ROYUAN_DEADBAND_HUE: i16 = 2;
pub const ROYUAN_DEADBAND_SAT: i16 = 4;
/// Cooldown after an `os error 31` stall so the firmware can recover without spamming reads.
pub const ROYUAN_STALL_RECOVERY: Duration = Duration::from_secs(12);

/// Known ROYUAN / YC500 / YC3121 / Gen2 keyboard vendor IDs from open-source board lists.
/// Restricting to these VIDs avoids opening unrelated `0xFFFF:0x0002` vendor HID devices.
pub fn is_royuan_vid(vid: u16) -> bool {
    matches!(vid, 0x3151 | 0x38A9 | 0x39AB)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoyuanCandidate {
    pub vid: u16,
    pub pid: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub interface_number: i32,
    pub product_string: String,
    pub path: CString,
    pub transport: Transport,
}

impl RoyuanCandidate {
    pub fn display_name(&self) -> String {
        let trimmed = self.product_string.trim();
        if trimmed.is_empty() {
            "ROYUAN Keyboard".to_string()
        } else {
            trimmed.to_string()
        }
    }

    pub fn short_label(&self) -> String {
        format!("{} ({})", self.display_name(), self.transport.label())
    }
}

/// Enumerate ROYUAN vendor-command HID collections (`0xFFFF:0x0002`).
pub fn available_royuan_devices(api: &HidApi) -> Vec<RoyuanCandidate> {
    let mut out: Vec<RoyuanCandidate> = api
        .device_list()
        .filter(|d| {
            is_royuan_vid(d.vendor_id())
                && d.usage_page() == ROYUAN_USAGE_PAGE
                && d.usage() == ROYUAN_USAGE_CMD
        })
        .map(|d| {
            let product = d.product_string().unwrap_or("").to_string();
            let path_owned = d.path().to_owned();
            let path_str = path_owned.to_string_lossy();
            let transport = detect_transport(
                d.vendor_id(),
                d.product_id(),
                d.bus_type(),
                &path_str,
                &product,
            );
            RoyuanCandidate {
                vid: d.vendor_id(),
                pid: d.product_id(),
                usage_page: d.usage_page(),
                usage: d.usage(),
                interface_number: d.interface_number(),
                product_string: product,
                path: path_owned,
                transport,
            }
        })
        .collect();
    out.sort_by_key(|c| (std::cmp::Reverse(c.transport.rank()), c.vid, c.pid, c.interface_number));
    out
}

/// ROYUAN checksum formula: `0xFF - (sum & 0xFF)`.
#[inline]
pub fn royuan_checksum(bytes: &[u8]) -> u8 {
    let sum = bytes.iter().fold(0u32, |acc, &b| acc + b as u32);
    0xFFu8.wrapping_sub((sum & 0xFF) as u8)
}

pub fn build_identify_packet() -> [u8; ROYUAN_REPORT_LEN] {
    let mut pkt = [0u8; ROYUAN_REPORT_LEN];
    pkt[1] = ROYUAN_CMD_IDENTIFY; // payload[0]
    pkt[8] = royuan_checksum(&pkt[1..8]); // payload[7] (Bit7)
    pkt
}

pub fn build_get_ledparam_packet() -> [u8; ROYUAN_REPORT_LEN] {
    let mut pkt = [0u8; ROYUAN_REPORT_LEN];
    pkt[1] = ROYUAN_CMD_GET_LEDPARAM; // payload[0]
    pkt[8] = royuan_checksum(&pkt[1..8]); // payload[7] (Bit7)
    pkt
}

/// Build `SET_SCREEN_COLOR` (`0x0E`) 65-byte feature report with Bit7 checksum at payload byte 7.
/// Used with lighting **Mode 21** (`LightScreenColor` / `ScreenSync`) for real-time RAM-only RGB
/// streaming without restarting the LED renderer or writing flash memory.
pub fn build_screen_color_packet(r: u8, g: u8, b: u8) -> [u8; ROYUAN_REPORT_LEN] {
    let mut pkt = [0u8; ROYUAN_REPORT_LEN];
    pkt[1] = ROYUAN_CMD_SET_SCREEN_COLOR; // payload[0] = 0x0E
    pkt[2] = r; // payload[1]
    pkt[3] = g; // payload[2]
    pkt[4] = b; // payload[3]
    pkt[8] = royuan_checksum(&pkt[1..8]); // payload[7] (Bit7)
    pkt
}

/// Map UI brightness (`0..=9`) onto ROYUAN hardware range (`0..=4`).
pub fn scale_royuan_brightness(ui_level: u8) -> u8 {
    let l = ui_level.min(9) as u32;
    if l == 0 {
        return 0;
    }
    ((l * ROYUAN_MAX_BRIGHTNESS as u32 + 4) / 9).clamp(1, ROYUAN_MAX_BRIGHTNESS as u32) as u8
}

/// Build `SET_LEDPARAM` (0x07) 65-byte feature report with Bit8 checksum at payload byte 8.
/// Matches `sharkfin/docs/PROTOCOL.md`:
/// `[op, mode, speed, brightness, (option<<4)|flags, R, G, B, ck8]`
pub fn build_set_ledparam_packet(
    mode: u8,
    speed: u8,
    brightness: u8,
    flags: u8,
    r: u8,
    g: u8,
    b: u8,
) -> [u8; ROYUAN_REPORT_LEN] {
    // Pure white transmits as 0xFAFAFA per ROYUAN firmware quirk.
    let (r, g, b) = if r == 0xFF && g == 0xFF && b == 0xFF {
        (0xFA, 0xFA, 0xFA)
    } else {
        (r, g, b)
    };
    let mut pkt = [0u8; ROYUAN_REPORT_LEN];
    // pkt[0] = report ID 0x00; payload starts at pkt[1].
    pkt[1] = ROYUAN_CMD_SET_LEDPARAM; // payload[0]
    pkt[2] = mode.min(31); // guard against out-of-range mode on yc500 firmware
    pkt[3] = speed; // payload[2]
    pkt[4] = brightness.min(7); // payload[3]
    pkt[5] = flags & 0x0F; // payload[4]
    pkt[6] = r; // payload[5]
    pkt[7] = g; // payload[6]
    pkt[8] = b; // payload[7]
    pkt[9] = royuan_checksum(&pkt[1..9]); // payload[8] (Bit8)
    pkt
}

/// Return payload slice stripped of optional leading report ID `0x00`.
fn strip_report_id(buf: &[u8]) -> &[u8] {
    if buf.len() >= 65 && buf[0] == 0x00 {
        &buf[1..]
    } else {
        buf
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoyuanReadback {
    pub device_id: u32,
    pub mode: u8,
    pub speed: u8,
    pub brightness: u8,
    pub flags: u8,
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl RoyuanReadback {
    pub fn hs_255(&self) -> (u8, u8) {
        let (h, s) = rgb_to_hs_255(
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
        );
        (h.round().clamp(0.0, 255.0) as u8, s.round().clamp(0.0, 255.0) as u8)
    }
}

pub fn parse_identify_reply(raw: &[u8]) -> Option<u32> {
    let p = strip_report_id(raw);
    if p.len() < 5 || p[0] != ROYUAN_CMD_IDENTIFY {
        return None;
    }
    // Reject ADX-style error replies (`byte 3 == 0xFF`).
    if p[3] == 0xFF && p[1] == 0x00 && p[2] == 0x00 {
        return None;
    }
    let id = u32::from_le_bytes([p[1], p[2], p[3], p[4]]);
    if id == 0 {
        return None;
    }
    Some(id)
}

pub fn parse_ledparam_reply(raw: &[u8]) -> Option<(u8, u8, u8, u8, u8, u8, u8)> {
    let p = strip_report_id(raw);
    if p.len() < 8 || p[0] != ROYUAN_CMD_GET_LEDPARAM {
        return None;
    }
    Some((p[1], p[2], p[3], p[4] & 0x0F, p[5], p[6], p[7]))
}

pub struct RoyuanHidSink {
    candidate: RoyuanCandidate,
    device: HidDevice,
    brightness: u8,
    fixed_flag: u8,
    in_screen_sync: bool,
    last_report_at: Option<Instant>,
}

impl RoyuanHidSink {
    pub fn open_candidate(api: &HidApi, candidate: &RoyuanCandidate) -> Result<Self, String> {
        let device = api.open_path(&candidate.path).map_err(|e| {
            format!(
                "failed to open {} ({:04x}:{:04x}): {e}",
                candidate.short_label(),
                candidate.vid,
                candidate.pid
            )
        })?;
        Ok(Self {
            candidate: candidate.clone(),
            device,
            brightness: 9,
            fixed_flag: ROYUAN_FLAG_FIXED_DEFAULT,
            in_screen_sync: false,
            last_report_at: None,
        })
    }

    fn wait_cmd_gap(&mut self) {
        if let Some(prev) = self.last_report_at {
            let elapsed = prev.elapsed();
            if elapsed < ROYUAN_MIN_CMD_GAP {
                thread::sleep(ROYUAN_MIN_CMD_GAP - elapsed);
            }
        }
        self.last_report_at = Some(Instant::now());
    }

    pub fn candidate(&self) -> &RoyuanCandidate {
        &self.candidate
    }

    pub fn set_fixed_flag(&mut self, swapped: bool) {
        self.fixed_flag = if swapped {
            ROYUAN_FLAG_FIXED_SWAPPED
        } else {
            ROYUAN_FLAG_FIXED_DEFAULT
        };
    }

    fn exchange_feature(&mut self, req: &[u8; ROYUAN_REPORT_LEN]) -> Result<[u8; ROYUAN_REPORT_LEN], String> {
        self.wait_cmd_gap();
        self.device
            .send_feature_report(req)
            .map_err(|e| format!("ROYUAN feature send failed: {e}"))?;
        thread::sleep(Duration::from_millis(40));
        let mut resp = [0u8; ROYUAN_REPORT_LEN];
        resp[0] = 0x00;
        let n = self
            .device
            .get_feature_report(&mut resp)
            .map_err(|e| format!("ROYUAN feature read failed: {e}"))?;
        self.last_report_at = Some(Instant::now());
        if n < 8 {
            return Err(format!("incomplete ROYUAN feature reply ({n}B)"));
        }
        Ok(resp)
    }

    /// Read-only device identification (`0x8F`) and LED parameter readback (`0x87`).
    /// Never modifies keyboard lighting or flash memory.
    pub fn read_device_state(&mut self) -> Result<RoyuanReadback, String> {
        let id_raw = self.exchange_feature(&build_identify_packet())?;
        let device_id = parse_identify_reply(&id_raw)
            .ok_or_else(|| "invalid ROYUAN identify (0x8F) reply".to_string())?;

        let led_raw = self.exchange_feature(&build_get_ledparam_packet())?;
        let (mode, speed, brightness, flags, r, g, b) = parse_ledparam_reply(&led_raw)
            .ok_or_else(|| "invalid ROYUAN GET_LEDPARAM (0x87) reply".to_string())?;

        Ok(RoyuanReadback {
            device_id,
            mode,
            speed,
            brightness,
            flags,
            r,
            g,
            b,
        })
    }

    /// Switch keyboard into Mode 21 (`LightScreenColor` / `ScreenSync`).
    /// Uses `self.fixed_flag` (`7` on YUNZII/most boards, `8` on swapped Akko/MonsGeek boards)
    /// because `flags = 0` maps to preset color 0 (red) and suppresses `0x0E` updates on yc500.
    /// Hardware brightness stays at `ROYUAN_MAX_BRIGHTNESS` (4) so smooth RGB scaling happens in `0x0E`.
    pub fn enter_screen_sync_mode(&mut self) -> Result<(), String> {
        self.wait_cmd_gap();
        let pkt = build_set_ledparam_packet(
            ROYUAN_MODE_SCREEN_SYNC,
            ROYUAN_SAFE_SPEED,
            ROYUAN_MAX_BRIGHTNESS,
            self.fixed_flag,
            8,
            8,
            8,
        );
        self.device
            .send_feature_report(&pkt)
            .map_err(|e| format!("ROYUAN enter ScreenSync (mode 21) failed: {e}"))?;
        self.in_screen_sync = true;
        self.last_report_at = Some(Instant::now());
        thread::sleep(Duration::from_millis(150));
        Ok(())
    }

    /// Stream one live RAM-only RGB frame via `SET_SCREEN_COLOR` (`0x0E`).
    /// Brightness is applied in RGB space so `SET_LEDPARAM` (`0x07`) never re-fires during playback.
    pub fn write_screen_color(&mut self, r: u8, g: u8, b: u8) -> Result<(), String> {
        if !self.in_screen_sync {
            self.enter_screen_sync_mode()?;
        }
        self.wait_cmd_gap();
        let pkt = build_screen_color_packet(r, g, b);
        self.device
            .send_feature_report(&pkt)
            .map_err(|e| format!("ROYUAN SET_SCREEN_COLOR (0x0E) failed: {e}"))?;
        self.last_report_at = Some(Instant::now());
        Ok(())
    }

    pub fn write_static_rgb(&mut self, r: u8, g: u8, b: u8) -> Result<(), String> {
        self.wait_cmd_gap();
        // Avoid sending pure black (< 0x080808) which behaves unexpectedly on some yc500 boards.
        let (r, g, b) = if r < 8 && g < 8 && b < 8 {
            (8, 8, 8)
        } else {
            (r, g, b)
        };
        let pkt = build_set_ledparam_packet(
            ROYUAN_MODE_STATIC,
            ROYUAN_SAFE_SPEED,
            scale_royuan_brightness(self.brightness),
            self.fixed_flag,
            r,
            g,
            b,
        );
        self.device
            .send_feature_report(&pkt)
            .map_err(|e| format!("ROYUAN SET_LEDPARAM failed: {e}"))?;
        self.in_screen_sync = false;
        self.last_report_at = Some(Instant::now());
        Ok(())
    }
}

/// Convert VIA HSV `(hue, sat)` in `0..=255` and UI brightness (`0..=9`) into linear-light
/// RGB bytes suitable for PWM SMD LEDs via `SET_SCREEN_COLOR` (`0x0E`).
///
/// Monitor swatches are sRGB (gamma ~2.2), whereas keyboard PWM LEDs are linear. Sending raw
/// sRGB lifts the lower channels (white floor) and makes mid-saturated tones look washed out.
pub fn hs_to_royuan_linear_rgb(hue: u8, sat: u8, ui_brightness: u8) -> (u8, u8, u8) {
    let bri = ui_brightness.min(9);
    if bri == 0 {
        return (0, 0, 0);
    }
    let (sr, sg, sb) = hs_to_rgb_u8(hue, sat);
    let scale = (bri as f32) / 9.0;
    let rs = (srgb_u8_to_linear(sr) * scale * 255.0).round().clamp(0.0, 255.0) as u8;
    let gs = (srgb_u8_to_linear(sg) * scale * 255.0).round().clamp(0.0, 255.0) as u8;
    let bs = (srgb_u8_to_linear(sb) * scale * 255.0).round().clamp(0.0, 255.0) as u8;
    // Pure white transmits as 0xFAFAFA per ROYUAN firmware quirk.
    if rs == 0xFF && gs == 0xFF && bs == 0xFF {
        (0xFA, 0xFA, 0xFA)
    } else {
        (rs, gs, bs)
    }
}

impl KeyboardSink for RoyuanHidSink {
    fn transport(&self) -> Transport {
        self.candidate.transport
    }

    fn set_static_mode(&mut self) -> Result<(), String> {
        self.enter_screen_sync_mode()
    }

    fn set_brightness(&mut self, level: u8) -> Result<(), String> {
        // Store locally and scale RGB in `set_color` so brightness changes never trigger
        // a renderer-resetting `SET_LEDPARAM` (0x07) blink!
        self.brightness = level.min(9);
        Ok(())
    }

    fn set_color(&mut self, hue: u8, sat: u8) -> Result<(), String> {
        let (rs, gs, bs) = hs_to_royuan_linear_rgb(hue, sat, self.brightness);
        self.write_screen_color(rs, gs, bs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_matches_royuan_bit7_and_bit8() {
        let id = build_identify_packet();
        assert_eq!(id[1], ROYUAN_CMD_IDENTIFY);
        assert_eq!(id[8], 0xFF - 0x8F);

        let led = build_set_ledparam_packet(1, 3, 4, 7, 0x10, 0x20, 0x30);
        let sum: u32 = led[1..9].iter().map(|&b| b as u32).sum();
        assert_eq!(led[9], 0xFFu8.wrapping_sub((sum & 0xFF) as u8));
    }

    #[test]
    fn screen_color_packet_uses_opcode_0e_and_bit7_checksum() {
        let pkt = build_screen_color_packet(0x11, 0x22, 0x33);
        assert_eq!(pkt[0], 0x00);
        assert_eq!(pkt[1], ROYUAN_CMD_SET_SCREEN_COLOR);
        assert_eq!(&pkt[2..5], &[0x11, 0x22, 0x33]);
        let sum: u32 = pkt[1..8].iter().map(|&b| b as u32).sum();
        assert_eq!(pkt[8], 0xFFu8.wrapping_sub((sum & 0xFF) as u8));
        assert_eq!(pkt[9], 0);
    }

    #[test]
    fn pure_white_clamps_to_fafafa() {
        let pkt = build_set_ledparam_packet(1, 3, 4, 7, 255, 255, 255);
        assert_eq!(&pkt[6..9], &[0xFA, 0xFA, 0xFA]);
    }

    #[test]
    fn brightness_scales_0_to_9_into_0_to_4() {
        assert_eq!(scale_royuan_brightness(0), 0);
        assert_eq!(scale_royuan_brightness(5), 2);
        assert_eq!(scale_royuan_brightness(9), 4);
    }

    #[test]
    fn linear_rgb_preserves_primaries_and_matches_swatch_saturation() {
        assert_eq!(hs_to_royuan_linear_rgb(0, 255, 9), (255, 0, 0));
        assert_eq!(hs_to_royuan_linear_rgb(0, 255, 0), (0, 0, 0));
        assert_eq!(hs_to_royuan_linear_rgb(0, 0, 9), (250, 250, 250));

        // Mid-saturated orange must drop its sRGB white-floor significantly for PWM LEDs.
        let (sr, sg, sb) = hs_to_rgb_u8(22, 180);
        let (lr, lg, lb) = hs_to_royuan_linear_rgb(22, 180, 9);
        assert_eq!(lr, sr);
        assert!(lg < sg && lb < sb, "expected lower white mix: linear=({lr},{lg},{lb}) srgb=({sr},{sg},{sb})");
    }

    #[test]
    fn parsers_validate_headers_and_reject_adx_errors() {
        let mut bad = [0u8; 65];
        bad[1] = 0x8F;
        bad[4] = 0xFF;
        assert_eq!(parse_identify_reply(&bad), None);

        let mut ok_id = [0u8; 65];
        ok_id[1] = 0x8F;
        ok_id[2..6].copy_from_slice(&1882u32.to_le_bytes());
        assert_eq!(parse_identify_reply(&ok_id), Some(1882));

        let mut ok_led = [0u8; 65];
        ok_led[1..9].copy_from_slice(&[0x87, 1, 3, 4, 7, 0, 200, 200]);
        assert_eq!(parse_ledparam_reply(&ok_led), Some((1, 3, 4, 7, 0, 200, 200)));
    }
}
