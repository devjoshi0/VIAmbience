use crate::config::AmbienceMode;

/// Pure color extraction, dark-scene hysteresis, circular HSV smoothing, and deadband logic.

pub const LUMA_BLACK_THRESHOLD: f32 = 0.015;
pub const DARK_ENTER_RATIO: f32 = 0.95;
pub const DARK_EXIT_RATIO: f32 = 0.90;
pub const ACHROMATIC_SAT_HOLD: f32 = 8.0;
pub const DEADBAND_HUE: i16 = 3;
pub const DEADBAND_SAT: i16 = 6;
pub const CINEMA_DEADBAND_HUE: i16 = 1;
pub const CINEMA_DEADBAND_SAT: i16 = 2;
pub const FLASH_SAFE_DEADBAND_HUE: i16 = 12;
pub const FLASH_SAFE_DEADBAND_SAT: i16 = 28;
pub const TARGET_SAMPLES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HsColor {
    pub hue: u8,
    pub sat: u8,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SampleStats {
    /// Average active (non-black) color in sRGB-encoded HSV (0..=255), or None when dark-hold.
    pub target_hs: Option<(f32, f32)>,
    /// Fraction of sampled pixels whose linear luminance fell below `LUMA_BLACK_THRESHOLD`.
    pub dark_ratio: f32,
    /// Overall mean linear luminance across sampled pixels (`0.0..=1.0`), used for auto-brightness.
    pub mean_luma: f32,
}

/// Exact sRGB (0..=255) -> linear RGB (0.0..=1.0) via lazy 256-entry LUT (zero per-pixel powf).
#[inline]
pub fn srgb_u8_to_linear(v: u8) -> f32 {
    static LUT: std::sync::OnceLock<[f32; 256]> = std::sync::OnceLock::new();
    let table = LUT.get_or_init(|| {
        let mut t = [0.0_f32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let x = i as f32 / 255.0;
            *slot = if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            };
        }
        t
    });
    table[v as usize]
}

