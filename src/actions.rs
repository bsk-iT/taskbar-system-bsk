//! Actions shared by the bar, the tray and the panel.

use crate::wide;
use std::ptr::null;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Opens Task Manager (omarchy opens `btop` here: middle click, `B` in the panel).
pub fn open_task_manager() {
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            wide("open").as_ptr(),
            wide("taskmgr.exe").as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        );
    }
}
