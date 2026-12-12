//! Hidden controller plus a layered taskbar child, recreated after Explorer restarts.
use crate::{actions, diag, model, panel, render, settings, tray, wide, worker};
use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId};
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Shell::{SHAppBarMessage, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETTASKBARPOS, APPBARDATA};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CONTROLLER_CLASS: &str = "TaskbarSystemBskController";
const WIDGET_CLASS: &str = "TaskbarSystemBskWidget";
const WM_APP_MENU: u32 = WM_APP + 2;
const TIMER_PLACE: usize = 1;
const CMD_REFRESH: usize = 1;
const CMD_AUTOSTART: usize = 2;
const CMD_EXIT: usize = 3;
const CMD_ALERTS: usize = 4;
const CMD_COPY: usize = 5;
const CMD_WIDGET: usize = 6;
const CMD_TRAY: usize = 7;
const CMD_NETWORK_AUTO: usize = 8;
const CMD_NETWORK_CURRENT: usize = 9;
const CMD_MODE: usize = 100;
const CMD_CLOSED: usize = 200;
const CMD_OPEN: usize = 220;
const CMD_WARNING: usize = 240;
const CMD_CRITICAL: usize = 260;
const CLOSED_INTERVALS: [u32; 4] = [2, 5, 10, 30];
const OPEN_INTERVALS: [u32; 3] = [1, 2, 5];
const WARNINGS: [u32; 3] = [70, 80, 90];
const CRITICALS: [u32; 3] = [90, 95, 100];

struct App {
    controller: HWND,
    widget: HWND,
    tooltip: HWND,
    tooltip_text: Vec<u16>,
    taskbar_created: u32,
    light: bool,
    size: (i32, i32),
    dpi: u32,
    failed_widget: bool,
    /// Processes owning neighbouring taskbar widgets whose moves we already follow.
    watched: Vec<u32>,
}

thread_local! {
    static APP: RefCell<App> = const { RefCell::new(App {
        controller: null_mut(), widget: null_mut(), tooltip: null_mut(),
        tooltip_text: Vec::new(), taskbar_created: 0, light: false,
        size: (0, 0), dpi: 96, failed_widget: false, watched: Vec::new(),
    }) };
}

// Never hold a RefCell borrow across a Win32 call that can dispatch messages.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> R {
    APP.with(|a| f(&mut a.borrow_mut()))
}

pub fn run() {
    unsafe {
        let mutex = CreateMutexW(null(), 0, wide(r"Local\taskbar-system-bsk").as_ptr());
        if mutex.is_null() {
            return;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(mutex);
            return;
        }
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        settings::ensure_autostart();
        settings::register_app_id();
        diag::start();
        let hinst = GetModuleHandleW(null());
        register(hinst, CONTROLLER_CLASS, controller_proc);
        register(hinst, WIDGET_CLASS, widget_proc);
        let class = wide(CONTROLLER_CLASS);
        let controller = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.as_ptr(),
            class.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );
        if controller.is_null() {
            diag::event("ui", "Não foi possível criar a janela de controle.");
            CloseHandle(mutex);
            return;
        }
        with(|a| {
            a.controller = controller;
            a.taskbar_created = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
            a.light = settings::light_theme();
        });
        worker::spawn(controller);
        ensure_surface();
        redraw();
        SetTimer(controller, TIMER_PLACE, 1000, None);
        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        CloseHandle(mutex);
    }
}

pub fn quit_running() {
    unsafe {
        let controller = FindWindowW(wide(CONTROLLER_CLASS).as_ptr(), null());
        if !controller.is_null() {
            PostMessageW(controller, WM_CLOSE, 0, 0);
        }
    }
}

unsafe fn register(
    hinst: HINSTANCE,
    class: &str,
    proc_: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
) {
    let class = wide(class);
    let wc = WNDCLASSW {
        lpfnWndProc: Some(proc_),
        hInstance: hinst,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        lpszClassName: class.as_ptr(),
        ..zeroed()
    };
    RegisterClassW(&wc);
}