/// Exact linear RGB (0.0..=1.0) -> sRGB (0.0..=1.0).
#[inline]
pub fn linear_to_srgb(x: f32) -> f32 {
    let c = x.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Convert sRGB-encoded `(r, g, b)` in `0.0..=1.0` to VIA HSV `(hue, sat)` in `0.0..=255.0`.
pub fn rgb_to_hs_255(r: f32, g: f32, b: f32) -> (f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;

    let sat = if max <= 1e-6 { 0.0 } else { delta / max };
    let hue_norm = if delta <= 1e-6 {
        0.0
    } else if (max - r).abs() <= 1e-6 {
        ((g - b) / delta).rem_euclid(6.0) / 6.0
    } else if (max - g).abs() <= 1e-6 {
        (((b - r) / delta) + 2.0) / 6.0
    } else {
        (((r - g) / delta) + 4.0) / 6.0
    };

    (
        (hue_norm * 255.0).clamp(0.0, 255.0),
        (sat * 255.0).clamp(0.0, 255.0),
    )
}

/// Convert VIA HSV `(hue, sat)` in `0..=255` (full value = 1.0) back to sRGB `(r, g, b)` in `0.0..=1.0`.
pub fn hs_to_rgb_f32(hue: f32, sat: f32) -> (f32, f32, f32) {
    let h = (hue.rem_euclid(256.0) / 255.0) * 6.0;
    let s = (sat / 255.0).clamp(0.0, 1.0);
    let c = s;
    let x = c * (1.0 - ((h % 2.0) - 1.0).abs());
    let m = 1.0 - c;
    let (r1, g1, b1) = match h as u8 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (
        (r1 + m).clamp(0.0, 1.0),
        (g1 + m).clamp(0.0, 1.0),
        (b1 + m).clamp(0.0, 1.0),
    )
}

/// Convert VIA HSV `(hue, sat)` in `0..=255` (full value = 1.0) back to sRGB `(r, g, b)` u8 for UI preview.
pub fn hs_to_rgb_u8(hue: u8, sat: u8) -> (u8, u8, u8) {
    let (r, g, b) = hs_to_rgb_f32(hue as f32, sat as f32);
    (
        (r * 255.0).round().clamp(0.0, 255.0) as u8,
        (g * 255.0).round().clamp(0.0, 255.0) as u8,
        (b * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

/// Shortest signed circular distance between two 0..=255 hues, in `-128.0..=127.0`.
#[inline]
pub fn circular_hue_delta(from: f32, to: f32) -> f32 {
    ((to - from + 128.0).rem_euclid(256.0)) - 128.0
}

#[inline]
pub fn circular_hue_delta_u8(from: u8, to: u8) -> i16 {
    let raw = to as i16 - from as i16;
    ((raw + 128).rem_euclid(256)) - 128
}

/// Gentle warm-hue calibration for keyboard SMD RGB LEDs, whose green diode overpowers red
/// so monitor orange (`H ~ 20..36`) renders as pale/lemon yellow on keycaps.
/// Peaks at `-8` around `H = 26` and smoothly drops to `0` at pure red (`0`) and green (`>= 64`).
#[inline]
pub fn calibrate_led_hue(hue_255: u8) -> u8 {
    let h = hue_255 as f32;
    if h <= 0.0 || h >= 64.0 {
        return hue_255;
    }
    let t = (h / 64.0) * std::f32::consts::PI;
    let shift = 8.0 * t.sin().powf(1.2);
    (h - shift).round().clamp(0.0, 255.0) as u8
}

/// Compensate for keyboard RGB LED white-mixing behind keycaps without slamming mixed scenes
/// to neon full saturation. Neutral grays/whites (`s < 0.04`) remain neutral.
#[inline]
pub fn boost_led_saturation(sat_255: f32, boost: f32) -> f32 {
    let s = (sat_255 / 255.0).clamp(0.0, 1.0);
    if s <= 0.04 {
        return sat_255.clamp(0.0, 255.0);
    }
    let lifted = s.powf(0.75) * boost;
    (lifted * 255.0).clamp(0.0, 255.0)
}

/// Map screen mean luminance (`0.0..=1.0`) + dark-hold state + active color presence to
/// keyboard brightness `0..=max_level`.
/// - Truly pitch-black frames (zero non-black pixels) return `0` (LEDs off).
/// - Deep-black frames that still contain a secondary/accent color drop to `1` (lowest visible glow).
pub fn compute_auto_brightness(
    mean_luma: f32,
    dark_hold: bool,
    has_active_color: bool,
    max_level: u8,
) -> u8 {
    if max_level == 0 {
        return 0;
    }
    if !has_active_color {
        return 0;
    }
    if dark_hold || mean_luma < 0.025 {
        return 1.min(max_level);
    }
    // Gentle perceptual lift so dim movie scenes stay readable instead of dropping off too early.
    let norm = ((mean_luma - 0.025) / 0.55).clamp(0.0, 1.0);
    let curved = norm.powf(0.55);
    let level = (curved * max_level as f32).round() as u8;
    level.clamp(1, max_level)
}

/// Stride-sample a BGRA8 frame buffer using the selected `AmbienceMode`.
/// Re-encodes averaged linear RGB back to sRGB and applies mode-appropriate saturation lift.
pub fn sample_bgra8_frame_with_mode(
    bgra: &[u8],
    width: usize,
    height: usize,
    row_pitch: usize,
    mode: AmbienceMode,
    sat_boost: f32,
) -> SampleStats {
    if width == 0 || height == 0 || row_pitch < width * 4 {
        return SampleStats {
            target_hs: None,
            dark_ratio: 1.0,
            mean_luma: 0.0,
        };
    }

    let (y_start, y_end) = match mode {
        AmbienceMode::Bottom => ((height * 7) / 10, height),
        _ => (0, height),
    };
    let region_pixels = width * (y_end.saturating_sub(y_start)).max(1);
    let stride = ((region_pixels as f32 / TARGET_SAMPLES as f32).sqrt().ceil() as usize).max(1);

    const HUE_BINS: usize = 24;
    const NEUTRAL_SAT_MAX: f32 = 0.14;

    let mut r_sum = 0.0_f64;
    let mut g_sum = 0.0_f64;
    let mut b_sum = 0.0_f64;
    let mut sat_sum = 0.0_f64;
    let mut weight_sum = 0.0_f64;
    let mut luma_sum = 0.0_f64;
    let mut active_count = 0_usize;
    let mut total_count = 0_usize;

    let mut bin_w = [0.0_f64; HUE_BINS];
    let mut bin_r = [0.0_f64; HUE_BINS];
    let mut bin_g = [0.0_f64; HUE_BINS];
    let mut bin_b = [0.0_f64; HUE_BINS];
    let mut bin_s = [0.0_f64; HUE_BINS];
    let mut neu_w = 0.0_f64;
    let mut neu_r = 0.0_f64;
    let mut neu_g = 0.0_f64;
    let mut neu_b = 0.0_f64;

    let mut y = y_start;
    while y < y_end {
        let row_start = y * row_pitch;
        let mut x = 0;
        while x < width {
            let idx = row_start + x * 4;
            if idx + 3 < bgra.len() {
                let b_s = bgra[idx] as f32 / 255.0;
                let g_s = bgra[idx + 1] as f32 / 255.0;
                let r_s = bgra[idx + 2] as f32 / 255.0;
                let b = srgb_u8_to_linear(bgra[idx]);
                let g = srgb_u8_to_linear(bgra[idx + 1]);
                let r = srgb_u8_to_linear(bgra[idx + 2]);
                let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                luma_sum += luma as f64;
                total_count += 1;
                if luma >= LUMA_BLACK_THRESHOLD {
                    let max_c = r_s.max(g_s).max(b_s);
                    let chroma = max_c - r_s.min(g_s).min(b_s);
                    let px_sat = if max_c > 1e-4 { chroma / max_c } else { 0.0 };
                    let w = match mode {
                        AmbienceMode::Average => 1.0_f64,
                        // Gentle chroma tie-breaker so the most common visible color wins
                        // without tiny neon UI icons hijacking it.
                        AmbienceMode::Cinema => (0.85 + chroma * 0.30) as f64,
                        AmbienceMode::Vivid | AmbienceMode::Bottom => {
                            (0.25 + chroma * chroma * 2.0) as f64
                        }
                    };
                    r_sum += r as f64 * w;
                    g_sum += g as f64 * w;
                    b_sum += b as f64 * w;
                    sat_sum += px_sat as f64 * w;
                    weight_sum += w;
                    active_count += 1;

                    if px_sat <= NEUTRAL_SAT_MAX {
                        neu_w += w;
                        neu_r += r as f64 * w;
                        neu_g += g as f64 * w;
                        neu_b += b as f64 * w;
                    } else {
                        let (hue_255, _) = rgb_to_hs_255(r_s, g_s, b_s);
                        let bin = ((hue_255 / 256.0) * HUE_BINS as f32) as usize % HUE_BINS;
                        bin_w[bin] += w;
                        bin_r[bin] += r as f64 * w;
                        bin_g[bin] += g as f64 * w;
                        bin_b[bin] += b as f64 * w;
                        bin_s[bin] += px_sat as f64 * w;
                    }
                }
            }
            x += stride;
        }
        y += stride;
    }

    if total_count == 0 {
        return SampleStats {
            target_hs: None,
            dark_ratio: 1.0,
            mean_luma: 0.0,
        };
    }

    let mean_luma = (luma_sum / total_count as f64) as f32;
    let dark_ratio = (total_count - active_count) as f32 / total_count as f32;
    if active_count == 0 || weight_sum <= 1e-9 {
        return SampleStats {
            target_hs: None,
            dark_ratio,
            mean_luma,
        };
    }

    // Find the most common color cluster using a 3-bin circular window so colors near a
    // bin boundary never split in half, then average the linear RGB *within* that cluster.
    let mut best_bin = 0usize;
    let mut best_score = 0.0_f64;
    for i in 0..HUE_BINS {
        let prev = (i + HUE_BINS - 1) % HUE_BINS;
        let next = (i + 1) % HUE_BINS;
        let score = bin_w[prev] + bin_w[i] + bin_w[next];
        if score > best_score {
            best_score = score;
            best_bin = i;
        }
    }

    let (use_r, use_g, use_b, use_s) = if best_score > 1e-9 && best_score >= neu_w {
        let prev = (best_bin + HUE_BINS - 1) % HUE_BINS;
        let next = (best_bin + 1) % HUE_BINS;
        let cw = bin_w[prev] + bin_w[best_bin] + bin_w[next];
        (
            (bin_r[prev] + bin_r[best_bin] + bin_r[next]) / cw,
            (bin_g[prev] + bin_g[best_bin] + bin_g[next]) / cw,
            (bin_b[prev] + bin_b[best_bin] + bin_b[next]) / cw,
            (bin_s[prev] + bin_s[best_bin] + bin_s[next]) / cw,
        )
    } else if neu_w > 1e-9 {
        (neu_r / neu_w, neu_g / neu_w, neu_b / neu_w, sat_sum / weight_sum)
    } else {
        (
            r_sum / weight_sum,
            g_sum / weight_sum,
            b_sum / weight_sum,
            sat_sum / weight_sum,
        )
    };

    let r_avg = linear_to_srgb(use_r as f32);
    let g_avg = linear_to_srgb(use_g as f32);
    let b_avg = linear_to_srgb(use_b as f32);
    let (h, vec_s) = rgb_to_hs_255(r_avg, g_avg, b_avg);
    let cluster_mean_s = (use_s as f32 * 255.0).clamp(0.0, 255.0);
    let s_out = match mode {
        // Pure average within the most common color cluster on screen (no gray mud from
        // averaging opposing colors together).
        AmbienceMode::Average => vec_s.clamp(0.0, 255.0),
        AmbienceMode::Cinema => (vec_s * sat_boost.min(1.12)).clamp(0.0, 255.0),
        AmbienceMode::Vivid | AmbienceMode::Bottom => {
            let blended_s = vec_s * 0.65 + cluster_mean_s * 0.35;
            boost_led_saturation(blended_s, sat_boost)
        }
    };

    SampleStats {
        target_hs: Some((h, s_out)),
        dark_ratio,
        mean_luma,
    }
}

/// Convenience wrapper using `AmbienceMode::Vivid` and default LED saturation boost.
pub fn sample_bgra8_frame(bgra: &[u8], width: usize, height: usize, row_pitch: usize) -> SampleStats {
    sample_bgra8_frame_with_mode(bgra, width, height, row_pitch, AmbienceMode::Vivid, 1.35)
}

/// Stateful movie-grade smoother implementing dark-scene hysteresis, wall-clock `tau`
/// exponential smoothing, shortest-arc hue wrap-around, achromatic hold, and deadband.
#[derive(Debug, Clone)]
pub struct AmbientSmoother {
    initialized: bool,
    dark_hold: bool,
    state_h: f32,
    state_s: f32,
    stage1_rgb: (f32, f32, f32),
    stage2_rgb: (f32, f32, f32),
    rgb_initialized: bool,
    state_bri: f32,
    bri_initialized: bool,
    last_sent: Option<HsColor>,
}

impl Default for AmbientSmoother {
    fn default() -> Self {
        Self::new()
    }
}

impl AmbientSmoother {
    pub fn new() -> Self {
        Self {
            initialized: false,
            dark_hold: false,
            state_h: 0.0,
            state_s: 0.0,
            stage1_rgb: (0.0, 0.0, 0.0),
            stage2_rgb: (0.0, 0.0, 0.0),
            rgb_initialized: false,
            state_bri: 0.0,
            bri_initialized: false,
            last_sent: None,
        }
    }

    /// Smoothly tween brightness (`0..=max_level`) for Cinema mode instead of jumping steps.
    pub fn smooth_brightness(&mut self, target: u8, dt_s: f32, tau_s: f32) -> u8 {
        let t = target as f32;
        if !self.bri_initialized {
            self.bri_initialized = true;
            self.state_bri = t;
            return target;
        }
        let alpha = if tau_s <= 0.001 || dt_s <= 0.0 {
            1.0
        } else {
            1.0 - (-dt_s / tau_s).exp()
        };
        self.state_bri += alpha * (t - self.state_bri);
        // Snap cleanly to 0 when fading all the way off so LEDs don't linger at 0.4 -> 0.
        if target == 0 && self.state_bri < 0.45 {
            self.state_bri = 0.0;
        }
        self.state_bri.round().clamp(0.0, 9.0) as u8
    }

    pub fn current_hs(&self) -> HsColor {
        HsColor {
            hue: self.state_h.round().clamp(0.0, 255.0) as u8,
            sat: self.state_s.round().clamp(0.0, 255.0) as u8,
        }
    }

    pub fn clear_last_sent(&mut self) {
        self.last_sent = None;
    }

    pub fn is_dark_hold(&self) -> bool {
        self.dark_hold
    }

    /// Advance the smoother by `dt_s` seconds with wall-clock time constant `tau_s`.
    /// Returns `Some(HsColor)` only when the delta clears the deadband.
    pub fn update(&mut self, stats: SampleStats, dt_s: f32, tau_s: f32) -> Option<HsColor> {
        self.update_with_deadband(stats, dt_s, tau_s, DEADBAND_HUE, DEADBAND_SAT)
    }

    /// Same as `update`, with explicit hue/saturation deadbands (e.g. wider for Flash-Safe mode).
    pub fn update_with_deadband(
        &mut self,
        stats: SampleStats,
        dt_s: f32,
        tau_s: f32,
        deadband_hue: i16,
        deadband_sat: i16,
    ) -> Option<HsColor> {
        self.update_with_options(stats, dt_s, tau_s, deadband_hue, deadband_sat, false)
    }

    /// Cinema-grade update: when `rgb_tween` is true, interpolates through RGB space between
    /// scene colors (avoiding neon rainbow sweeps between complementary hues like orange -> blue)
    /// and glides smoothly across intermediate shades.
    pub fn update_with_options(
        &mut self,
        stats: SampleStats,
        dt_s: f32,
        tau_s: f32,
        deadband_hue: i16,
        deadband_sat: i16,
        rgb_tween: bool,
    ) -> Option<HsColor> {
        if !self.dark_hold && stats.dark_ratio >= DARK_ENTER_RATIO {
            self.dark_hold = true;
        } else if self.dark_hold && stats.dark_ratio < DARK_EXIT_RATIO {
            self.dark_hold = false;
        }

        let alpha = if tau_s <= 0.001 || dt_s <= 0.0 {
            1.0
        } else {
            1.0 - (-dt_s / tau_s).exp()
        };
        // Two cascaded RGB stages start from zero velocity on frame 0 and absorb brief
        // flashes on busy multi-color screens while converging smoothly on sustained changes.
        let alpha_stage = if tau_s <= 0.001 || dt_s <= 0.0 {
            1.0
        } else {
            1.0 - (-dt_s / (tau_s * 0.55)).exp()
        };

        let mut step_target = |target_h: f32, target_s: f32| {
            if !self.initialized {
                self.initialized = true;
                self.state_h = target_h;
                self.state_s = target_s;
                let rgb = hs_to_rgb_f32(target_h, target_s);
                self.stage1_rgb = rgb;
                self.stage2_rgb = rgb;
                self.rgb_initialized = true;
            } else if rgb_tween {
                if !self.rgb_initialized {
                    let cur = hs_to_rgb_f32(self.state_h, self.state_s);
                    self.stage1_rgb = cur;
                    self.stage2_rgb = cur;
                    self.rgb_initialized = true;
                }
                let (tr, tg, tb) = hs_to_rgb_f32(target_h, target_s);
                self.stage1_rgb.0 += alpha_stage * (tr - self.stage1_rgb.0);
                self.stage1_rgb.1 += alpha_stage * (tg - self.stage1_rgb.1);
                self.stage1_rgb.2 += alpha_stage * (tb - self.stage1_rgb.2);
                self.stage2_rgb.0 += alpha_stage * (self.stage1_rgb.0 - self.stage2_rgb.0);
                self.stage2_rgb.1 += alpha_stage * (self.stage1_rgb.1 - self.stage2_rgb.1);
                self.stage2_rgb.2 += alpha_stage * (self.stage1_rgb.2 - self.stage2_rgb.2);
                let (nh, ns) =
                    rgb_to_hs_255(self.stage2_rgb.0, self.stage2_rgb.1, self.stage2_rgb.2);
                if ns > ACHROMATIC_SAT_HOLD {
                    self.state_h = nh;
                }
                self.state_s = ns;
            } else {
                self.rgb_initialized = false;
                if target_s > ACHROMATIC_SAT_HOLD {
                    let delta = circular_hue_delta(self.state_h, target_h);
                    self.state_h = (self.state_h + alpha * delta).rem_euclid(256.0);
                }
                self.state_s += alpha * (target_s - self.state_s);
            }
        };

        if self.dark_hold {
            if let Some((target_h, target_s)) = stats.target_hs {
                // Deep-black frame with a secondary/accent color present: track that accent
                // color at lowest brightness (1) instead of turning off or flashing white.
                step_target(target_h, target_s);
            } else if !self.initialized {
                self.initialized = true;
                self.state_h = 0.0;
                self.state_s = 0.0;
                self.stage1_rgb = (1.0, 1.0, 1.0);
                self.stage2_rgb = (1.0, 1.0, 1.0);
                self.rgb_initialized = true;
            }
        } else if let Some((target_h, target_s)) = stats.target_hs {
            step_target(target_h, target_s);
        }

        let next = self.current_hs();
        let should_emit = match self.last_sent {
            None => true,
            Some(prev) => {
                circular_hue_delta_u8(prev.hue, next.hue).abs() >= deadband_hue
                    || (next.sat as i16 - prev.sat as i16).abs() >= deadband_sat
            }
        };

        if should_emit {
            self.last_sent = Some(next);
            Some(next)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_frame(width: usize, height: usize, rows: impl Fn(usize) -> [u8; 4]) -> Vec<u8> {
        let mut buf = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            let px = rows(y);
            for _ in 0..width {
                buf.extend_from_slice(&px);
            }
        }
        buf
    }

    #[test]
    fn letterbox_black_bars_do_not_wash_out_movie_color() {
        let w = 64;
        let h = 64;
        let buf = make_frame(w, h, |y| {
            if y < 12 || y >= 52 {
                [0, 0, 0, 255] // black bars
            } else {
                [0, 0, 255, 255] // pure red BGRA
            }
        });
        let stats = sample_bgra8_frame(&buf, w, h, w * 4);
        let (hue, sat) = stats.target_hs.unwrap();
        assert!(hue < 2.0 || hue > 253.0, "expected red hue, got {hue}");
        assert!(sat > 250.0, "expected full saturation, got {sat}");
        assert!(stats.dark_ratio > 0.3 && stats.dark_ratio < 0.45);
    }

    #[test]
    fn circular_hue_wraps_shortest_arc_across_zero() {
        let mut s = AmbientSmoother::new();
        let _ = s.update(
            SampleStats {
                target_hs: Some((250.0, 200.0)),
                dark_ratio: 0.0,
                mean_luma: 0.5,
            },
            0.1,
            0.5,
        );
        // Moving from 250 to 5 must advance forward through 255 -> 0, not backward across green/blue.
        let _ = s.update(
            SampleStats {
                target_hs: Some((5.0, 200.0)),
                dark_ratio: 0.0,
                mean_luma: 0.5,
            },
            0.25,
            0.5,
        );
        assert!(
            s.state_h > 250.0 || s.state_h < 6.0,
            "hue went wrong way around circle: {}",
            s.state_h
        );
    }

    #[test]
    fn achromatic_frame_holds_previous_hue() {
        let mut s = AmbientSmoother::new();
        let _ = s.update(
            SampleStats {
                target_hs: Some((140.0, 220.0)),
                dark_ratio: 0.0,
                mean_luma: 0.5,
            },
            0.1,
            0.5,
        );
        let _ = s.update(
            SampleStats {
                target_hs: Some((0.0, 0.0)),
                dark_ratio: 0.0,
                mean_luma: 0.5,
            },
            0.5,
            0.5,
        );
        assert!((s.state_h - 140.0).abs() < 0.5, "hue drifted to {}", s.state_h);
        assert!(s.state_s < 150.0, "saturation should decay, got {}", s.state_s);
    }

    #[test]
    fn dark_scene_hysteresis_prevents_boundary_toggle() {
        let mut s = AmbientSmoother::new();
        let _ = s.update(
            SampleStats {
                target_hs: Some((100.0, 200.0)),
                dark_ratio: 0.1,
                mean_luma: 0.5,
            },
            0.1,
            0.5,
        );
        assert!(!s.is_dark_hold());

        // >= 0.95 enters dark-hold.
        let _ = s.update(
            SampleStats {
                target_hs: Some((10.0, 200.0)),
                dark_ratio: 0.96,
                mean_luma: 0.01,
            },
            0.1,
            0.5,
        );
        assert!(s.is_dark_hold());

        // 0.92 stays in dark-hold (between 0.90 exit and 0.95 enter).
        let _ = s.update(
            SampleStats {
                target_hs: Some((10.0, 200.0)),
                dark_ratio: 0.92,
                mean_luma: 0.02,
            },
            0.1,
            0.5,
        );
        assert!(s.is_dark_hold());

        // < 0.90 exits dark-hold.
        let _ = s.update(
            SampleStats {
                target_hs: Some((10.0, 200.0)),
                dark_ratio: 0.85,
                mean_luma: 0.15,
            },
            0.1,
            0.5,
        );
        assert!(!s.is_dark_hold());
    }

    #[test]
    fn wall_clock_tau_gives_identical_convergence_across_rates() {
        let mut fast = AmbientSmoother::new();
        let mut slow = AmbientSmoother::new();
        let start = SampleStats {
            target_hs: Some((0.0, 0.0)),
            dark_ratio: 0.0,
            mean_luma: 0.5,
        };
        let target = SampleStats {
            target_hs: Some((0.0, 200.0)),
            dark_ratio: 0.0,
            mean_luma: 0.5,
        };
        let _ = fast.update(start, 0.1, 0.5);
        let _ = slow.update(start, 0.1, 0.5);

        // 1.0 second at 10 Hz vs 2 Hz.
        for _ in 0..10 {
            let _ = fast.update(target, 0.1, 0.5);
        }
        for _ in 0..2 {
            let _ = slow.update(target, 0.5, 0.5);
        }
        assert!(
            (fast.state_s - slow.state_s).abs() < 0.01,
            "tau mismatch: fast={}, slow={}",
            fast.state_s,
            slow.state_s
        );
    }

    #[test]
    fn srgb_lut_matches_reference_formula() {
        for v in [0u8, 1, 10, 11, 64, 128, 200, 255] {
            let x = v as f32 / 255.0;
            let expected = if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            };
            assert!(
                (srgb_u8_to_linear(v) - expected).abs() < 1e-6,
                "LUT mismatch at {v}"
            );
        }
    }

    #[test]
    fn single_frame_flash_is_damped_in_rgb_tween_mode() {
        let mut s = AmbientSmoother::new();
        // Start steady on calm blue (H=170, S=200).
        let blue = SampleStats {
            target_hs: Some((170.0, 200.0)),
            dark_ratio: 0.0,
            mean_luma: 0.5,
        };
        let _ = s.update_with_options(blue, 0.1, 2.0, 1, 2, true);
        let before = s.current_hs();

        // Inject one 100ms neon red spike.
        let red_spike = SampleStats {
            target_hs: Some((0.0, 255.0)),
            dark_ratio: 0.0,
            mean_luma: 0.5,
        };
        let _ = s.update_with_options(red_spike, 0.1, 2.0, 1, 2, true);
        let after = s.current_hs();

        // Two-stage damping must barely budge from blue on a single brief flash.
        assert!(
            circular_hue_delta_u8(before.hue, after.hue).abs() <= 4,
            "flash moved hue too far: before={before:?} after={after:?}"
        );
    }

    #[test]
    fn dominant_common_color_wins_without_gray_washout() {
        let w = 64;
        let h = 64;
        // 65% pure blue + 35% pure orange (naive RGB average turns muddy gray!).
        let buf = make_frame(w, h, |y| {
            if y < 42 {
                [255, 0, 0, 255] // blue BGRA
            } else {
                [0, 128, 255, 255] // orange BGRA
            }
        });
        let stats = sample_bgra8_frame_with_mode(&buf, w, h, w * 4, AmbienceMode::Cinema, 1.15);
        let (hue, sat) = stats.target_hs.unwrap();
        assert!((hue - 170.0).abs() < 12.0, "expected dominant blue (~170), got {hue}");
        assert!(sat > 230.0, "expected rich dominant blue without gray cancellation, got {sat}");
    }

    #[test]
    fn deadband_suppresses_tiny_jitter() {
        let mut s = AmbientSmoother::new();
        assert!(s
            .update(
                SampleStats {
                    target_hs: Some((100.0, 100.0)),
                    dark_ratio: 0.0,
                    mean_luma: 0.5
                },
                1.0,
                0.01
            )
            .is_some());
        assert!(s
            .update(
                SampleStats {
                    target_hs: Some((101.0, 103.0)),
                    dark_ratio: 0.0,
                    mean_luma: 0.5
                },
                1.0,
                0.01
            )
            .is_none());
        assert!(s
            .update(
                SampleStats {
                    target_hs: Some((104.0, 103.0)),
                    dark_ratio: 0.0,
                    mean_luma: 0.5
                },
                1.0,
                0.01
            )
            .is_some());
    }
}
