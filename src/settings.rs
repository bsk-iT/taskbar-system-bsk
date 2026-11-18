//! Registry-backed settings under `HKCU\Software\taskbar-system-bsk`: start with Windows,
//! theme, bar mode, refresh intervals, thresholds and network interface (omarchy's schema).

use crate::wide;
use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::*;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APP_KEY: &str = r"Software\taskbar-system-bsk";
const RUN_VALUE: &str = "TaskbarSystemBsk";

pub fn light_theme() -> bool {
    read_dword(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "SystemUsesLightTheme") == Some(1)
}

pub fn autostart_enabled() -> bool {
    let (k, v) = (wide(RUN_KEY), wide(RUN_VALUE));
    let mut size = 0u32;
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), &mut size)
            == ERROR_SUCCESS
    }
}

pub fn set_autostart(on: bool) {
    let (k, v) = (wide(RUN_KEY), wide(RUN_VALUE));
    unsafe {
        if on {
            let Ok(exe) = std::env::current_exe() else { return };
            let data = wide(&format!("\"{}\"", exe.display()));
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                k.as_ptr(),
                v.as_ptr(),
                REG_SZ,
                data.as_ptr() as *const c_void,
                (data.len() * 2) as u32,
            );
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr());
        }
    }
    write_dword(APP_KEY, "AutostartOptOut", u32::from(!on));
}

/// Release builds register themselves to start with Windows (and refresh the path if the
/// exe moved), unless the user turned it off from the menu.
pub fn ensure_autostart() {
    if cfg!(debug_assertions) || read_dword(APP_KEY, "AutostartOptOut") == Some(1) {
        return;
    }
    set_autostart(true);
}

/// What the bar shows (omarchy `barMode`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BarMode {
    /// CPU and memory on one line, network rates below (default).
    Overview,
    /// Whichever of CPU or memory is under more pressure.
    Adaptive,
    Cpu,
    Memory,
    Gpu,
    Temp,
    Both,
    Icon,
}

impl BarMode {
    pub const ALL: [BarMode; 8] = [
        BarMode::Overview,
        BarMode::Adaptive,
        BarMode::Cpu,
        BarMode::Memory,
        BarMode::Gpu,
        BarMode::Temp,
        BarMode::Both,
        BarMode::Icon,
    ];

    pub fn label(self) -> &'static str {
        match self {
            BarMode::Overview => "CPU + RAM + Rede",
            BarMode::Adaptive => "Adaptativo",
            BarMode::Cpu => "CPU",
            BarMode::Memory => "Memória",
            BarMode::Gpu => "GPU",
            BarMode::Temp => "Temperatura",
            BarMode::Both => "CPU + Memória",
            BarMode::Icon => "Só ícone",
        }
    }
}

pub fn bar_mode() -> BarMode {
    let i = read_dword(APP_KEY, "BarMode").unwrap_or(0) as usize;
    BarMode::ALL.get(i).copied().unwrap_or(BarMode::Overview)
}

pub fn set_bar_mode(mode: BarMode) {
    let i = BarMode::ALL.iter().position(|m| *m == mode).unwrap_or(0);
    write_dword(APP_KEY, "BarMode", i as u32);
}

/// Sampler tick with the panel closed, 2–60 s (default 5).
pub fn closed_refresh_secs() -> u32 {
    read_dword(APP_KEY, "ClosedRefreshSec").unwrap_or(5).clamp(2, 60)
}

/// Sampler tick with the panel open, 1–10 s (default 2).
pub fn open_refresh_secs() -> u32 {
    read_dword(APP_KEY, "OpenRefreshSec").unwrap_or(2).clamp(1, 10)
}

pub fn set_refresh_secs(closed: u32, open: u32) {
    write_dword(APP_KEY, "ClosedRefreshSec", closed.clamp(2, 60));
    write_dword(APP_KEY, "OpenRefreshSec", open.clamp(1, 10));
}

/// Warning and critical thresholds in percent (defaults 80 / 95); critical stays above warning.
pub fn thresholds() -> (u32, u32) {
    let warning = read_dword(APP_KEY, "WarningPercent").unwrap_or(80).clamp(50, 95);
    let critical = read_dword(APP_KEY, "CriticalPercent").unwrap_or(95).clamp(60, 100).max(warning + 1);
    (warning, critical)
}

