use std::path::Path;
use windows::core::{w, PCWSTR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE,
};

const RUN_KEY_PATH: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE_NAME: PCWSTR = w!("VIAmbience");

/// Format the quoted executable path stored in `HKCU\...\Run`.
pub fn format_startup_command(exe_path: &Path) -> String {
    format!("\"{}\"", exe_path.display())
}

fn read_run_value() -> Option<String> {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY_PATH, Some(0), KEY_QUERY_VALUE, &mut hkey)
            .is_err()
        {
            return None;
        }
        let mut val_type = REG_VALUE_TYPE::default();
        let mut size: u32 = 0;
        let query_len = RegQueryValueExW(
            hkey,
            VALUE_NAME,
            None,
            Some(&mut val_type),
            None,
            Some(&mut size),
        );
        if query_len.is_err() || val_type != REG_SZ || size == 0 {
            let _ = RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2)];
        let res = RegQueryValueExW(
            hkey,
            VALUE_NAME,
            None,
            Some(&mut val_type),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut size),
        );
        let _ = RegCloseKey(hkey);
        if res.is_err() {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..end]);
        if s.trim().is_empty() {
            None
        } else {
            Some(s)
        }
    }
}

pub fn is_run_on_startup_enabled() -> bool {
    read_run_value().is_some()
}

pub fn set_run_on_startup(enabled: bool) -> Result<(), String> {
    unsafe {
        let mut hkey = HKEY::default();
        let status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            RUN_KEY_PATH,
            Some(0),
            KEY_SET_VALUE | KEY_QUERY_VALUE,
            &mut hkey,
        );
        if status.is_err() {
            return Err(format!("Failed to open startup registry key: {status:?}"));
        }

        let result = if enabled {
            let exe = match std::env::current_exe() {
                Ok(p) => p,
                Err(e) => {
                    let _ = RegCloseKey(hkey);
                    return Err(format!("Failed to resolve executable path: {e}"));
                }
            };
            let cmd = format_startup_command(&exe);
            let mut wide: Vec<u16> = cmd.encode_utf16().collect();
            wide.push(0);
            let byte_slice = std::slice::from_raw_parts(
                wide.as_ptr() as *const u8,
                wide.len() * std::mem::size_of::<u16>(),
            );
            let s = RegSetValueExW(hkey, VALUE_NAME, Some(0), REG_SZ, Some(byte_slice));
            if s.is_ok() {
                Ok(())
            } else {
                Err(format!("Failed to write startup entry: {s:?}"))
            }
        } else {
            let s = RegDeleteValueW(hkey, VALUE_NAME);
            // ERROR_FILE_NOT_FOUND (2) is fine when already disabled.
            if s.is_ok() || s.0 == 2 {
                Ok(())
            } else {
                Err(format!("Failed to remove startup entry: {s:?}"))
            }
        };

        let _ = RegCloseKey(hkey);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn startup_command_quotes_paths_with_spaces() {
        let p = PathBuf::from(r"C:\Program Files\VIAmbience\VIAmbience.exe");
        assert_eq!(
            format_startup_command(&p),
            "\"C:\\Program Files\\VIAmbience\\VIAmbience.exe\""
        );
    }
}
