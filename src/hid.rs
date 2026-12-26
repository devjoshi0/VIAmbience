use hidapi::{BusType, HidApi, HidDevice};
use std::ffi::CString;
use std::time::{Duration, Instant};

use crate::color::srgb_u8_to_linear;
use crate::config::{Config, ProbeMode, ViaProfile};

pub const VIA_USAGE_PAGE: u16 = 0xFF60;
pub const VIA_USAGE: u16 = 0x61;

pub const VIA_REPORT_LEN: usize = 33; // 1 byte report ID (0x00) + 32 byte payload
pub const VIA_CMD_CUSTOM_SET_VALUE: u8 = 0x07;
pub const VIA_CMD_CUSTOM_GET_VALUE: u8 = 0x08;
pub const VIA_CMD_CUSTOM_SAVE: u8 = 0x09;
pub const VIA_CHANNEL_RGBLIGHT: u8 = 0x02;
pub const VIA_CHANNEL_RGB_MATRIX: u8 = 0x03;

pub const VIA_ID_BRIGHTNESS: u8 = 0x01;
pub const VIA_ID_EFFECT: u8 = 0x02;
pub const VIA_ID_COLOR: u8 = 0x04;
pub const VIA_LIGHT_MODE_STATIC: u8 = 0x06;

pub const USB_MAX_HZ: u32 = 10;
pub const WIRELESS_24G_MAX_HZ: u32 = 3;
pub const BLUETOOTH_MAX_HZ: u32 = 2;
pub const OPENRGB_MAX_HZ: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Usb,
    Wireless24g,
    Bluetooth,
    OpenRgb,
}

impl Transport {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Usb => "USB",
            Self::Wireless24g => "2.4G",
            Self::Bluetooth => "Bluetooth",
            Self::OpenRgb => "OpenRGB",
        }
    }

    pub fn max_hz(&self) -> u32 {
        match self {
            Self::Usb => USB_MAX_HZ,
            Self::Wireless24g => WIRELESS_24G_MAX_HZ,
            Self::Bluetooth => BLUETOOTH_MAX_HZ,
            Self::OpenRgb => OPENRGB_MAX_HZ,
        }
    }

    pub fn rank(&self) -> u8 {
        match self {
            Self::Usb => 3,
            Self::OpenRgb => 2,
            Self::Wireless24g => 1,
            Self::Bluetooth => 0,
        }
    }

    pub fn min_send_interval(&self) -> Duration {
        Duration::from_secs_f64(1.0 / self.max_hz() as f64)
    }

    pub fn cinema_min_interval(&self) -> Duration {
        match self {
            Self::Usb | Self::OpenRgb => self.min_send_interval(),
            Self::Wireless24g => Duration::from_millis(160),
            Self::Bluetooth => Duration::from_millis(350),
        }
    }

    pub fn query_timeout_ms(&self) -> i32 {
        match self {
            Self::Bluetooth => 750,
            Self::Usb | Self::Wireless24g | Self::OpenRgb => 400,
        }
    }

    pub fn query_attempts(&self) -> u8 {
        match self {
            Self::Bluetooth => 3,
            Self::Usb | Self::Wireless24g | Self::OpenRgb => 2,
        }
    }
}

