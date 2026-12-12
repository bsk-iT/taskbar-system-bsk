//! Native, UI-thread-owned dashboard. All public functions run on the bar's message thread.
mod draw;
mod layout;

use crate::{actions, model, settings, worker};
use std::{
    cell::RefCell,
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
    sync::LazyLock,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{GetMonitorInfoW, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONEAREST},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        Input::KeyboardAndMouse::*,
        Shell::{SHAppBarMessage, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETTASKBARPOS, APPBARDATA},
        WindowsAndMessaging::*,
    },
};

struct Panel {
    hwnd: HWND,
    anchor: RECT,
    surface: Option<draw::Surface>,
    dpi: u32,
    scroll: i32,
    max_scroll: i32,
    focus: usize,
    opened: Instant,
}

/// The click that opens the panel lands on the taskbar, which Explorer re-activates right after
/// we show the panel. Deactivation inside this window retries taking the foreground instead of
/// closing; after it, losing focus closes the panel like any flyout.
const OPEN_GRACE: Duration = Duration::from_millis(600);
const FOREGROUND_TIMER: usize = 1;

/// True while a deactivation should be answered with a foreground retry.
fn in_open_grace() -> bool {
    PANEL.with(|slot| slot.try_borrow().is_ok_and(|p| p.as_ref().is_some_and(|p| p.opened.elapsed() < OPEN_GRACE)))
}

thread_local! { static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) }; }
static CLASS: LazyLock<Vec<u16>> = LazyLock::new(|| unsafe {
    let name: Vec<u16> = "BskSystemMonitorPanel\0".encode_utf16().collect();
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: GetModuleHandleW(null()),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        lpszClassName: name.as_ptr(),
        ..zeroed()
    };
    RegisterClassW(&class);
    name
});
/// Opens next to the screen-pixel anchor, away from the taskbar, or closes the existing dashboard.
pub fn toggle(anchor: RECT) {
    if is_open() {
        close();
        return;
    }
    unsafe {
        let name = &*CLASS;
        let title: Vec<u16> = "Monitor do Sistema\0".encode_utf16().collect();
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            name.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            anchor.left,
            anchor.top,
            1,
            1,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if hwnd.is_null() {
            return;
        }
        PANEL.with(|slot| {
            *slot.borrow_mut() = Some(Panel {
                hwnd,
                anchor,
                surface: None,
                dpi: 96,
                scroll: 0,
                max_scroll: 0,
                focus: 0,
                opened: Instant::now(),
            })
        });
        refresh();
        let painted = PANEL.with(|slot| slot.borrow().as_ref().is_some_and(|p| p.surface.is_some()));

        if !painted {
            close();
            return;
        }
        worker::set_panel_open(true);
        ShowWindow(hwnd, SW_SHOWNORMAL);
        SetForegroundWindow(hwnd);
    }
}

/// Reuses the bitmap unless dimensions or monitor DPI change.
pub fn refresh() {
    let state = model::current();
    PANEL.with(|slot| {
        let Ok(mut slot) = slot.try_borrow_mut() else {
            return;
        };
        let Some(panel) = slot.as_mut() else {
            return;
        };
        unsafe {
            let monitor = MonitorFromRect(&panel.anchor, MONITOR_DEFAULTTONEAREST);
            let mut info: MONITORINFO = zeroed();
            info.cbSize = size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                return;
            }
            let (mut dpi, mut dpi_y) = (96, 96);
            if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y) < 0 {
                dpi = 96;
            }
            dpi = dpi.clamp(96, 768);
            let scale = dpi as f32 / 96.0;
            let work = info.rcWork;
            // 12 DIP, same formula as the tray menu so both keep the same gap from the taskbar.
            let gap = 12 * dpi as i32 / 96;
            let a = panel.anchor;
            let anchor = (a.left, a.top, a.right, a.bottom);
            let (free, edge) = free_area(anchor, work, info.rcMonitor);
            let available_width = free.2 - free.0 - 2 * gap;
            let available_height = free.3 - free.1 - 2 * gap;
            if available_width <= 0 || available_height <= 0 {
                return;
            }
            let width = ((layout::WIDTH as f32 * scale).round() as i32).min(available_width);
            let logical_width = (width as f32 / scale).round() as i32;
            let rows = layout::sections(&state.snapshot, logical_width - 2 * layout::PAD);
            let body_height: i32 = rows.iter().map(|r| r.1).sum();
            let full_height = layout::HEADER + body_height + layout::FOOTER;
            let height = ((full_height as f32 * scale).round() as i32).min(available_height);
            let logical_height = (height as f32 / scale).round() as i32;
            panel.max_scroll = (full_height - logical_height).max(0);
            panel.scroll = panel.scroll.clamp(0, panel.max_scroll);
            let recreate =
                panel.dpi != dpi || panel.surface.as_ref().is_none_or(|s| s.width != width || s.height != height);
            if recreate {
                let Some(surface) = draw::Surface::new(width, height, dpi) else {
                    return;
                };
                panel.surface = Some(surface);
                panel.dpi = dpi;
            }
            let (x, y) = layout::position(anchor, (width, height), free, edge, gap);
            if let Some(surface) = panel.surface.as_mut() {
                surface.paint(&state, &rows, panel.scroll, panel.focus);
                if !surface.present(panel.hwnd, x, y) {
                    PostMessageW(panel.hwnd, WM_CLOSE, 0, 0);
                }
            }
        }
    });
}

