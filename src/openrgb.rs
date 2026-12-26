use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use crate::color::hs_to_rgb_u8;
use crate::hid::{KeyboardSink, Transport};

pub const OPENRGB_DEFAULT_PORT: u16 = 6742;
const ORGB_MAGIC: &[u8; 4] = b"ORGB";
const CLIENT_PROTOCOL_VERSION: u32 = 3;

const PKT_REQUEST_CONTROLLER_COUNT: u32 = 0;
const PKT_REQUEST_CONTROLLER_DATA: u32 = 1;
const PKT_REQUEST_PROTOCOL_VERSION: u32 = 40;
const PKT_SET_CLIENT_NAME: u32 = 50;
const PKT_RGBCONTROLLER_UPDATELEDS: u32 = 1050;
const PKT_RGBCONTROLLER_SET_CUSTOM_MODE: u32 = 1100;
const PKT_RGBCONTROLLER_UPDATEMODE: u32 = 1101;

const DEVICE_TYPE_KEYBOARD: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenRgbController {
    pub index: u32,
    pub name: String,
    pub device_type: u32,
    pub num_leds: usize,
    pub direct_mode_index: Option<u32>,
    pub direct_mode_raw: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PacketHeader {
    dev_idx: u32,
    pkt_id: u32,
    pkt_size: u32,
}

fn encode_packet(dev_idx: u32, pkt_id: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + payload.len());
    out.extend_from_slice(ORGB_MAGIC);
    out.extend_from_slice(&dev_idx.to_le_bytes());
    out.extend_from_slice(&pkt_id.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn decode_header(buf: &[u8; 16]) -> Option<PacketHeader> {
    if &buf[0..4] != ORGB_MAGIC {
        return None;
    }
    Some(PacketHeader {
        dev_idx: u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]),
        pkt_id: u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
        pkt_size: u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]),
    })
}