unsafe fn find_taskbar() -> HWND {
    FindWindowW(wide("Shell_TrayWnd").as_ptr(), null())
}

unsafe fn drop_widget() {
    let (widget, tip) = with(|a| {
        let result = (a.widget, a.tooltip);
        a.widget = null_mut();
        a.tooltip = null_mut();
        a.size = (0, 0);
        result
    });
    if !tip.is_null() {
        DestroyWindow(tip);
    }
    if !widget.is_null() && IsWindow(widget) != 0 {
        DestroyWindow(widget);
    }
}

unsafe fn taskbar_rect(taskbar: HWND) -> Option<RECT> {
    let mut rect: RECT = zeroed();
    (!taskbar.is_null() && GetWindowRect(taskbar, &mut rect) != 0).then_some(rect)
}

fn horizontal(rect: &RECT) -> bool {
    rect.right.saturating_sub(rect.left) > rect.bottom.saturating_sub(rect.top)
}

unsafe fn ensure_surface() -> bool {
    let taskbar = find_taskbar();
    let rect = taskbar_rect(taskbar);
    let usable = settings::widget_mode() && rect.as_ref().is_some_and(horizontal) && !with(|a| a.failed_widget);
    let widget = with(|a| a.widget);
    if !usable {
        if !widget.is_null() {
            drop_widget();
        }
        return !tray::is_present();
    }
    if !widget.is_null() && IsWindow(widget) != 0 {
        return false;
    }
    drop_widget();
    let widget = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        wide(WIDGET_CLASS).as_ptr(),
        null(),
        WS_CHILD | WS_CLIPSIBLINGS,
        0,
        0,
        1,
        1,
        taskbar,
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    );
    if widget.is_null() {
        with(|a| a.failed_widget = true);
        diag::event("ui", "Widget indisponível; usando a bandeja.");
        return true;
    }
    let controller = with(|a| a.controller);
    let tooltip = create_tooltip(controller, widget);
    with(|a| {
        a.widget = widget;
        a.tooltip = tooltip;
    });
    tray::remove(controller);
    true
}

unsafe fn create_tooltip(owner: HWND, widget: HWND) -> HWND {
    let icc = INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_WIN95_CLASSES };
    InitCommonControlsEx(&icc);
    let tip = CreateWindowExW(
        WS_EX_TOPMOST,
        wide("tooltips_class32").as_ptr(),
        null(),
        WS_POPUP | TTS_NOPREFIX | TTS_ALWAYSTIP,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        owner,
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    );
    if !tip.is_null() {
        let ti = tool_info(widget, owner, null_mut());
        SendMessageW(tip, TTM_ADDTOOLW, 0, &ti as *const _ as LPARAM);
        SendMessageW(tip, TTM_SETMAXTIPWIDTH, 0, 600);
    }
    tip
}

unsafe fn tool_info(widget: HWND, owner: HWND, text: *mut u16) -> TTTOOLINFOW {
    let mut ti: TTTOOLINFOW = zeroed();
    ti.cbSize = size_of::<TTTOOLINFOW>() as u32;
    ti.uFlags = TTF_IDISHWND | TTF_SUBCLASS;
    ti.hwnd = owner;
    ti.uId = widget as usize;
    ti.lpszText = text;
    ti
}

