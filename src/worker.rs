//! The sampling thread. It owns the [`Sampler`], publishes each new state through
//! [`model::publish`] and posts [`WM_APP_UPDATE`] to the controller window. The UI never waits
//! on it, so a slow counter can't make Explorer (the taskbar's owner) hang.

use crate::metrics::Sampler;
use crate::{init_com, model, notify, settings};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

/// Posted to the controller window after every published state.
pub const WM_APP_UPDATE: u32 = WM_APP + 1;

static PANEL_OPEN: AtomicBool = AtomicBool::new(false);
static WAKE: OnceLock<Mutex<Sender<()>>> = OnceLock::new();

/// Starts the sampling thread; `controller` receives [`WM_APP_UPDATE`].
pub fn spawn(controller: HWND) {
    let (tx, rx) = mpsc::channel();
    let _ = WAKE.set(Mutex::new(tx));
    let controller = controller as usize;
    std::thread::spawn(move || {
        init_com();
        let mut sampler = Sampler::default();
        let mut alerts = notify::Alerts::default();
        let mut forced = true;
        loop {
            let open = PANEL_OPEN.load(Ordering::Relaxed);
            let tick = tick(open);
            let state = sampler.tick(open, tick, forced).clone();
            alerts.check(&state.snapshot);
            model::publish(state);
            unsafe { PostMessageW(controller as HWND, WM_APP_UPDATE, 0, 0) };
            trim_working_set();
            forced = match rx.recv_timeout(tick) {
                Ok(()) => {
                    while rx.try_recv().is_ok() {}
                    true
                }
                Err(RecvTimeoutError::Timeout) => false,
                Err(RecvTimeoutError::Disconnected) => return,
            };
        }
    });
}

fn tick(panel_open: bool) -> Duration {
    let secs = if panel_open { settings::open_refresh_secs() } else { settings::closed_refresh_secs() };
    Duration::from_secs(u64::from(secs))
}

/// Samples right away ("Atualizar agora", `R` in the panel, resume from sleep).
pub fn wake() {
    if let Some(tx) = WAKE.get() {
        let _ = tx.lock().map(|tx| tx.send(()));
    }
}

/// The panel switches the sampler between its open (fast, with process lists) and closed rates.
pub fn set_panel_open(open: bool) {
    if PANEL_OPEN.swap(open, Ordering::Relaxed) != open && open {
        wake();
    }
}

/// The app is idle between samples, so hand its pages back to Windows until the next one.
fn trim_working_set() {
    unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
}
