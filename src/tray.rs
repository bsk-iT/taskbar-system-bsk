//! Native notification-area icon. MIT; no extra window or sampling thread.
use crate::{model::Snapshot, render, settings};
use std::cell::Cell;
use std::mem::{size_of, zeroed};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, SM_CXSMICON, WM_APP};

pub const WM_CALLBACK: u32 = WM_APP + 3;
pub const SELECT: u32 = NIN_SELECT;
pub const KEY_SELECT: u32 = NIN_SELECT | NINF_KEY;
const ID: u32 = 1;
thread_local! { static PRESENT: Cell<bool> = const { Cell::new(false) }; }

pub fn is_present() -> bool {
    PRESENT.with(Cell::get)
}

pub unsafe fn update(controller: HWND, snapshot: &Snapshot, light: bool) {
    let dpi = GetDpiForWindow(controller).max(96);
    let size = GetSystemMetricsForDpi(SM_CXSMICON, dpi).max(16);
    let icon = render::icon(snapshot, settings::bar_mode(), settings::thresholds(), size, light);
    if icon.is_null() {
        return;
    }
    let mut data: NOTIFYICONDATAW = zeroed();
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = controller;
    data.uID = ID;
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
    data.uCallbackMessage = WM_CALLBACK;
    data.hIcon = icon;
    let text = render::tooltip(snapshot);
    set_tip(&mut data.szTip, &text);
    let present = is_present();
    let ok = Shell_NotifyIconW(if present { NIM_MODIFY } else { NIM_ADD }, &data) != 0;
    if ok && !present {
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        if Shell_NotifyIconW(NIM_SETVERSION, &data) == 0 {
            Shell_NotifyIconW(NIM_DELETE, &data);
            PRESENT.with(|p| p.set(false));
            DestroyIcon(icon);
            return;
        }
    }
    PRESENT.with(|p| p.set(ok));
    DestroyIcon(icon);
}

pub unsafe fn remove(controller: HWND) {
    if !is_present() {
        return;
    }
    let mut data: NOTIFYICONDATAW = zeroed();
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = controller;
    data.uID = ID;
    Shell_NotifyIconW(NIM_DELETE, &data);
    forget();
}

pub fn forget() {
    PRESENT.with(|p| p.set(false));
}

pub unsafe fn anchor(controller: HWND) -> Option<RECT> {
    let mut id: NOTIFYICONIDENTIFIER = zeroed();
    id.cbSize = size_of::<NOTIFYICONIDENTIFIER>() as u32;
    id.hWnd = controller;
    id.uID = ID;
    let mut rect: RECT = zeroed();
    (Shell_NotifyIconGetRect(&id, &mut rect) >= 0).then_some(rect)
}

fn set_tip(destination: &mut [u16], text: &str) {
    destination.fill(0);
    let mut used = 0;
    for ch in text.chars() {
        let mut units = [0; 2];
        let encoded = ch.encode_utf16(&mut units);
        if used + encoded.len() >= destination.len() {
            break;
        }
        destination[used..used + encoded.len()].copy_from_slice(encoded);
        used += encoded.len();
    }
}

#[cfg(test)]
mod tests {
    use super::set_tip;
    #[test]
    fn tooltip_is_terminated_without_splitting_surrogates() {
        let mut tip = [99; 4];
        set_tip(&mut tip, "A\u{1F4BB}B");
        assert_eq!(String::from_utf16(&tip[..3]).ok().as_deref(), Some("A\u{1F4BB}"));
        assert_eq!(tip[3], 0);
        let mut short = [99; 2];
        set_tip(&mut short, "\u{1F4BB}");
        assert_eq!(short, [0, 0]);
        set_tip(&mut [], "CPU");
    }
}