unsafe fn redraw() {
    let state = model::current();
    let (widget, controller, light) = with(|a| (a.widget, a.controller, a.light));
    if widget.is_null() || IsWindow(widget) == 0 {
        tray::update(controller, &state.snapshot, light);
        return;
    }
    let taskbar = find_taskbar();
    let Some(rect) = taskbar_rect(taskbar) else {
        return;
    };
    let dpi = GetDpiForWindow(taskbar).max(96);
    let size = render::draw(
        widget,
        &state.snapshot,
        settings::bar_mode(),
        settings::thresholds(),
        dpi,
        rect.bottom - rect.top,
        light,
    );
    if size.0 == 0 {
        with(|a| a.failed_widget = true);
        drop_widget();
        tray::update(controller, &state.snapshot, light);
        return;
    }
    let (tip, text) = with(|a| {
        a.size = size;
        a.dpi = dpi;
        a.tooltip_text = wide(&render::tooltip(&state.snapshot));
        (a.tooltip, a.tooltip_text.as_mut_ptr())
    });
    if !tip.is_null() {
        let ti = tool_info(widget, controller, text);
        SendMessageW(tip, TTM_UPDATETIPTEXTW, 0, &ti as *const _ as LPARAM);
    }
    place();
}

unsafe fn place() {
    let (widget, (width, height), dpi) = with(|a| (a.widget, a.size, a.dpi));
    if widget.is_null() || IsWindow(widget) == 0 {
        return;
    }
    let taskbar = find_taskbar();
    let Some(rect) = taskbar_rect(taskbar) else {
        return;
    };
    if height != (rect.bottom - rect.top).clamp(1, 512) || dpi != GetDpiForWindow(taskbar).max(96) {
        redraw();
        return;
    }
    let mut notify_rect: RECT = zeroed();
    let notify = FindWindowExW(taskbar, null_mut(), wide("TrayNotifyWnd").as_ptr(), null());
    let right =
        if !notify.is_null() && GetWindowRect(notify, &mut notify_rect) != 0 && notify_rect.right > notify_rect.left {
            notify_rect.left
        } else {
            rect.right
        };
    let children = taskbar_children(taskbar);
    // The taskbar's own XAML host is a full-width child; real widgets are small.
    let others = foreign_widgets(&children, widget, (rect.right - rect.left) / 3);
    follow_neighbours(&children, widget);
    let margin = 4 * dpi as i32 / 96;
    let right = ordered_right(right, OWN_RANK, &others, width + margin);
    let x = (right - rect.left - width - margin).max(0);
    let mut current: RECT = zeroed();
    GetWindowRect(widget, &mut current);
    if current.left - rect.left != x
        || current.top != rect.top
        || current.right - current.left != width
        || current.bottom - current.top != height
        || !above_content(&children, widget)
        || IsWindowVisible(widget) == 0
    {
        SetWindowPos(widget, HWND_TOP, x, 0, width, height, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

/// Taskbar children in z-order. EnumChildWindows snapshots the list before calling back, so a
/// sibling raising itself mid-walk cannot make us skip it (a FindWindowEx walk would, and we
/// then drew on top of the widget we failed to see).
unsafe fn taskbar_children(taskbar: HWND) -> Vec<HWND> {
    unsafe extern "system" fn collect(hwnd: HWND, list: LPARAM) -> BOOL {
        (*(list as *mut Vec<HWND>)).push(hwnd);
        1
    }
    let mut list: Vec<HWND> = Vec::new();
    if !taskbar.is_null() {
        EnumChildWindows(taskbar, Some(collect), &mut list as *mut Vec<HWND> as LPARAM);
    }
    list.retain(|&h| GetParent(h) == taskbar);
    list
}

/// True when we sit above the taskbar's XAML content. Other widgets may stay above us: forcing
/// HWND_TOP every tick fights them for the first slot forever.
unsafe fn above_content(children: &[HWND], own: HWND) -> bool {
    let bridge = wide("Windows.UI.Composition.DesktopWindowContentBridge");
    let mut class = [0u16; 64];
    for &child in children {
        if child == own {
            return true;
        }
        let len = GetClassNameW(child, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
        if class[..len] == bridge[..bridge.len() - 1] {
            return false;
        }
    }
    false
}

/// Re-places us the moment a neighbouring widget moves, resizes, shows or hides, instead of
/// overlapping it until the next 1 s tick. The hook is scoped to that widget's process, so it
/// stays silent otherwise.
unsafe fn follow_neighbours(children: &[HWND], own: HWND) {
    unsafe extern "system" fn moved(_: HWINEVENTHOOK, _: u32, hwnd: HWND, object: i32, child: i32, _: u32, _: u32) {
        if object == OBJID_WINDOW
            && child == CHILDID_SELF as i32
            && !hwnd.is_null()
            && GetParent(hwnd) == find_taskbar()
        {
            place();
        }
    }
    for &child in children {
        if child == own || GetWindowLongW(child, GWL_EXSTYLE) as u32 & WS_EX_LAYERED == 0 {
            continue;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(child, &mut pid);
        let mut explorer = 0;
        GetWindowThreadProcessId(GetParent(child), &mut explorer);
        if pid == 0 || pid == explorer || pid == GetCurrentProcessId() || with(|a| a.watched.contains(&pid)) {
            continue;
        }
        let hook = SetWinEventHook(
            EVENT_OBJECT_SHOW,
            EVENT_OBJECT_LOCATIONCHANGE,
            null_mut(),
            Some(moved),
            pid,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        if !hook.is_null() {
            with(|a| a.watched.push(pid));
        }
    }
}

/// BSK widgets that share the slot next to the notification area, in a fixed order from it
/// (ordered_right). taskbar-radio-atlas-bsk keeps the same list.
const PEERS: [&str; 2] = ["TaskbarSystemBskWidget", "TaskbarRadioAtlasBskWidget"];
const OWN_RANK: usize = 0;

/// Screen-x spans of other apps' layered children of the taskbar (battery widgets, network
/// meters...), which sit next to the notification area exactly where we do, and each one's
/// rank in PEERS when it is a BSK widget.
unsafe fn foreign_widgets(children: &[HWND], own: HWND, max_width: i32) -> Vec<(i32, i32, Option<usize>)> {
    let mut spans = Vec::new();
    let mut class = [0u16; 64];
    for &child in children {
        let mut r: RECT = zeroed();
        let layered = GetWindowLongW(child, GWL_EXSTYLE) as u32 & WS_EX_LAYERED != 0;
        if child != own
            && layered
            && IsWindowVisible(child) != 0
            && GetWindowRect(child, &mut r) != 0
            && r.right > r.left
            && r.right - r.left <= max_width
        {
            let len = GetClassNameW(child, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
            let name = String::from_utf16_lossy(&class[..len]);
            spans.push((r.left, r.right, PEERS.iter().position(|p| *p == name)));
        }
    }
    spans
}

/// Right edge for our widget. Widgets that change width (a station name, a faster network
/// rate) used to race for the first free slot next to the notification area and swap places.
/// BSK widgets now keep a fixed order: one ranked nearer the notification area always bounds
/// us (we go left of it, even if it is momentarily on our left), one ranked farther is left
/// alone (it moves left of us). Other apps' widgets are avoided first-fit, as before.
fn ordered_right(mut right: i32, own_rank: usize, others: &[(i32, i32, Option<usize>)], span: i32) -> i32 {
    let mut avoid = Vec::with_capacity(others.len());
    for &(left, end, rank) in others {
        match rank {
            Some(rank) if rank > own_rank => {}
            Some(_) => {
                right = right.min(left);
                avoid.push((left, end));
            }
            None => avoid.push((left, end)),
        }
    }
    free_right(right, &avoid, span)
}

/// Moves left from the notification area until the `span` pixels we need overlap no other
/// widget, so two taskbar widgets never draw on top of each other even with gaps between them.
fn free_right(mut right: i32, others: &[(i32, i32)], span: i32) -> i32 {
    while let Some(&(left, _)) = others.iter().find(|&&(l, r)| l < right && r > right - span) {
        right = left;
    }
    right
}

unsafe fn anchor() -> RECT {
    let (widget, controller) = with(|a| (a.widget, a.controller));
    let mut rect: RECT = zeroed();
    if !widget.is_null() && GetWindowRect(widget, &mut rect) != 0 {
        return rect;
    }
    if let Some(rect) = tray::anchor(controller) {
        return rect;
    }
    let mut point: POINT = zeroed();
    GetCursorPos(&mut point);
    RECT { left: point.x, right: point.x + 1, top: point.y, bottom: point.y + 1 }
}

/// Popup menus follow the taskbar theme, like the system's own tray menus. Win32 menus have no
/// public dark mode: uxtheme ordinals 135 (SetPreferredAppMode) and 136 (FlushMenuThemes) are
/// what Explorer and Notepad++ use. Missing on old builds: the menu then stays light.
unsafe fn apply_menu_theme(light: bool) {
    type SetPreferredAppMode = unsafe extern "system" fn(i32) -> i32;
    type FlushMenuThemes = unsafe extern "system" fn();
    // GetModuleHandleW first: LoadLibraryW on every menu would add a reference each time.
    let name = wide("uxtheme.dll");
    let mut uxtheme = GetModuleHandleW(name.as_ptr());
    if uxtheme.is_null() {
        uxtheme = LoadLibraryW(name.as_ptr());
    }
    if uxtheme.is_null() {
        return;
    }
    let (Some(set_mode), Some(flush)) = (GetProcAddress(uxtheme, 135 as _), GetProcAddress(uxtheme, 136 as _)) else {
        return;
    };
    const FORCE_DARK: i32 = 2;
    const FORCE_LIGHT: i32 = 3;
    type Proc = unsafe extern "system" fn() -> isize;
    std::mem::transmute::<Proc, SetPreferredAppMode>(set_mode)(if light { FORCE_LIGHT } else { FORCE_DARK });
    std::mem::transmute::<Proc, FlushMenuThemes>(flush)();
}

/// Where the menu opens: like the system tray flyouts, away from the taskbar edge (down from a
/// top taskbar, up from a bottom one) with a gap, never over the bar. rcExclude keeps that gap
/// when Windows has to flip the menu to fit the screen.
unsafe fn menu_anchor(hwnd: HWND, point: POINT) -> (i32, i32, u32, RECT) {
    let mut bar: APPBARDATA = zeroed();
    bar.cbSize = size_of::<APPBARDATA>() as u32;
    if SHAppBarMessage(ABM_GETTASKBARPOS, &mut bar) == 0 {
        let none = RECT { left: point.x, top: point.y, right: point.x, bottom: point.y };
        return (point.x, point.y, TPM_BOTTOMALIGN | TPM_RIGHTALIGN, none);
    }
    // The taskbar's DPI: ABM_GETTASKBARPOS leaves hWnd null, so the handle comes from find_taskbar().
    let taskbar = find_taskbar();
    let gap = 12 * GetDpiForWindow(if taskbar.is_null() { hwnd } else { taskbar }).max(96) as i32 / 96;
    let mut exclude = bar.rc;
    match bar.uEdge {
        ABE_TOP => {
            exclude.bottom += gap;
            (point.x, exclude.bottom, TPM_TOPALIGN | TPM_RIGHTALIGN | TPM_VERTICAL, exclude)
        }
        ABE_LEFT => {
            exclude.right += gap;
            (exclude.right, point.y, TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_HORIZONTAL, exclude)
        }
        ABE_RIGHT => {
            exclude.left -= gap;
            (exclude.left, point.y, TPM_RIGHTALIGN | TPM_BOTTOMALIGN | TPM_HORIZONTAL, exclude)
        }
        _ => {
            exclude.top -= gap;
            (point.x, exclude.top, TPM_BOTTOMALIGN | TPM_RIGHTALIGN | TPM_VERTICAL, exclude)
        }
    }
}

unsafe fn menu_item(menu: HMENU, id: usize, text: &str, checked: bool) {
    AppendMenuW(menu, MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED }, id, wide(text).as_ptr());
}

unsafe fn submenu(menu: HMENU, text: &str) -> HMENU {
    let child = CreatePopupMenu();
    if !child.is_null() {
        AppendMenuW(menu, MF_POPUP, child as usize, wide(text).as_ptr());
    }
    child
}

unsafe fn choices(menu: HMENU, base: usize, values: &[u32], current: u32, suffix: &str) {
    for (i, value) in values.iter().enumerate() {
        menu_item(menu, base + i, &format!("{value}{suffix}"), false);
    }
    if let Some(i) = values.iter().position(|v| *v == current) {
        CheckMenuRadioItem(menu, base as u32, (base + values.len() - 1) as u32, (base + i) as u32, MF_BYCOMMAND);
    }
}

unsafe fn show_menu(hwnd: HWND, point: Option<POINT>) {
    let state = model::current();
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let mode = settings::bar_mode();
    let active = render::effective_mode(&state.snapshot, mode);
    for (i, item) in settings::BarMode::ALL.iter().enumerate() {
        if *item == settings::BarMode::Gpu && render::effective_mode(&state.snapshot, *item) != *item {
            continue;
        }
        menu_item(menu, CMD_MODE + i, item.label(), false);
    }
    let selected = if mode == settings::BarMode::Gpu && active != mode { settings::BarMode::Adaptive } else { mode };
    if let Some(i) = settings::BarMode::ALL.iter().position(|m| *m == selected) {
        CheckMenuRadioItem(
            menu,
            CMD_MODE as u32,
            (CMD_MODE + settings::BarMode::ALL.len() - 1) as u32,
            (CMD_MODE + i) as u32,
            MF_BYCOMMAND,
        );
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    menu_item(menu, CMD_REFRESH, "Atualizar agora", false);
    let interval = submenu(menu, "Intervalo");
    choices(submenu(interval, "Painel fechado"), CMD_CLOSED, &CLOSED_INTERVALS, settings::closed_refresh_secs(), " s");
    choices(submenu(interval, "Painel aberto"), CMD_OPEN, &OPEN_INTERVALS, settings::open_refresh_secs(), " s");
    let (warning, critical) = settings::thresholds();
    let thresholds = submenu(menu, "Limiares");
    choices(submenu(thresholds, "Aviso"), CMD_WARNING, &WARNINGS, warning, "%");
    choices(submenu(thresholds, "Crítico"), CMD_CRITICAL, &CRITICALS, critical, "%");
    let network = submenu(menu, "Interface de rede");
    let configured = settings::network_interface();
    menu_item(network, CMD_NETWORK_AUTO, "Automática", configured.is_none());
    let adapter = state.snapshot.network.as_ref().map(|n| n.interface.as_str());
    if let Some(name) = adapter {
        menu_item(network, CMD_NETWORK_CURRENT, name, configured.as_deref() == Some(name));
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    menu_item(menu, CMD_WIDGET, "Mostrar na barra de tarefas", settings::widget_mode());
    menu_item(menu, CMD_TRAY, "Mostrar na bandeja", !settings::widget_mode());
    menu_item(menu, CMD_ALERTS, "Alertas de uso alto", settings::alerts_enabled());
    menu_item(menu, CMD_AUTOSTART, "Iniciar com o Windows", settings::autostart_enabled());
    menu_item(menu, CMD_COPY, "Copiar diagnóstico", false);
    menu_item(menu, CMD_EXIT, "Sair", false);
    let point = point.unwrap_or_else(|| {
        let mut p: POINT = zeroed();
        GetCursorPos(&mut p);
        p
    });
    apply_menu_theme(settings::light_theme());
    let (x, y, align, exclude) = menu_anchor(hwnd, point);
    let params = TPMPARAMS { cbSize: size_of::<TPMPARAMS>() as u32, rcExclude: exclude };
    SetForegroundWindow(hwnd);
    let command = TrackPopupMenuEx(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | align, x, y, hwnd, &params) as usize;
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);
    match command {
        0 => return,
        CMD_REFRESH => worker::wake(),
        CMD_AUTOSTART => settings::set_autostart(!settings::autostart_enabled()),
        CMD_ALERTS => settings::set_alerts(!settings::alerts_enabled()),
        CMD_COPY => {
            if let Some(text) = diag::report() {
                if !set_clipboard(hwnd, &text) {
                    MessageBoxW(
                        hwnd,
                        wide("Não foi possível copiar o diagnóstico. Tente novamente.").as_ptr(),
                        wide("Monitor do sistema").as_ptr(),
                        MB_OK | MB_ICONWARNING,
                    );
                }
            } else {
                MessageBoxW(
                    hwnd,
                    wide("Ainda não há diagnóstico disponível.").as_ptr(),
                    wide("Monitor do sistema").as_ptr(),
                    MB_OK | MB_ICONINFORMATION,
                );
            }
        }
        CMD_EXIT => {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
            return;
        }
        CMD_WIDGET | CMD_TRAY => {
            settings::set_widget_mode(command == CMD_WIDGET);
            with(|a| a.failed_widget = false);
            panel::close();
        }
        CMD_NETWORK_AUTO => settings::set_network_interface(None),
        CMD_NETWORK_CURRENT => settings::set_network_interface(adapter),
        c if (CMD_MODE..CMD_MODE + settings::BarMode::ALL.len()).contains(&c) => {
            if let Some(mode) = settings::BarMode::ALL.get(c - CMD_MODE) {
                settings::set_bar_mode(*mode);
            }
        }
        c if (CMD_CLOSED..CMD_CLOSED + CLOSED_INTERVALS.len()).contains(&c) => {
            if let Some(value) = CLOSED_INTERVALS.get(c - CMD_CLOSED) {
                settings::set_refresh_secs(*value, settings::open_refresh_secs());
            }
        }
        c if (CMD_OPEN..CMD_OPEN + OPEN_INTERVALS.len()).contains(&c) => {
            if let Some(value) = OPEN_INTERVALS.get(c - CMD_OPEN) {
                settings::set_refresh_secs(settings::closed_refresh_secs(), *value);
            }
        }
        c if (CMD_WARNING..CMD_WARNING + WARNINGS.len()).contains(&c) => {
            if let Some(value) = WARNINGS.get(c - CMD_WARNING) {
                settings::set_thresholds(*value, if critical <= *value { 95 } else { critical });
            }
        }
        c if (CMD_CRITICAL..CMD_CRITICAL + CRITICALS.len()).contains(&c) => {
            if let Some(value) = CRITICALS.get(c - CMD_CRITICAL) {
                settings::set_thresholds(if warning >= *value { 80 } else { warning }, *value);
            }
        }
        _ => return,
    }
    ensure_surface();
    redraw();
    panel::refresh();
    worker::wake();
}

unsafe fn set_clipboard(hwnd: HWND, text: &str) -> bool {
    const CF_UNICODETEXT: u32 = 13;
    let units: Vec<u16> =
        text.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().chain(std::iter::once(0)).collect();
    if OpenClipboard(hwnd) == 0 {
        return false;
    }
    let mut ok = false;
    let mem = GlobalAlloc(GMEM_MOVEABLE, units.len() * size_of::<u16>());
    if !mem.is_null() {
        let dst = GlobalLock(mem) as *mut u16;
        if !dst.is_null() {
            std::ptr::copy_nonoverlapping(units.as_ptr(), dst, units.len());
            GlobalUnlock(mem);
            if EmptyClipboard() != 0 {
                ok = !SetClipboardData(CF_UNICODETEXT, mem).is_null();
            }
        }
        if !ok {
            GlobalFree(mem);
        }
    }
    CloseClipboard();
    ok
}

unsafe extern "system" fn controller_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let taskbar_created = with(|a| a.taskbar_created);
    match msg {
        worker::WM_APP_UPDATE => {
            ensure_surface();
            redraw();
            panel::refresh();
        }
        WM_TIMER => {
            if ensure_surface() {
                redraw();
            } else {
                place();
            }
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DPICHANGED => {
            with(|a| a.light = settings::light_theme());
            ensure_surface();
            redraw();
            panel::refresh();
        }
        WM_POWERBROADCAST => {
            if wp == 0x12 {
                worker::wake();
            }
            return 1;
        }
        WM_APP_MENU => {
            let point = if lp == -1 {
                let rect = anchor();
                Some(POINT { x: rect.right, y: rect.top })
            } else {
                None
            };
            show_menu(hwnd, point);
        }
        tray::WM_CALLBACK => match (lp as u32) & 0xFFFF {
            tray::SELECT | tray::KEY_SELECT => panel::toggle(anchor()),
            WM_CONTEXTMENU => {
                let mut point = POINT { x: (wp as u16) as i16 as i32, y: ((wp >> 16) as u16) as i16 as i32 };
                if point.x == -1 && point.y == -1 {
                    let rect = anchor();
                    point = POINT { x: rect.right, y: rect.top };
                }
                show_menu(hwnd, Some(point));
            }
            WM_MBUTTONUP => actions::open_task_manager(),
            _ => {}
        },
        WM_CLOSE => {
            panel::close();
            tray::remove(hwnd);
            drop_widget();
            KillTimer(hwnd, TIMER_PLACE);
            DestroyWindow(hwnd);
        }
        WM_DESTROY => PostQuitMessage(0),
        m if m == taskbar_created && m != 0 => {
            panel::close();
            drop_widget();
            tray::forget();
            with(|a| a.failed_widget = false);
            ensure_surface();
            redraw();
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

unsafe extern "system" fn widget_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_LBUTTONUP => {
            panel::toggle(anchor());
            0
        }
        WM_MBUTTONUP => {
            actions::open_task_manager();
            0
        }
        WM_RBUTTONUP | WM_CONTEXTMENU => {
            PostMessageW(with(|a| a.controller), WM_APP_MENU, 0, if msg == WM_CONTEXTMENU { lp } else { 0 });
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_edge_skips_overlapping_widgets() {
        // Tray at 1000; a battery widget right next to it, another next to that one.
        assert_eq!(free_right(1000, &[(900, 996), (800, 898)], 50), 800);
        // A widget left with a gap after the tray shrank still blocks the space we need.
        assert_eq!(free_right(1000, &[(920, 960)], 100), 920);
        // A window far from the edge doesn't move us.
        assert_eq!(free_right(1000, &[(100, 300)], 100), 1000);
        assert_eq!(free_right(1000, &[], 100), 1000);
    }
    #[test]
    fn peers_keep_a_fixed_order() {
        // The system (rank 0) owns the slot by the tray wherever the radio (rank 1) is, even
        // when the radio grew over it or took the slot first.
        for radio in [(600, 880), (700, 960), (900, 996), (800, 1000)] {
            assert_eq!(ordered_right(1000, 0, &[(radio.0, radio.1, Some(1))], 100), 1000);
        }
        // The radio always goes left of the system, whatever their current places.
        assert_eq!(ordered_right(1000, 1, &[(900, 996, Some(0))], 284), 900);
        assert_eq!(ordered_right(1000, 1, &[(600, 700, Some(0))], 100), 600);
        // Other apps' widgets are still avoided first-fit.
        assert_eq!(ordered_right(1000, 0, &[(950, 1000, None)], 50), 950);
        assert_eq!(ordered_right(1000, 1, &[(950, 1000, None), (850, 946, Some(0))], 50), 850);
    }
    #[test]
    fn vertical_taskbar_uses_tray() {
        assert!(horizontal(&RECT { left: -1920, right: 0, top: 1000, bottom: 1080 }));
        assert!(!horizontal(&RECT { left: 0, right: 80, top: 0, bottom: 1080 }));
        assert!(!horizontal(&RECT { left: 0, right: 0, top: 0, bottom: 0 }));
    }
}