/// Infer wired USB, 2.4 GHz dongle, or Bluetooth transport for any VIA-compatible keyboard.
/// Checks `hidapi::BusType`, Windows Bluetooth HID path GUIDs (Classic `0x1124` / BLE HOGP `0x1812`),
/// known dual-mode dongle PIDs, and product-string hints.
pub fn detect_transport(
    vid: u16,
    pid: u16,
    bus_type: BusType,
    path: &str,
    product_string: &str,
) -> Transport {
    if matches!(bus_type, BusType::Bluetooth) {
        return Transport::Bluetooth;
    }
    let path_lower = path.to_ascii_lowercase();
    for marker in [
        "{00001812-", // Bluetooth LE HOGP
        "{00001124-", // Bluetooth Classic HID
        "bthle",
        "bthenum",
    ] {
        if path_lower.contains(marker) {
            return Transport::Bluetooth;
        }
    }
    let lower = product_string.to_ascii_lowercase();
    for needle in ["bluetooth", " bt", "-bt", "(bt", " ble"] {
        if lower.contains(needle) {
            return Transport::Bluetooth;
        }
    }

    // Known Telink/EVision dual-mode dongle PID (e.g. Elecfox/MonsGeek/Akko 2.4G receivers).
    if vid == 0x320F && pid == 0x5088 {
        return Transport::Wireless24g;
    }
    if vid == 0x320F && pid == 0x5055 {
        return Transport::Usb;
    }
    for needle in ["2.4g", "2.4 g", "2.4ghz", "wireless", "dongle", "receiver", " rf"] {
        if lower.contains(needle) {
            return Transport::Wireless24g;
        }
    }
    Transport::Usb
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HidCandidate {
    pub vid: u16,
    pub pid: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub interface_number: i32,
    pub product_string: String,
    pub path: CString,
    pub transport: Transport,
}

impl HidCandidate {
    pub fn is_via_raw_hid(&self) -> bool {
        self.usage_page == VIA_USAGE_PAGE && self.usage == VIA_USAGE
    }

    pub fn display_name(&self) -> String {
        let trimmed = self.product_string.trim();
        if trimmed.is_empty() {
            "VIA Keyboard".to_string()
        } else {
            trimmed.to_string()
        }
    }

    pub fn short_label(&self) -> String {
        format!("{} ({})", self.display_name(), self.transport.label())
    }
}

/// Shared HID enumeration helper used by both `VIAmbience` and `viambience-probe`.
/// When `include_all` is false, returns all VIA Raw HID interfaces (`0xFF60:0x61`) across any vendor.
pub fn list_hid_devices(api: &HidApi, include_all: bool) -> Vec<HidCandidate> {
    api.device_list()
        .filter(|d| include_all || (d.usage_page() == VIA_USAGE_PAGE && d.usage() == VIA_USAGE))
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
            HidCandidate {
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
        .collect()
}

pub fn available_via_devices(api: &HidApi) -> Vec<HidCandidate> {
    let mut list = list_hid_devices(api, false);
    list.sort_by_key(|c| {
        (
            std::cmp::Reverse(c.transport.rank()),
            c.vid,
            c.pid,
            c.interface_number,
        )
    });
    list
}

/// Deterministic device-selection precedence across all connected VIA-compatible keyboards:
/// 1. Prefer any device verified `ram_only` over `unverified` or `flash_write`.
/// 2. Prefer `flash_write` when `allow_flash_safe_mode` is enabled over `unverified`.
/// 3. Prefer USB > 2.4G > Bluetooth when gate status ties.
/// 4. Break remaining ties deterministically by `(vid, pid, interface_number)`.
pub fn select_preferred_device(
    available: &[HidCandidate],
    config: &Config,
) -> Option<(HidCandidate, ProbeMode)> {
    let mut best: Option<(HidCandidate, ProbeMode, (u8, u8, u16, u16, i32))> = None;
    for c in available {
        let mode = config.probe_mode(c.vid, c.pid);
        let mode_rank = match mode {
            ProbeMode::RamOnly => 2u8,
            ProbeMode::FlashWrite if config.allow_flash_safe_mode => 1u8,
            _ => 0u8,
        };
        let key = (
            mode_rank,
            c.transport.rank(),
            u16::MAX - c.vid,
            u16::MAX - c.pid,
            i32::MAX - c.interface_number,
        );
        let replace = match &best {
            None => true,
            Some((_, _, best_key)) => key > *best_key,
        };
        if replace {
            best = Some((c.clone(), mode, key));
        }
    }
    best.map(|(c, m, _)| (c, m))
}

/// Build a 33-byte VIA v3 `id_custom_set_value` packet (never emits `id_custom_save` 0x09).
pub fn build_set_effect_packet_for(channel_id: u8, effect_id: u8) -> [u8; VIA_REPORT_LEN] {
    let mut buf = [0u8; VIA_REPORT_LEN];
    buf[1] = VIA_CMD_CUSTOM_SET_VALUE;
    buf[2] = channel_id;
    buf[3] = VIA_ID_EFFECT;
    buf[4] = effect_id;
    buf
}

pub fn build_set_effect_packet(effect_id: u8) -> [u8; VIA_REPORT_LEN] {
    build_set_effect_packet_for(VIA_CHANNEL_RGB_MATRIX, effect_id)
}

pub fn build_set_brightness_packet_for(
    channel_id: u8,
    raw_level: u8,
    max_brightness: u8,
) -> [u8; VIA_REPORT_LEN] {
    let mut buf = [0u8; VIA_REPORT_LEN];
    buf[1] = VIA_CMD_CUSTOM_SET_VALUE;
    buf[2] = channel_id;
    buf[3] = VIA_ID_BRIGHTNESS;
    buf[4] = raw_level.min(max_brightness);
    buf
}

pub fn build_set_brightness_packet(level: u8) -> [u8; VIA_REPORT_LEN] {
    build_set_brightness_packet_for(VIA_CHANNEL_RGB_MATRIX, level, 9)
}

pub fn build_set_color_packet_for(channel_id: u8, hue: u8, sat: u8) -> [u8; VIA_REPORT_LEN] {
    let mut buf = [0u8; VIA_REPORT_LEN];
    buf[1] = VIA_CMD_CUSTOM_SET_VALUE;
    buf[2] = channel_id;
    buf[3] = VIA_ID_COLOR;
    buf[4] = hue;
    buf[5] = sat;
    buf
}

pub fn build_set_color_packet(hue: u8, sat: u8) -> [u8; VIA_REPORT_LEN] {
    build_set_color_packet_for(VIA_CHANNEL_RGB_MATRIX, hue, sat)
}

pub fn build_get_value_packet_for(channel_id: u8, value_id: u8) -> [u8; VIA_REPORT_LEN] {
    let mut buf = [0u8; VIA_REPORT_LEN];
    buf[1] = VIA_CMD_CUSTOM_GET_VALUE;
    buf[2] = channel_id;
    buf[3] = value_id;
    buf
}

pub fn build_get_value_packet(value_id: u8) -> [u8; VIA_REPORT_LEN] {
    build_get_value_packet_for(VIA_CHANNEL_RGB_MATRIX, value_id)
}

/// Parse a VIA `id_custom_get_value` (0x08) response packet and return the payload bytes
/// immediately following `[0x08, expected_channel_id, expected_value_id]`.
/// Supports both unprefixed 32-byte Windows HID replies and report-ID-prefixed 33-byte replies.
pub fn parse_via_get_response_for(
    resp: &[u8],
    expected_channel_id: u8,
    expected_value_id: u8,
) -> Option<&[u8]> {
    if resp.len() >= 4
        && resp[0] == VIA_CMD_CUSTOM_GET_VALUE
        && resp[1] == expected_channel_id
        && resp[2] == expected_value_id
    {
        return Some(&resp[3..]);
    }
    if resp.len() >= 5
        && resp[0] == 0x00
        && resp[1] == VIA_CMD_CUSTOM_GET_VALUE
        && resp[2] == expected_channel_id
        && resp[3] == expected_value_id
    {
        return Some(&resp[4..]);
    }
    None
}

pub fn parse_via_get_response(resp: &[u8], expected_value_id: u8) -> Option<&[u8]> {
    parse_via_get_response_for(resp, VIA_CHANNEL_RGB_MATRIX, expected_value_id)
}

/// Convert sRGB-space HSV saturation (`0..=255`) into linear-light HSV saturation so raw VIA
/// keyboards (which drive PWM LEDs linearly) match the preview swatch instead of looking washed out.
#[inline]
pub fn srgb_sat_to_linear(sat: u8) -> u8 {
    let min_srgb = 255u8.saturating_sub(sat);
    let min_lin = srgb_u8_to_linear(min_srgb);
    ((1.0 - min_lin) * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Swappable sink trait so alternative RAM-only vendor protocols can replace VIA Raw HID cleanly.
pub trait KeyboardSink {
    fn transport(&self) -> Transport;
    fn set_static_mode(&mut self) -> Result<(), String>;
    fn set_brightness(&mut self, level: u8) -> Result<(), String>;
    fn set_color(&mut self, hue: u8, sat: u8) -> Result<(), String>;

    fn sync_on_connect(&mut self, brightness: u8, hue: u8, sat: u8) -> Result<(), String> {
        let gap = match self.transport() {
            Transport::Wireless24g => Duration::from_millis(60),
            Transport::Bluetooth => Duration::from_millis(100),
            Transport::Usb | Transport::OpenRgb => Duration::ZERO,
        };
        self.set_static_mode()?;
        if !gap.is_zero() {
            std::thread::sleep(gap);
        }
        self.set_brightness(brightness)?;
        if sat > 0 {
            if !gap.is_zero() {
                std::thread::sleep(gap);
            }
            self.set_color(hue, sat)?;
        }
        Ok(())
    }
}

pub struct ViaHidSink {
    candidate: HidCandidate,
    profile: ViaProfile,
    device: HidDevice,
}

impl ViaHidSink {
    pub fn open_candidate(api: &HidApi, candidate: &HidCandidate) -> Result<Self, String> {
        let profile = if candidate.vid == 0x320F {
            ViaProfile::telink_discrete()
        } else {
            ViaProfile::qmk_rgb_matrix()
        };
        Self::open_with_profile(api, candidate, profile)
    }

    pub fn open_with_profile(
        api: &HidApi,
        candidate: &HidCandidate,
        profile: ViaProfile,
    ) -> Result<Self, String> {
        let device = api.open_path(&candidate.path).map_err(|e| {
            format!(
                "failed to open {} ({:04x}:{:04x}) HID path: {e}",
                candidate.short_label(),
                candidate.vid,
                candidate.pid
            )
        })?;
        Ok(Self {
            candidate: candidate.clone(),
            profile: profile.sanitized(),
            device,
        })
    }

    pub fn candidate(&self) -> &HidCandidate {
        &self.candidate
    }

    pub fn profile(&self) -> ViaProfile {
        self.profile
    }

    pub fn set_profile(&mut self, profile: ViaProfile) {
        self.profile = profile.sanitized();
    }

    pub fn write_packet(&self, pkt: &[u8; VIA_REPORT_LEN]) -> Result<(), String> {
        if pkt[1] == VIA_CMD_CUSTOM_SAVE {
            return Err("id_custom_save (0x09) is forbidden in runtime packets".to_string());
        }
        self.device
            .write(pkt)
            .map(|_| ())
            .map_err(|e| format!("HID write failed: {e}"))
    }

    /// Query one VIA RGB value on an explicit channel with echo validation and wake-up retry.
    pub fn query_value_for(
        &self,
        channel_id: u8,
        value_id: u8,
        timeout_ms: i32,
    ) -> Result<Vec<u8>, String> {
        let req = build_get_value_packet_for(channel_id, value_id);
        let timeout_ms = timeout_ms.max(self.candidate.transport.query_timeout_ms());
        let attempts = self.candidate.transport.query_attempts();
        let mut last_err = String::from("no VIA reply (timeout)");

        for _attempt in 0..attempts {
            self.write_packet(&req)?;
            let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
            let mut resp = [0u8; 64];

            for _ in 0..8 {
                if Instant::now() >= deadline {
                    break;
                }
                let n = self
                    .device
                    .read_timeout(&mut resp, timeout_ms)
                    .map_err(|e| format!("HID read failed: {e}"))?;
                if n == 0 {
                    break;
                }
                if parse_via_get_response_for(&resp[..n], channel_id, value_id).is_some() {
                    return Ok(resp[..n].to_vec());
                }
                last_err = format!(
                    "unexpected VIA header ({}B: {:02X} {:02X} {:02X})",
                    n,
                    resp.first().copied().unwrap_or(0),
                    resp.get(1).copied().unwrap_or(0),
                    resp.get(2).copied().unwrap_or(0)
                );
            }
        }

        Err(last_err)
    }

    pub fn query_value(&self, value_id: u8, timeout_ms: i32) -> Result<Vec<u8>, String> {
        self.query_value_for(self.profile.channel_id, value_id, timeout_ms)
    }

    fn read_on_channel(&self, channel_id: u8) -> Result<DeviceReadback, String> {
        let timeout_ms = self.candidate.transport.query_timeout_ms();
        let bri_resp = self.query_value_for(channel_id, VIA_ID_BRIGHTNESS, timeout_ms)?;
        let eff_resp = self.query_value_for(channel_id, VIA_ID_EFFECT, timeout_ms)?;
        let col_resp = self.query_value_for(channel_id, VIA_ID_COLOR, timeout_ms)?;

        let bri_data = parse_via_get_response_for(&bri_resp, channel_id, VIA_ID_BRIGHTNESS)
            .ok_or_else(|| "invalid VIA brightness reply".to_string())?;
        let eff_data = parse_via_get_response_for(&eff_resp, channel_id, VIA_ID_EFFECT)
            .ok_or_else(|| "invalid VIA effect reply".to_string())?;
        let col_data = parse_via_get_response_for(&col_resp, channel_id, VIA_ID_COLOR)
            .ok_or_else(|| "invalid VIA color reply".to_string())?;

        if bri_data.is_empty() || eff_data.is_empty() || col_data.len() < 2 {
            return Err("incomplete VIA 0x08 payload".to_string());
        }

        Ok(DeviceReadback {
            vid: self.candidate.vid,
            pid: self.candidate.pid,
            name: self.candidate.display_name(),
            transport: self.candidate.transport,
            channel_id,
            brightness: bri_data[0],
            effect: eff_data[0],
            hue: col_data[0],
            sat: col_data[1],
        })
    }

    /// Read-only connection check (0x08 GET only, zero writes to lighting state).
    pub fn read_device_state(&self) -> Result<DeviceReadback, String> {
        self.read_on_channel(self.profile.channel_id)
    }

    /// Auto-detect lighting channel (RGB Matrix Ch3 -> RGBLight Ch2) and QMK 0-255 brightness scale.
    pub fn read_device_state_auto(&mut self) -> Result<(DeviceReadback, ViaProfile), String> {
        let primary = self.profile.channel_id;
        let rb = match self.read_on_channel(primary) {
            Ok(rb) => rb,
            Err(first_err) => {
                if primary == VIA_CHANNEL_RGB_MATRIX {
                    match self.read_on_channel(VIA_CHANNEL_RGBLIGHT) {
                        Ok(rb2) => rb2,
                        Err(_) => return Err(first_err),
                    }
                } else {
                    return Err(first_err);
                }
            }
        };

        let mut detected = self.profile;
        if rb.channel_id != detected.channel_id {
            detected.channel_id = rb.channel_id;
            detected.static_effect_id = 1;
            detected.max_brightness = 255;
        }
        if rb.brightness > 9 {
            detected.max_brightness = 255;
        }
        self.profile = detected;
        Ok((rb, detected))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceReadback {
    pub vid: u16,
    pub pid: u16,
    pub name: String,
    pub transport: Transport,
    pub channel_id: u8,
    pub brightness: u8,
    pub effect: u8,
    pub hue: u8,
    pub sat: u8,
}

impl KeyboardSink for ViaHidSink {
    fn transport(&self) -> Transport {
        self.candidate.transport
    }

    fn set_static_mode(&mut self) -> Result<(), String> {
        self.write_packet(&build_set_effect_packet_for(
            self.profile.channel_id,
            self.profile.static_effect_id,
        ))
    }

    fn set_brightness(&mut self, level: u8) -> Result<(), String> {
        let hw = self.profile.scale_brightness(level);
        self.write_packet(&build_set_brightness_packet_for(
            self.profile.channel_id,
            hw,
            self.profile.max_brightness,
        ))
    }

    fn set_color(&mut self, hue: u8, sat: u8) -> Result<(), String> {
        let lin_sat = srgb_sat_to_linear(sat);
        self.write_packet(&build_set_color_packet_for(
            self.profile.channel_id,
            hue,
            lin_sat,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProbeRecord;

    fn fake_candidate(vid: u16, pid: u16, product: &str, transport: Transport) -> HidCandidate {
        HidCandidate {
            vid,
            pid,
            usage_page: VIA_USAGE_PAGE,
            usage: VIA_USAGE,
            interface_number: 1,
            product_string: product.to_string(),
            path: CString::new(format!("path_{vid:04x}_{pid:04x}")).unwrap(),
            transport,
        }
    }

    #[test]
    fn srgb_sat_to_linear_preserves_extremes_and_lifts_midtones() {
        assert_eq!(srgb_sat_to_linear(0), 0);
        assert_eq!(srgb_sat_to_linear(255), 255);
        let mid = srgb_sat_to_linear(70);
        assert!(mid > 115 && mid < 150, "expected linear lift for S=70, got {mid}");
    }

    #[test]
    fn packets_never_emit_custom_save_and_clamp_brightness() {
        let eff = build_set_effect_packet(VIA_LIGHT_MODE_STATIC);
        assert_eq!(&eff[..5], &[0x00, 0x07, 0x03, 0x02, 0x06]);
        let bri = build_set_brightness_packet(25);
        assert_eq!(&bri[..5], &[0x00, 0x07, 0x03, 0x01, 9]);
        let col = build_set_color_packet(128, 220);
        assert_eq!(&col[..6], &[0x00, 0x07, 0x03, 0x04, 128, 220]);
        let get = build_get_value_packet(VIA_ID_COLOR);
        assert_eq!(&get[..4], &[0x00, 0x08, 0x03, 0x04]);
    }

    #[test]
    fn parse_via_get_response_handles_unprefixed_and_prefixed_reports() {
        let unprefixed = [0x08, 0x03, VIA_ID_COLOR, 128, 240, 0];
        assert_eq!(
            parse_via_get_response(&unprefixed, VIA_ID_COLOR),
            Some(&[128u8, 240, 0][..])
        );
        let prefixed = [0x00, 0x08, 0x03, VIA_ID_BRIGHTNESS, 7, 0];
        assert_eq!(
            parse_via_get_response(&prefixed, VIA_ID_BRIGHTNESS),
            Some(&[7u8, 0][..])
        );
        assert_eq!(parse_via_get_response(&unprefixed, VIA_ID_EFFECT), None);
        assert_eq!(parse_via_get_response(&[0x08, 0x03], VIA_ID_EFFECT), None);
    }

    #[test]
    fn detect_transport_identifies_usb_24g_and_bluetooth() {
        assert_eq!(
            detect_transport(0x320F, 0x5088, BusType::Usb, r"\\?\HID#VID_320F&PID_5088", "Keyboard"),
            Transport::Wireless24g
        );
        assert_eq!(
            detect_transport(0x320F, 0x5055, BusType::Usb, r"\\?\HID#VID_320F&PID_5055", "Keyboard"),
            Transport::Usb
        );
        assert_eq!(
            detect_transport(
                0x3434,
                0xD028,
                BusType::Usb,
                r"\\?\HID#VID_3434&PID_D028",
                "Keychron Link 2.4GHz"
            ),
            Transport::Wireless24g
        );
        assert_eq!(
            detect_transport(
                0x3434,
                0x0100,
                BusType::Bluetooth,
                r"\\?\HID#VID_3434&PID_0100",
                "Keychron Q1 Pro"
            ),
            Transport::Bluetooth
        );
        assert_eq!(
            detect_transport(
                0x3434,
                0x0100,
                BusType::Unknown,
                r"\\?\HID#{00001812-0000-1000-8000-00805f9b34fb}_Dev_VID&023434_PID&0100",
                "Keychron Q1 Pro"
            ),
            Transport::Bluetooth
        );
        assert_eq!(
            detect_transport(
                0x05AC,
                0x030D,
                BusType::Unknown,
                r"\\?\HID#{00001124-0000-1000-8000-00805f9b34fb}_VID&000205ac_PID&030d",
                ""
            ),
            Transport::Bluetooth
        );
        assert_eq!(
            detect_transport(0x3434, 0x0100, BusType::Usb, r"\\?\HID#VID_3434&PID_0100", "Keychron Q1 Pro"),
            Transport::Usb
        );
    }

    #[test]
    fn tri_mode_selection_prefers_ram_only_then_usb_over_24g_over_bluetooth() {
        let usb = fake_candidate(0x1234, 0x0001, "Board USB", Transport::Usb);
        let w24 = fake_candidate(0x1234, 0x0002, "Board 2.4G", Transport::Wireless24g);
        let bt = fake_candidate(0x1234, 0x0003, "Board BT", Transport::Bluetooth);

        // When all are unverified: USB > 2.4G > Bluetooth.
        let cfg = Config::default();
        assert_eq!(
            select_preferred_device(&[bt.clone(), w24.clone(), usb.clone()], &cfg),
            Some((usb.clone(), ProbeMode::Unverified))
        );
        assert_eq!(
            select_preferred_device(&[bt.clone(), w24.clone()], &cfg),
            Some((w24.clone(), ProbeMode::Unverified))
        );

        // A verified Bluetooth transport beats unverified USB and 2.4G.
        let mut bt_cfg = Config::default();
        bt_cfg.set_probe_record(
            0x1234,
            0x0003,
            ProbeRecord {
                mode: ProbeMode::RamOnly,
                ..Default::default()
            },
        );
        assert_eq!(
            select_preferred_device(&[usb, w24, bt.clone()], &bt_cfg),
            Some((bt, ProbeMode::RamOnly))
        );
    }

    #[test]
    fn verified_wireless_beats_unverified_usb_across_any_vendor() {
        let usb = fake_candidate(0x3434, 0x0100, "Custom Board USB", Transport::Usb);
        let w24 = fake_candidate(0x3434, 0xD028, "Custom Board 2.4G", Transport::Wireless24g);
        let mut cfg = Config::default();
        cfg.set_probe_record(
            0x3434,
            0xD028,
            ProbeRecord {
                mode: ProbeMode::RamOnly,
                ..Default::default()
            },
        );
        let picked = select_preferred_device(&[usb, w24.clone()], &cfg);
        assert_eq!(picked, Some((w24, ProbeMode::RamOnly)));
    }

    #[test]
    fn verified_usb_beats_verified_wireless() {
        let usb = fake_candidate(0x1234, 0x0001, "Board USB", Transport::Usb);
        let w24 = fake_candidate(0x1234, 0x0002, "Board 2.4G", Transport::Wireless24g);
        let mut cfg = Config::default();
        for pid in [0x0001u16, 0x0002u16] {
            cfg.set_probe_record(
                0x1234,
                pid,
                ProbeRecord {
                    mode: ProbeMode::RamOnly,
                    ..Default::default()
                },
            );
        }
        let picked = select_preferred_device(&[w24, usb.clone()], &cfg);
        assert_eq!(picked, Some((usb, ProbeMode::RamOnly)));
    }
}
