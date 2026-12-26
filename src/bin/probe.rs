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
