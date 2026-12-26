use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::log_util::{app_dir, legacy_app_dir};

pub const DEFAULT_BRIGHTNESS: u8 = 5;
pub const MAX_BRIGHTNESS: u8 = 9;
pub const DEFAULT_CAPTURE_FPS: u8 = 10;
pub const DEFAULT_TAU_SECONDS: f32 = 0.55;
pub const DEFAULT_SATURATION_BOOST: f32 = 1.65;
pub const DEFAULT_FLASH_MIN_INTERVAL_S: u64 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureBackend {
    Gdi,
    Dxgi,
}

impl Default for CaptureBackend {
    fn default() -> Self {
        Self::Gdi
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeMode {
    Unverified,
    RamOnly,
    FlashWrite,
}

impl Default for ProbeMode {
    fn default() -> Self {
        Self::Unverified
    }
}

impl ProbeMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Unverified => "unverified",
            Self::RamOnly => "ram_only",
            Self::FlashWrite => "flash_write",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeRecord {
    #[serde(default)]
    pub mode: ProbeMode,
    #[serde(default)]
    pub verified_at: String,
    #[serde(default)]
    pub firmware_note: String,
}

impl Default for ProbeRecord {
    fn default() -> Self {
        Self {
            mode: ProbeMode::Unverified,
            verified_at: String::new(),
            firmware_note: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AmbienceMode {
    Vivid,
    Average,
    Bottom,
    Cinema,
}

impl Default for AmbienceMode {
    fn default() -> Self {
        Self::Vivid
    }
}

impl AmbienceMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Vivid => "vivid",
            Self::Average => "average",
            Self::Bottom => "bottom",
            Self::Cinema => "cinema",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Vivid => "Vivid",
            Self::Average => "Average",
            Self::Bottom => "Bottom",
            Self::Cinema => "Cinema",
        }
    }

    pub fn description(&self) -> &'static str {
        match self {
            Self::Vivid => {
                "Weights saturated colors so bright accents stand out instead of washing to gray."
            }
            Self::Average => {
                "Even average of all non-black pixels for a calm, neutral screen match."
            }
            Self::Bottom => {
                "Samples only the bottom 30% of the screen, ideal for games and horizons."
            }
            Self::Cinema => {
                "Blends smoothly through RGB between cuts with softer dimming for movies."
            }
        }
    }

    pub fn from_index(idx: u8) -> Self {
        match idx {
            1 => Self::Average,
            2 => Self::Bottom,
            3 => Self::Cinema,
            _ => Self::Vivid,
        }
    }

    pub fn index(&self) -> u8 {
        match self {
            Self::Vivid => 0,
            Self::Average => 1,
            Self::Bottom => 2,
            Self::Cinema => 3,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    /// Whether real-time dynamic ambience syncing is enabled.
    #[serde(default = "default_ambience_enabled")]
    pub ambience_enabled: bool,
    /// Dynamic screen sampling style.
    #[serde(default)]
    pub ambience_mode: AmbienceMode,
    /// Dynamically scale keyboard brightness (0..=brightness) with screen luminance; black turns LEDs off.
    #[serde(default = "default_auto_brightness")]
    pub auto_brightness: bool,
    /// Stable Windows display device name (e.g. `\\.\DISPLAY1`), empty = primary monitor.
    #[serde(default)]
    pub monitor_id: String,
    /// Screen capture backend (`gdi` uses minimal RAM; `dxgi` is opt-in for HDR/exclusive fullscreen).
    #[serde(default)]
    pub capture_backend: CaptureBackend,
    /// VIA discrete brightness channel [3, 1], clamped to 0..=9.
    #[serde(default = "default_brightness")]
    pub brightness: u8,
    /// Screen sampling rate in Hz (1..=30). HID packet send cap is enforced separately per transport.
    #[serde(default = "default_capture_fps")]
    pub capture_fps: u8,
    /// Wall-clock smoothing time constant (seconds) for `alpha = 1 - exp(-dt / tau)`.
    #[serde(default = "default_tau_seconds")]
    pub smoothing_tau_s: f32,
    /// Saturation multiplier for keyboard RGB LEDs (compensates for white-mixing behind keycaps).
    #[serde(default = "default_saturation_boost")]
    pub saturation_boost: f32,
    /// Allow scene-cut ambience on flash-writing firmware with a strict write cooldown.
    #[serde(default)]
    pub allow_flash_safe_mode: bool,
    /// Minimum seconds between VIA 0x07 color writes when in Flash-Safe mode.
    #[serde(default = "default_flash_min_interval_s")]
    pub flash_min_interval_s: u64,
    /// Per-VID:PID probe safety gate records (key format: lowercase `"vid:pid"`).
    #[serde(default)]
    pub probe: BTreeMap<String, ProbeRecord>,
}

fn default_ambience_enabled() -> bool {
    true
}

fn default_auto_brightness() -> bool {
    true
}

fn default_brightness() -> u8 {
    DEFAULT_BRIGHTNESS
}

fn default_capture_fps() -> u8 {
    DEFAULT_CAPTURE_FPS
}

fn default_tau_seconds() -> f32 {
    DEFAULT_TAU_SECONDS
}

fn default_saturation_boost() -> f32 {
    DEFAULT_SATURATION_BOOST
}

fn default_flash_min_interval_s() -> u64 {
    DEFAULT_FLASH_MIN_INTERVAL_S
}

impl Default for Config {
    fn default() -> Self {
        Self {
            ambience_enabled: true,
            ambience_mode: AmbienceMode::Vivid,
            auto_brightness: true,
            monitor_id: String::new(),
            capture_backend: CaptureBackend::Gdi,
            brightness: DEFAULT_BRIGHTNESS,
            capture_fps: DEFAULT_CAPTURE_FPS,
            smoothing_tau_s: DEFAULT_TAU_SECONDS,
            saturation_boost: DEFAULT_SATURATION_BOOST,
            allow_flash_safe_mode: false,
            flash_min_interval_s: DEFAULT_FLASH_MIN_INTERVAL_S,
            probe: BTreeMap::new(),
        }
    }
}

impl Config {
    pub fn default_path() -> PathBuf {
        app_dir().join("config.toml")
    }

    pub fn sanitized(mut self) -> Self {
        self.brightness = self.brightness.min(MAX_BRIGHTNESS);
        self.capture_fps = self.capture_fps.clamp(1, 30);
        if !self.smoothing_tau_s.is_finite() || self.smoothing_tau_s < 0.05 {
            self.smoothing_tau_s = DEFAULT_TAU_SECONDS;
        }
        if !self.saturation_boost.is_finite() || self.saturation_boost < 0.5 {
            self.saturation_boost = DEFAULT_SATURATION_BOOST;
        }
        self.saturation_boost = self.saturation_boost.min(3.0);
        self.flash_min_interval_s = self.flash_min_interval_s.clamp(5, 120);
        self
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        Self::parse_toml_or_default(&raw)
    }

    pub fn parse_toml_or_default(raw: &str) -> Self {
        toml::from_str::<Config>(raw)
            .map(Config::sanitized)
            .unwrap_or_default()
    }

    pub fn load() -> Self {
        let path = Self::default_path();
        if !path.exists() {
            let legacy = legacy_app_dir().join("config.toml");
            if legacy.exists() {
                let migrated = Self::load_from(&legacy);
                let _ = migrated.save_to(&path);
                return migrated;
            }
        }
        Self::load_from(&path)
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = toml::to_string_pretty(&self.clone().sanitized())
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, body)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn save(&self) -> std::io::Result<()> {
        self.save_to(&Self::default_path())
    }

    pub fn probe_mode(&self, vid: u16, pid: u16) -> ProbeMode {
        let key = vid_pid_key(vid, pid);
        self.probe
            .get(&key)
            .map(|r| r.mode)
            .unwrap_or(ProbeMode::Unverified)
    }

    pub fn set_probe_record(&mut self, vid: u16, pid: u16, record: ProbeRecord) {
        self.probe.insert(vid_pid_key(vid, pid), record);
    }
}

pub fn vid_pid_key(vid: u16, pid: u16) -> String {
    format!("{vid:04x}:{pid:04x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_toml_falls_back_to_safe_defaults() {
        let cfg = Config::parse_toml_or_default("brightness = [not valid");
        assert_eq!(cfg.brightness, DEFAULT_BRIGHTNESS);
        assert_eq!(cfg.capture_backend, CaptureBackend::Gdi);
        assert_eq!(cfg.probe_mode(0x3434, 0x0100), ProbeMode::Unverified);
        assert!(cfg.probe.is_empty());
    }

    #[test]
    fn sanitizes_out_of_range_values() {
        let raw = r#"
brightness = 99
capture_fps = 0
smoothing_tau_s = -1.0
[probe."3434:0100"]
mode = "ram_only"
"#;
        let cfg = Config::parse_toml_or_default(raw);
        assert_eq!(cfg.brightness, MAX_BRIGHTNESS);
        assert_eq!(cfg.capture_fps, 1);
        assert_eq!(cfg.smoothing_tau_s, DEFAULT_TAU_SECONDS);
        assert_eq!(cfg.probe_mode(0x3434, 0x0100), ProbeMode::RamOnly);
        assert_eq!(cfg.probe_mode(0x320F, 0x5088), ProbeMode::Unverified);
    }

    #[test]
    fn round_trip_persists_probe_gate_and_backend() {
        let base = std::env::temp_dir().join(format!(
            "viambience_cfg_test_{}_{}",
            std::process::id(),
            "rt"
        ));
        let path = base.join("nested").join("config.toml");
        let _ = fs::remove_dir_all(&base);

        let mut cfg = Config::default();
        cfg.monitor_id = r"\\.\DISPLAY2".to_string();
        cfg.brightness = 7;
        cfg.capture_backend = CaptureBackend::Dxgi;
        cfg.set_probe_record(
            0x3434,
            0x0100,
            ProbeRecord {
                mode: ProbeMode::RamOnly,
                verified_at: "2026-12-25T20:00:00Z".to_string(),
                firmware_note: "usb test".to_string(),
            },
        );
        cfg.save_to(&path).unwrap();

        let loaded = Config::load_from(&path);
        assert_eq!(loaded.monitor_id, r"\\.\DISPLAY2");
        assert_eq!(loaded.brightness, 7);
        assert_eq!(loaded.capture_backend, CaptureBackend::Dxgi);
        assert_eq!(loaded.probe_mode(0x3434, 0x0100), ProbeMode::RamOnly);
        assert_eq!(loaded.probe_mode(0x320F, 0x5088), ProbeMode::Unverified);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn every_ambience_mode_has_non_empty_description() {
        for idx in 0..4u8 {
            let m = AmbienceMode::from_index(idx);
            assert!(!m.description().trim().is_empty());
        }
    }
}
