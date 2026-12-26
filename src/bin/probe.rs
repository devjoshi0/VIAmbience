use std::io::{self, Write};
use std::time::{SystemTime, UNIX_EPOCH};

use hidapi::HidApi;
use viambience::config::{Config, ProbeMode, ProbeRecord};
use viambience::hid::{
    available_via_devices, list_hid_devices, HidCandidate, KeyboardSink, ViaHidSink,
    VIA_ID_BRIGHTNESS, VIA_ID_COLOR, VIA_ID_EFFECT,
};
use viambience::log_util::log_line;
use viambience::mutex::SingleInstanceGuard;
use viambience::royuan::{available_royuan_devices, RoyuanHidSink};

fn iso_like_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("unix:{secs}")
}

fn format_hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn print_hid_list(api: &HidApi, include_all: bool) {
    let devices = list_hid_devices(api, include_all);
    if devices.is_empty() {
        println!(
            "No matching HID devices found (filter: {}).",
            if include_all {
                "all"
            } else {
                "VIA Raw HID 0xFF60:0x61"
            }
        );
        return;
    }

    for d in devices {
        let tag = if d.is_via_raw_hid() {
            format!(" [VIA {}]", d.transport.label())
        } else {
            String::new()
        };
        println!(
            "{:04x}:{:04x}  up=0x{:04X} u=0x{:04X}  if={}  product=\"{}\"{tag}\n  path={}",
            d.vid,
            d.pid,
            d.usage_page,
            d.usage,
            d.interface_number,
            d.product_string,
            d.path.to_string_lossy()
        );
    }
}

fn prompt_line(prompt: &str) -> String {
    print!("{prompt}");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
    line.trim().to_ascii_lowercase()
}