fn read_u16(data: &[u8], off: &mut usize) -> Option<u16> {
    let end = off.checked_add(2)?;
    let slice = data.get(*off..end)?;
    *off = end;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(data: &[u8], off: &mut usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let slice = data.get(*off..end)?;
    *off = end;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_string(data: &[u8], off: &mut usize) -> Option<String> {
    let len = read_u16(data, off)? as usize;
    let end = off.checked_add(len)?;
    let slice = data.get(*off..end)?;
    *off = end;
    let trimmed = slice.strip_suffix(&[0]).unwrap_or(slice);
    Some(String::from_utf8_lossy(trimmed).to_string())
}

/// Parse an OpenRGB `REQUEST_CONTROLLER_DATA` payload (protocol v1–v3) to locate
/// keyboard name, LED count, and RAM-only `Direct` mode index if present.
pub fn parse_controller_data(
    index: u32,
    data: &[u8],
    proto_ver: u32,
) -> Option<OpenRgbController> {
    let mut off = 0usize;
    let _data_size = read_u32(data, &mut off)?;
    let device_type = read_u32(data, &mut off)?;
    let name = read_string(data, &mut off)?;
    if proto_ver >= 1 {
        let _vendor = read_string(data, &mut off)?;
    }
    let _description = read_string(data, &mut off)?;
    let _version = read_string(data, &mut off)?;
    let _serial = read_string(data, &mut off)?;
    let _location = read_string(data, &mut off)?;

    let num_modes = read_u16(data, &mut off)? as usize;
    let _active_mode = read_u32(data, &mut off)?;

    let mut direct_mode_index = None;
    let mut direct_mode_raw = None;
    for mode_idx in 0..num_modes {
        let mode_start = off;
        let mode_name = read_string(data, &mut off)?;
        let _mode_value = read_u32(data, &mut off)?;
        let _mode_flags = read_u32(data, &mut off)?;
        let _speed_min = read_u32(data, &mut off)?;
        let _speed_max = read_u32(data, &mut off)?;
        if proto_ver >= 3 {
            let _brightness_min = read_u32(data, &mut off)?;
            let _brightness_max = read_u32(data, &mut off)?;
        }
        let _colors_min = read_u32(data, &mut off)?;
        let _colors_max = read_u32(data, &mut off)?;
        let _speed = read_u32(data, &mut off)?;
        if proto_ver >= 3 {
            let _brightness = read_u32(data, &mut off)?;
        }
        let _direction = read_u32(data, &mut off)?;
        let _color_mode = read_u32(data, &mut off)?;
        let num_mode_colors = read_u16(data, &mut off)? as usize;
        off = off.checked_add(num_mode_colors.checked_mul(4)?)?;
        if off > data.len() {
            return None;
        }
        if direct_mode_index.is_none() && mode_name.eq_ignore_ascii_case("direct") {
            direct_mode_index = Some(mode_idx as u32);
            direct_mode_raw = Some(data[mode_start..off].to_vec());
        }
    }

    let num_zones = read_u16(data, &mut off)? as usize;
    for _ in 0..num_zones {
        let _zname = read_string(data, &mut off)?;
        let _ztype = read_u32(data, &mut off)?;
        let _z_min = read_u32(data, &mut off)?;
        let _z_max = read_u32(data, &mut off)?;
        let _z_count = read_u32(data, &mut off)?;
        let matrix_len = read_u16(data, &mut off)? as usize;
        off = off.checked_add(matrix_len)?;
        if off > data.len() {
            return None;
        }
    }

    let num_leds = read_u16(data, &mut off)? as usize;

    Some(OpenRgbController {
        index,
        name,
        device_type,
        num_leds,
        direct_mode_index,
        direct_mode_raw,
    })
}

/// Build `NET_PACKET_ID_RGBCONTROLLER_UPDATELEDS` payload setting every LED to `(r, g, b)`.
pub fn build_update_leds_payload(num_leds: usize, r: u8, g: u8, b: u8) -> Vec<u8> {
    let color_bytes = num_leds * 4;
    let total_size = 4 + 2 + color_bytes;
    let mut payload = Vec::with_capacity(total_size);
    payload.extend_from_slice(&(total_size as u32).to_le_bytes());
    payload.extend_from_slice(&(num_leds as u16).to_le_bytes());
    for _ in 0..num_leds {
        payload.extend_from_slice(&[r, g, b, 0]);
    }
    payload
}

fn read_packet(stream: &mut TcpStream) -> Result<(PacketHeader, Vec<u8>), String> {
    let mut hdr_buf = [0u8; 16];
    stream
        .read_exact(&mut hdr_buf)
        .map_err(|e| format!("OpenRGB read header failed: {e}"))?;
    let hdr = decode_header(&hdr_buf).ok_or_else(|| "invalid OpenRGB packet magic".to_string())?;
    if hdr.pkt_size > 4 * 1024 * 1024 {
        return Err("OpenRGB payload exceeded safety cap".to_string());
    }
    let mut payload = vec![0u8; hdr.pkt_size as usize];
    if !payload.is_empty() {
        stream
            .read_exact(&mut payload)
            .map_err(|e| format!("OpenRGB read payload failed: {e}"))?;
    }
    Ok((hdr, payload))
}

/// Zero-dependency OpenRGB SDK client (`127.0.0.1:6742`).
/// Uses only RAM-only `Direct` mode on keyboards exposed by OpenRGB.
pub struct OpenRgbSink {
    stream: TcpStream,
    controller: OpenRgbController,
    brightness_scale: f32,
}

impl OpenRgbSink {
    /// Attempt a fast non-blocking-style connect to a running local OpenRGB SDK server.
    /// Returns `Ok(None)` quietly when OpenRGB is not running.
    pub fn try_connect_default() -> Result<Option<Self>, String> {
        let addr = SocketAddr::from(([127, 0, 0, 1], OPENRGB_DEFAULT_PORT));
        let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(60)) else {
            return Ok(None);
        };
        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
        let _ = stream.set_nodelay(true);

        // Negotiate protocol version (best-effort; OpenRGB v0 servers ignore this).
        let ver_pkt = encode_packet(0, PKT_REQUEST_PROTOCOL_VERSION, &CLIENT_PROTOCOL_VERSION.to_le_bytes());
        let _ = stream.write_all(&ver_pkt);
        let proto_ver = match read_packet(&mut stream) {
            Ok((h, p)) if h.pkt_id == PKT_REQUEST_PROTOCOL_VERSION && p.len() >= 4 => {
                u32::from_le_bytes([p[0], p[1], p[2], p[3]]).min(CLIENT_PROTOCOL_VERSION)
            }
            _ => 0,
        };

        // Register client name.
        let name_bytes = b"VIAmbience\0";
        stream
            .write_all(&encode_packet(0, PKT_SET_CLIENT_NAME, name_bytes))
            .map_err(|e| format!("OpenRGB client name failed: {e}"))?;

        // Request controller count.
        stream
            .write_all(&encode_packet(0, PKT_REQUEST_CONTROLLER_COUNT, &[]))
            .map_err(|e| format!("OpenRGB count request failed: {e}"))?;
        let (_, count_payload) = read_packet(&mut stream)?;
        if count_payload.len() < 4 {
            return Ok(None);
        }
        let count = u32::from_le_bytes([
            count_payload[0],
            count_payload[1],
            count_payload[2],
            count_payload[3],
        ]);

        // Find the first keyboard controller exposing RAM-only Direct mode and LEDs.
        let mut chosen: Option<OpenRgbController> = None;
        for idx in 0..count {
            let req = if proto_ver >= 1 {
                proto_ver.to_le_bytes().to_vec()
            } else {
                Vec::new()
            };
            stream
                .write_all(&encode_packet(idx, PKT_REQUEST_CONTROLLER_DATA, &req))
                .map_err(|e| format!("OpenRGB controller request failed: {e}"))?;
            let (_, data) = read_packet(&mut stream)?;
            if let Some(ctrl) = parse_controller_data(idx, &data, proto_ver) {
                if ctrl.device_type == DEVICE_TYPE_KEYBOARD
                    && ctrl.num_leds > 0
                    && ctrl.direct_mode_index.is_some()
                {
                    chosen = Some(ctrl);
                    break;
                }
            }
        }

        let Some(controller) = chosen else {
            return Ok(None);
        };

        Ok(Some(Self {
            stream,
            controller,
            brightness_scale: 1.0,
        }))
    }

    pub fn device_name(&self) -> &str {
        &self.controller.name
    }
}

impl KeyboardSink for OpenRgbSink {
    fn transport(&self) -> Transport {
        Transport::OpenRgb
    }

    fn set_static_mode(&mut self) -> Result<(), String> {
        // Switch controller to RAM-only Direct mode.
        if let (Some(mode_idx), Some(mode_raw)) = (
            self.controller.direct_mode_index,
            self.controller.direct_mode_raw.as_ref(),
        ) {
            let total_size = 4 + 4 + mode_raw.len();
            let mut payload = Vec::with_capacity(total_size);
            payload.extend_from_slice(&(total_size as u32).to_le_bytes());
            payload.extend_from_slice(&mode_idx.to_le_bytes());
            payload.extend_from_slice(mode_raw);
            self.stream
                .write_all(&encode_packet(
                    self.controller.index,
                    PKT_RGBCONTROLLER_UPDATEMODE,
                    &payload,
                ))
                .map_err(|e| format!("OpenRGB set mode failed: {e}"))?;
        } else {
            self.stream
                .write_all(&encode_packet(
                    self.controller.index,
                    PKT_RGBCONTROLLER_SET_CUSTOM_MODE,
                    &[],
                ))
                .map_err(|e| format!("OpenRGB custom mode failed: {e}"))?;
        }
        Ok(())
    }

    fn set_brightness(&mut self, level: u8) -> Result<(), String> {
        self.brightness_scale = (level.min(9) as f32) / 9.0;
        Ok(())
    }

    fn set_color(&mut self, hue: u8, sat: u8) -> Result<(), String> {
        let (r, g, b) = hs_to_rgb_u8(hue, sat);
        let rs = (r as f32 * self.brightness_scale).round().clamp(0.0, 255.0) as u8;
        let gs = (g as f32 * self.brightness_scale).round().clamp(0.0, 255.0) as u8;
        let bs = (b as f32 * self.brightness_scale).round().clamp(0.0, 255.0) as u8;
        let payload = build_update_leds_payload(self.controller.num_leds, rs, gs, bs);
        self.stream
            .write_all(&encode_packet(
                self.controller.index,
                PKT_RGBCONTROLLER_UPDATELEDS,
                &payload,
            ))
            .map_err(|e| format!("OpenRGB update LEDs failed: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_str(buf: &mut Vec<u8>, s: &str) {
        let bytes = s.as_bytes();
        buf.extend_from_slice(&((bytes.len() + 1) as u16).to_le_bytes());
        buf.extend_from_slice(bytes);
        buf.push(0);
    }

    #[test]
    fn header_round_trip_matches_orgb_spec() {
        let pkt = encode_packet(2, PKT_RGBCONTROLLER_UPDATELEDS, &[1, 2, 3, 4]);
        assert_eq!(&pkt[0..4], b"ORGB");
        let hdr = decode_header(pkt[0..16].try_into().unwrap()).unwrap();
        assert_eq!(hdr.dev_idx, 2);
        assert_eq!(hdr.pkt_id, PKT_RGBCONTROLLER_UPDATELEDS);
        assert_eq!(hdr.pkt_size, 4);
    }

    #[test]
    fn parses_keyboard_controller_with_direct_mode() {
        let mut data = Vec::new();
        data.extend_from_slice(&0u32.to_le_bytes()); // data_size
        data.extend_from_slice(&DEVICE_TYPE_KEYBOARD.to_le_bytes());
        push_str(&mut data, "Yunzii B75 Pro Max");
        push_str(&mut data, "Yunzii"); // vendor (proto >= 1)
        push_str(&mut data, "OpenRGB keyboard");
        push_str(&mut data, "1.0");
        push_str(&mut data, "SN");
        push_str(&mut data, "HID");

        data.extend_from_slice(&2u16.to_le_bytes()); // num_modes
        data.extend_from_slice(&0u32.to_le_bytes()); // active_mode
        for mname in ["Static", "Direct"] {
            push_str(&mut data, mname);
            for _ in 0..12 {
                data.extend_from_slice(&0u32.to_le_bytes());
            }
            data.extend_from_slice(&0u16.to_le_bytes()); // num_colors
        }
        data.extend_from_slice(&0u16.to_le_bytes()); // num_zones
        data.extend_from_slice(&82u16.to_le_bytes()); // num_leds

        let ctrl = parse_controller_data(0, &data, 3).expect("should parse");
        assert_eq!(ctrl.name, "Yunzii B75 Pro Max");
        assert_eq!(ctrl.device_type, DEVICE_TYPE_KEYBOARD);
        assert_eq!(ctrl.num_leds, 82);
        assert_eq!(ctrl.direct_mode_index, Some(1));
    }

    #[test]
    fn update_leds_payload_packs_rgb0_colors() {
        let p = build_update_leds_payload(2, 10, 20, 30);
        assert_eq!(p.len(), 4 + 2 + 8);
        assert_eq!(&p[6..10], &[10, 20, 30, 0]);
        assert_eq!(&p[10..14], &[10, 20, 30, 0]);
    }
}