pub fn set_thresholds(warning: u32, critical: u32) {
    write_dword(APP_KEY, "WarningPercent", warning.clamp(50, 95));
    write_dword(APP_KEY, "CriticalPercent", critical.clamp(60, 100));
}

/// Network adapter alias to follow; None = the adapter of the default route.
pub fn network_interface() -> Option<String> {
    read_string(APP_KEY, "NetworkInterface").filter(|s| !s.trim().is_empty())
}

pub fn set_network_interface(alias: Option<&str>) {
    write_string(APP_KEY, "NetworkInterface", alias.unwrap_or(""));
}

pub fn alerts_enabled() -> bool {
    read_dword(APP_KEY, "Alerts") != Some(0)
}

pub fn set_alerts(on: bool) {
    write_dword(APP_KEY, "Alerts", u32::from(on));
}

const NOTIFICATION_ICON: &[u8] = include_bytes!("../assets/icon-64.png");

/// Registers the AppUserModelID so Windows accepts our toast notifications, with our icon
/// (written to %LOCALAPPDATA%\taskbar-system-bsk\icon.png, since Windows needs a file).
pub fn register_app_id() {
    let key = format!(r"Software\Classes\AppUserModelId\{}", crate::notify::APP_ID);
    write_string(&key, "DisplayName", "taskbar-system-bsk");
    if let Some(dir) = std::env::var_os("LOCALAPPDATA").map(|d| std::path::PathBuf::from(d).join("taskbar-system-bsk"))
    {
        let icon = dir.join("icon.png");
        if std::fs::create_dir_all(&dir).is_ok() && std::fs::write(&icon, NOTIFICATION_ICON).is_ok() {
            write_string(&key, "IconUri", &icon.to_string_lossy());
        }
    }
}

fn write_string(key: &str, name: &str, value: &str) {
    let (k, n, data) = (wide(key), wide(name), wide(value));
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            n.as_ptr(),
            REG_SZ,
            data.as_ptr() as *const c_void,
            (data.len() * 2) as u32,
        );
    }
}

/// Taskbar widget (true) or tray icon (false).
pub fn widget_mode() -> bool {
    read_dword(APP_KEY, "TaskbarWidget") != Some(0)
}

pub fn set_widget_mode(on: bool) {
    write_dword(APP_KEY, "TaskbarWidget", u32::from(on));
}

/// E.g. "Windows 11 24H2 build 26100.2033", for diagnostics.
pub fn windows_version() -> String {
    const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let build: u32 = read_string_in(HKEY_LOCAL_MACHINE, KEY, "CurrentBuild").and_then(|b| b.parse().ok()).unwrap_or(0);
    let ubr = read_dword_in(HKEY_LOCAL_MACHINE, KEY, "UBR").unwrap_or(0);
    let release = read_string_in(HKEY_LOCAL_MACHINE, KEY, "DisplayVersion").unwrap_or_default();
    // ProductName still says "Windows 10" on Windows 11; the build tells them apart.
    let name = if build >= 22000 { "Windows 11" } else { "Windows 10" };
    format!("{name} {release} build {build}.{ubr}")
}

fn read_string(key: &str, name: &str) -> Option<String> {
    read_string_in(HKEY_CURRENT_USER, key, name)
}

fn read_string_in(root: HKEY, key: &str, name: &str) -> Option<String> {
    let (k, n) = (wide(key), wide(name));
    let mut size = 0u32;
    unsafe {
        if RegGetValueW(root, k.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), &mut size) != ERROR_SUCCESS
        {
            return None;
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2)];
        if RegGetValueW(
            root,
            k.as_ptr(),
            n.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr() as *mut c_void,
            &mut size,
        ) != ERROR_SUCCESS
        {
            return None;
        }
        let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

fn read_dword(key: &str, name: &str) -> Option<u32> {
    read_dword_in(HKEY_CURRENT_USER, key, name)
}

fn read_dword_in(root: HKEY, key: &str, name: &str) -> Option<u32> {
    let (k, n) = (wide(key), wide(name));
    let (mut value, mut size) = (0u32, 4u32);
    let r = unsafe {
        RegGetValueW(
            root,
            k.as_ptr(),
            n.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            &mut value as *mut u32 as *mut c_void,
            &mut size,
        )
    };
    (r == ERROR_SUCCESS).then_some(value)
}

fn write_dword(key: &str, name: &str, value: u32) {
    let (k, n) = (wide(key), wide(name));
    unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr(), REG_DWORD, &value as *const u32 as *const c_void, 4);
    }
}