fn run_probe_for_device(
    api: &HidApi,
    device: &HidCandidate,
    config: &mut Config,
) -> Result<(), String> {
    println!(
        "\n=== Probing {} ({:04x}:{:04x}) ===",
        device.short_label(),
        device.vid,
        device.pid
    );
    let mut sink = ViaHidSink::open_candidate(api, device)?;

    let mut prior_hs: Option<(u8, u8)> = None;
    for (name, id) in [
        ("brightness", VIA_ID_BRIGHTNESS),
        ("effect", VIA_ID_EFFECT),
        ("color", VIA_ID_COLOR),
    ] {
        match sink.query_value(id, 400) {
            Ok(resp) => {
                println!(
                    "GET {name} (0x08 [3, {id}]): {} bytes -> {}",
                    resp.len(),
                    format_hex(&resp)
                );
                if id == VIA_ID_COLOR {
                    if let Some(data) = viambience::hid::parse_via_get_response(&resp, VIA_ID_COLOR)
                    {
                        if data.len() >= 2 {
                            prior_hs = Some((data[0], data[1]));
                        }
                    }
                }
            }
            Err(e) => {
                println!("GET {name} (0x08 [3, {id}]): failed ({e})");
            }
        }
    }

    let answer = prompt_line(
        "\nSend ONE teal static-color test packet (0x07, NO 0x09 save)? [y/N]: ",
    );
    if answer != "y" && answer != "yes" {
        println!("Skipped color write test.");
        return Ok(());
    }

    sink.set_static_mode()?;
    sink.set_color(128, 255)?;
    println!("Sent static LIGHT_MODE=6 and teal (H=128, S=255) without 0x09.");
    println!(
        "Now power-cycle or unplug/replug your {} and observe the lighting color.",
        device.short_label()
    );

    let verdict = prompt_line(
        "Did the keyboard REVERT to its previous color (r) or PERSIST teal (p)? [r/p/skip]: ",
    );
    let mode = match verdict.as_str() {
        "r" | "reverted" => {
            println!("Result: RAM-only! Safe for real-time streaming.");
            ProbeMode::RamOnly
        }
        "p" | "persisted" => {
            println!("Result: FLASH WRITE detected! Daemon will stay BLOCKED for this PID.");
            if let Some((h, s)) = prior_hs {
                let restore = prompt_line(&format!(
                    "Restore previous color (H={h}, S={s})? [y/N]: "
                ));
                if restore == "y" || restore == "yes" {
                    let _ = sink.set_color(h, s);
                    println!("Restored previous color.");
                }
            }
            ProbeMode::FlashWrite
        }
        _ => {
            println!("Skipped saving probe verdict.");
            return Ok(());
        }
    };

    let note = prompt_line("Optional firmware note (press Enter to leave blank): ");
    config.set_probe_record(
        device.vid,
        device.pid,
        ProbeRecord {
            mode,
            verified_at: iso_like_timestamp(),
            firmware_note: note,
            profile: None,
        },
    );
    config
        .save()
        .map_err(|e| format!("failed to save config.toml: {e}"))?;
    log_line(
        "probe",
        &format!(
            "saved {:04x}:{:04x} mode={} to {}",
            device.vid,
            device.pid,
            mode.as_str(),
            Config::default_path().display()
        ),
    );
    println!(
        "Saved [probe.\"{:04x}:{:04x}\"] mode = \"{}\" to {}",
        device.vid,
        device.pid,
        mode.as_str(),
        Config::default_path().display()
    );
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let list_only = args.iter().any(|a| a == "--list-hid");
    let include_all = args.iter().any(|a| a == "--all");
    let royuan_only = args.iter().any(|a| a == "--probe-royuan");
    let royuan_stream = args.iter().any(|a| a == "--test-royuan-stream");
    let via_color_test = args.iter().any(|a| a == "--test-via-colors");

    let Some(_guard) = SingleInstanceGuard::try_acquire() else {
        eprintln!(
            "VIAmbience is currently running. Quit the tray app first, then re-run viambience-probe."
        );
        std::process::exit(1);
    };

    let api = match HidApi::new() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("HidApi::new failed: {e}");
            std::process::exit(1);
        }
    };

    if list_only {
        print_hid_list(&api, include_all);
        return;
    }

    if via_color_test {
        let avail = available_via_devices(&api);
        if avail.is_empty() {
            println!("No VIA Raw HID interface (0xFF60:0x61) detected.");
            return;
        }
        let cfg = Config::load();
        for d in &avail {
            let profile = cfg.via_profile_for(d.vid, d.pid);
            println!(
                "=== VIA color test: {} ({:04x}:{:04x}) profile={} ===",
                d.short_label(),
                d.vid,
                d.pid,
                profile.short_label()
            );
            let sink = match ViaHidSink::open_with_profile(&api, d, profile) {
                Ok(s) => s,
                Err(e) => {
                    println!("Open error: {e}");
                    continue;
                }
            };
            if let Ok(rb) = sink.read_device_state() {
                println!(
                    "Initial: Ch{} bri={} fx={} H={} S={}",
                    rb.channel_id, rb.brightness, rb.effect, rb.hue, rb.sat
                );
            }
            for id in 1..=6u8 {
                if let Ok(v) = sink.query_value_for(3, id, 400) {
                    println!("  Ch3 id={id}: {:02X?}", &v[..v.len().min(8)]);
                }
            }
            for id in 1..=4u8 {
                if let Ok(v) = sink.query_value_for(2, id, 400) {
                    println!("  Ch2 id={id}: {:02X?}", &v[..v.len().min(8)]);
                }
            }
            // Clean reset on Ch3: speed=0, FX=6 (LIGHT_MODE), bri=8, PURE RED (H=0, S=255)
            let mut sp0 = [0u8; viambience::hid::VIA_REPORT_LEN];
            sp0[1] = viambience::hid::VIA_CMD_CUSTOM_SET_VALUE;
            sp0[2] = 3;
            sp0[3] = 3;
            sp0[4] = 0;
            let _ = sink.write_packet(&sp0);
            std::thread::sleep(std::time::Duration::from_millis(300));
            let _ = sink.write_packet(&viambience::hid::build_set_effect_packet_for(3, 6));
            std::thread::sleep(std::time::Duration::from_millis(300));
            let _ = sink.write_packet(&viambience::hid::build_set_brightness_packet_for(3, 8, 9));
            std::thread::sleep(std::time::Duration::from_millis(300));
            let _ = sink.write_packet(&viambience::hid::build_set_color_packet_for(3, 0, 255));
            std::thread::sleep(std::time::Duration::from_millis(300));
            println!("  >> Sent clean Ch3: speed=0, FX=6, bri=8, PURE RED (H=0, S=255)");
            for id in 1..=4u8 {
                if let Ok(v) = sink.query_value_for(3, id, 400) {
                    println!("     readback Ch3 id={id}: {:02X?}", &v[..v.len().min(6)]);
                }
            }
        }
        return;
    }

    if royuan_only || royuan_stream {
        let devices = available_royuan_devices(&api);
        if devices.is_empty() {
            println!("No ROYUAN command interface (0xFFFF:0x0002) detected.");
            return;
        }
        for d in devices {
            println!(
                "=== {} ROYUAN probe: {} ({:04x}:{:04x}) ===",
                if royuan_stream { "Stream test" } else { "Read-only" },
                d.short_label(),
                d.vid,
                d.pid
            );
            let mut sink = match RoyuanHidSink::open_candidate(&api, &d) {
                Ok(s) => s,
                Err(e) => {
                    println!("Open error: {e}");
                    continue;
                }
            };
            match sink.read_device_state() {
                Ok(rb) => {
                    println!(
                        "Initial: id={} mode={} speed={} bri={} flags={} RGB=({}, {}, {})",
                        rb.device_id, rb.mode, rb.speed, rb.brightness, rb.flags, rb.r, rb.g, rb.b
                    );
                    if !royuan_stream {
                        continue;
                    }
                    if let Err(e) = sink.enter_screen_sync_mode() {
                        println!("enter_screen_sync_mode FAILED: {e}");
                        continue;
                    }
                    match sink.read_device_state() {
                        Ok(rb2) => println!(
                            "After Mode 21: mode={} speed={} bri={} flags={} RGB=({}, {}, {})",
                            rb2.mode, rb2.speed, rb2.brightness, rb2.flags, rb2.r, rb2.g, rb2.b
                        ),
                        Err(e) => println!("Readback after Mode 21 FAILED: {e}"),
                    }
                    println!("Streaming SET_SCREEN_COLOR (0x0E) at 20 Hz for 8 seconds (BLUE -> CYAN -> GREEN -> YELLOW -> RED)...");
                    let stops = [(0u8, 0u8, 255u8), (0, 255, 255), (0, 255, 0), (255, 255, 0), (255, 0, 0)];
                    let mut ok = 0u32;
                    let mut err = 0u32;
                    let total = 160u32;
                    for i in 0..total {
                        let seg = ((i as usize) * (stops.len() - 1)) / (total as usize);
                        let seg_start = (seg * (total as usize)) / (stops.len() - 1);
                        let seg_end = (((seg + 1) * (total as usize)) / (stops.len() - 1)).max(seg_start + 1);
                        let t = (i as usize - seg_start) as f32 / (seg_end - seg_start) as f32;
                        let c0 = stops[seg];
                        let c1 = stops[(seg + 1).min(stops.len() - 1)];
                        let r = (c0.0 as f32 + (c1.0 as f32 - c0.0 as f32) * t).round() as u8;
                        let g = (c0.1 as f32 + (c1.1 as f32 - c0.1 as f32) * t).round() as u8;
                        let b = (c0.2 as f32 + (c1.2 as f32 - c0.2 as f32) * t).round() as u8;
                        match sink.write_screen_color(r, g, b) {
                            Ok(()) => ok += 1,
                            Err(e) => {
                                err += 1;
                                println!("  frame {i} ERR: {e}");
                                break;
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    println!("Stream summary: ok={ok} err={err}");
                }
                Err(e) => println!("Readback error: {e}"),
            }
        }
        return;
    }

    println!("=== VIAmbience HID Probe ===");
    print_hid_list(&api, false);

    let avail = available_via_devices(&api);
    if avail.is_empty() {
        eprintln!(
            "\nNo VIA Raw HID interface (0xFF60:0x61) detected. Check USB cable, 2.4G dongle, or Bluetooth pairing."
        );
        std::process::exit(1);
    }

    let mut config = Config::load();
    for dev in &avail {
        if let Err(e) = run_probe_for_device(&api, dev, &mut config) {
            eprintln!("Probe error on {}: {e}", dev.short_label());
        }
    }
}
