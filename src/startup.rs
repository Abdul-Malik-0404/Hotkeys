#![allow(dead_code)]

use std::path::Path;

use anyhow::Result;

pub fn format_windows_run_command(exe_path: &Path) -> String {
    format!("\"{}\" --minimized", exe_path.display())
}

pub fn format_macos_launch_agent_plist(exe_path: &Path) -> String {
    let escaped = exe_path
        .display()
        .to_string()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>com.hotkeys.app</string>
  <key>ProgramArguments</key>
  <array>
    <string>{}</string>
    <string>--minimized</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
</dict>
</plist>
"#,
        escaped
    )
}

#[cfg(target_os = "windows")]
mod imp {
    use super::format_windows_run_command;
    use anyhow::{bail, Context, Result};
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    const HKEY_CURRENT_USER: *mut c_void = 0x8000_0001usize as *mut c_void;
    const KEY_READ: u32 = 0x20019;
    const KEY_SET_VALUE: u32 = 0x0002;
    const REG_SZ: u32 = 1;
    const ERROR_SUCCESS: i32 = 0;
    const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const VALUE_NAME: &str = "Hotkeys";

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            h_key: *mut c_void,
            lp_sub_key: *const u16,
            ul_options: u32,
            sam_desired: u32,
            phk_result: *mut *mut c_void,
        ) -> i32;
        fn RegCreateKeyExW(
            h_key: *mut c_void,
            lp_sub_key: *const u16,
            reserved: u32,
            lp_class: *mut u16,
            dw_options: u32,
            sam_desired: u32,
            lp_security_attributes: *const c_void,
            phk_result: *mut *mut c_void,
            lpdw_disposition: *mut u32,
        ) -> i32;
        fn RegQueryValueExW(
            h_key: *mut c_void,
            lp_value_name: *const u16,
            lp_reserved: *mut u32,
            lp_type: *mut u32,
            lp_data: *mut u8,
            lpcb_data: *mut u32,
        ) -> i32;
        fn RegSetValueExW(
            h_key: *mut c_void,
            lp_value_name: *const u16,
            reserved: u32,
            dw_type: u32,
            lp_data: *const u8,
            cb_data: u32,
        ) -> i32;
        fn RegDeleteValueW(h_key: *mut c_void, lp_value_name: *const u16) -> i32;
        fn RegCloseKey(h_key: *mut c_void) -> i32;
    }

    fn wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn is_startup_enabled() -> bool {
        let subkey = wide_null(RUN_SUBKEY);
        let value = wide_null(VALUE_NAME);
        let mut hkey: *mut c_void = null_mut();
        let status =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) };
        if status != ERROR_SUCCESS || hkey.is_null() {
            return false;
        }
        let mut cb_data: u32 = 0;
        let query = unsafe {
            RegQueryValueExW(
                hkey,
                value.as_ptr(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut cb_data,
            )
        };
        unsafe {
            RegCloseKey(hkey);
        }
        query == ERROR_SUCCESS && cb_data > 0
    }

    pub fn set_startup_enabled(enabled: bool) -> Result<()> {
        let subkey = wide_null(RUN_SUBKEY);
        let value = wide_null(VALUE_NAME);
        let mut hkey: *mut c_void = null_mut();
        let mut disposition: u32 = 0;

        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_SET_VALUE,
                null(),
                &mut hkey,
                &mut disposition,
            )
        };
        if status != ERROR_SUCCESS || hkey.is_null() {
            bail!("Failed to open Windows Run registry key (code {})", status);
        }

        let res = if enabled {
            let exe = std::env::current_exe().context("Could not determine current exe path")?;
            let cmd = format_windows_run_command(&exe);
            let data = wide_null(&cmd);
            let byte_len = (data.len() * std::mem::size_of::<u16>()) as u32;
            let write_status = unsafe {
                RegSetValueExW(
                    hkey,
                    value.as_ptr(),
                    0,
                    REG_SZ,
                    data.as_ptr().cast::<u8>(),
                    byte_len,
                )
            };
            if write_status != ERROR_SUCCESS {
                Err(anyhow::anyhow!(
                    "Failed to write startup registry value (code {})",
                    write_status
                ))
            } else {
                log::info!("Enabled launch on Windows startup: {}", cmd);
                Ok(())
            }
        } else {
            let del_status = unsafe { RegDeleteValueW(hkey, value.as_ptr()) };
            // ERROR_FILE_NOT_FOUND (2) is fine if it was already removed.
            if del_status != ERROR_SUCCESS && del_status != 2 {
                Err(anyhow::anyhow!(
                    "Failed to remove startup registry value (code {})",
                    del_status
                ))
            } else {
                log::info!("Disabled launch on Windows startup");
                Ok(())
            }
        };

        unsafe {
            RegCloseKey(hkey);
        }
        res
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::format_macos_launch_agent_plist;
    use anyhow::{Context, Result};
    use std::fs;
    use std::path::PathBuf;

    fn plist_path() -> Result<PathBuf> {
        let home = dirs::home_dir().context("Could not determine macOS home directory")?;
        Ok(home
            .join("Library")
            .join("LaunchAgents")
            .join("com.hotkeys.app.plist"))
    }

    pub fn is_startup_enabled() -> bool {
        plist_path().map(|p| p.exists()).unwrap_or(false)
    }

    pub fn set_startup_enabled(enabled: bool) -> Result<()> {
        let path = plist_path()?;
        if enabled {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).with_context(|| {
                    format!("Failed to create LaunchAgents dir {}", parent.display())
                })?;
            }
            let exe = std::env::current_exe().context("Could not determine executable path")?;
            let content = format_macos_launch_agent_plist(&exe);
            fs::write(&path, content)
                .with_context(|| format!("Failed to write LaunchAgent {}", path.display()))?;
            log::info!("Enabled macOS LaunchAgent at {}", path.display());
        } else if path.exists() {
            fs::remove_file(&path)
                .with_context(|| format!("Failed to remove LaunchAgent {}", path.display()))?;
            log::info!("Disabled macOS LaunchAgent at {}", path.display());
        }
        Ok(())
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
mod imp {
    use anyhow::Result;

    pub fn is_startup_enabled() -> bool {
        false
    }

    pub fn set_startup_enabled(enabled: bool) -> Result<()> {
        log::info!("Startup toggle requested (enabled={}) on stub OS", enabled);
        Ok(())
    }
}

pub fn is_startup_enabled() -> bool {
    imp::is_startup_enabled()
}

pub fn set_startup_enabled(enabled: bool) -> Result<()> {
    imp::set_startup_enabled(enabled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_format_windows_run_command() {
        let path = PathBuf::from(r"C:\Program Files\Hotkeys\hotkeys.exe");
        assert_eq!(
            format_windows_run_command(&path),
            r#""C:\Program Files\Hotkeys\hotkeys.exe" --minimized"#
        );
    }

    #[test]
    fn test_format_macos_launch_agent_plist() {
        let path = PathBuf::from("/Applications/Hotkeys.app/Contents/MacOS/hotkeys");
        let plist = format_macos_launch_agent_plist(&path);
        assert!(plist.contains("<string>com.hotkeys.app</string>"));
        assert!(plist.contains("<string>/Applications/Hotkeys.app/Contents/MacOS/hotkeys</string>"));
        assert!(plist.contains("<string>--minimized</string>"));
        assert!(plist.contains("<true/>"));
    }
}