/// Work area minus the taskbar of this monitor, and the taskbar's edge. Falls back to the whole
/// work area and the anchor's half when the system does not report the bar here.
unsafe fn free_area(anchor: layout::Rect, work: RECT, monitor: RECT) -> (layout::Rect, layout::Edge) {
    let work = (work.left, work.top, work.right, work.bottom);
    let mut bar: APPBARDATA = zeroed();
    bar.cbSize = size_of::<APPBARDATA>() as u32;
    let on_monitor = SHAppBarMessage(ABM_GETTASKBARPOS, &mut bar) != 0
        && bar.rc.left < monitor.right
        && bar.rc.right > monitor.left
        && bar.rc.top < monitor.bottom
        && bar.rc.bottom > monitor.top;
    if !on_monitor {
        return (work, layout::guess_edge(anchor, work));
    }
    let edge = match bar.uEdge {
        ABE_TOP => layout::Edge::Top,
        ABE_LEFT => layout::Edge::Left,
        ABE_RIGHT => layout::Edge::Right,
        _ => layout::Edge::Bottom,
    };
    (layout::free_area(work, (bar.rc.left, bar.rc.top, bar.rc.right, bar.rc.bottom), edge), edge)
}

pub fn close() {
    let panel = PANEL.with(|slot| slot.borrow_mut().take());
    if let Some(panel) = panel {
        worker::set_panel_open(false);
        unsafe {
            DestroyWindow(panel.hwnd);
        }
    }
}

pub fn is_open() -> bool {
    PANEL.with(|slot| slot.try_borrow().is_ok_and(|p| p.is_some()))
}

fn activate(index: usize) {
    match index {
        0 => worker::wake(),
        1 => {
            let mode = settings::bar_mode();
            let modes = settings::BarMode::ALL;
            let next = modes.iter().position(|m| *m == mode).map_or(0, |i| (i + 1) % modes.len());
            settings::set_bar_mode(modes[next]);
            worker::wake();
            refresh();
        }
        2 => actions::open_task_manager(),
        _ => {}
    }
}

fn scroll_by(delta: i32) {
    PANEL.with(|slot| {
        if let Ok(mut slot) = slot.try_borrow_mut() {
            if let Some(p) = slot.as_mut() {
                p.scroll = p.scroll.saturating_add(delta).clamp(0, p.max_scroll);
            }
        }
    });
    refresh();
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CLOSE => {
            let current =
                PANEL.with(|slot| slot.try_borrow().is_ok_and(|p| p.as_ref().is_some_and(|p| p.hwnd == hwnd)));
            if current {
                close();
            }
            return 0;
        }
        WM_ACTIVATE if wparam as u32 & 0xffff == WA_INACTIVE => {
            if in_open_grace() {
                SetTimer(hwnd, FOREGROUND_TIMER, 60, None);
                return 0;
            }
            // Defer teardown: activation can arrive inside a Win32 call made while drawing.
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
            return 0;
        }
        WM_KILLFOCUS => {
            if !in_open_grace() {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            return 0;
        }
        WM_TIMER if wparam == FOREGROUND_TIMER => {
            KillTimer(hwnd, FOREGROUND_TIMER);
            SetForegroundWindow(hwnd);
            return 0;
        }
        WM_KEYDOWN => {
            match wparam as u16 {
                VK_ESCAPE => close(),
                0x52 => worker::wake(),
                0x42 => actions::open_task_manager(),
                VK_TAB => {
                    PANEL.with(|slot| {
                        if let Ok(mut slot) = slot.try_borrow_mut() {
                            if let Some(p) = slot.as_mut() {
                                p.focus = (p.focus + if GetKeyState(VK_SHIFT as i32) < 0 { 2 } else { 1 }) % 3;
                            }
                        }
                    });
                    refresh();
                }
                VK_RETURN | VK_SPACE => {
                    let focus = PANEL.with(|slot| slot.borrow().as_ref().map_or(0, |p| p.focus));
                    activate(focus);
                }
                VK_DOWN => scroll_by(32),
                VK_UP => scroll_by(-32),
                VK_NEXT => scroll_by(240),
                VK_PRIOR => scroll_by(-240),
                VK_HOME => scroll_by(i32::MIN),
                VK_END => scroll_by(i32::MAX),
                _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
            }
            return 0;
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as u16) as i16 as i32;
            scroll_by(-delta * 48 / 120);
            return 0;
        }
        WM_LBUTTONUP => {
            let hit = PANEL.with(|slot| {
                let slot = slot.borrow();
                let p = slot.as_ref()?;
                let surface = p.surface.as_ref()?;
                let scale = p.dpi as f32 / 96.0;
                let x = (((lparam as u32 & 0xffff) as u16) as i16 as f32 / scale).round() as i32;
                let y = ((((lparam as u32 >> 16) as u16) as i16) as f32 / scale).round() as i32;
                let width = (surface.width as f32 / scale).round() as i32;
                let height = (surface.height as f32 / scale).round() as i32;
                if x >= width - 49 && x < width - 18 && (17..49).contains(&y) {
                    return Some(0);
                }
                let footer = height - layout::FOOTER;
                if (footer + 12..footer + 46).contains(&y) {
                    let content = width - 2 * layout::PAD;
                    let half = (content - 10) / 2;
                    if (layout::PAD..layout::PAD + half).contains(&x) {
                        return Some(1);
                    }
                    if (layout::PAD + half + 10..width - layout::PAD).contains(&x) {
                        return Some(2);
                    }
                }
                None
            });
            if let Some(index) = hit {
                activate(index);
            }
            return 0;
        }
        WM_DPICHANGED => {
            refresh();
            return 0;
        }
        WM_ERASEBKGND => return 1,
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
