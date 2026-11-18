//! The data the collectors fill and the UI draws: one live [`Snapshot`] plus a short
//! [`History`] for the charts. Every value a machine cannot provide is `None` and is drawn
//! as "—", never as a false 0.

use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// Samples kept per chart. At the open-panel refresh (2 s) this is the omarchy "2 MIN" window.
pub const HISTORY_LEN: usize = 60;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum CoreKind {
    #[default]
    Unknown,
    /// Intel hybrid performance core.
    Performance,
    /// Intel hybrid efficiency core.
    Efficiency,
}

/// Used/total in bytes.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Usage {
    pub used: u64,
    pub total: u64,
}

impl Usage {
    /// 0..=100, or None when `total` is 0.
    pub fn percent(&self) -> Option<f32> {
        (self.total > 0).then(|| (self.used as f64 * 100.0 / self.total as f64).clamp(0.0, 100.0) as f32)
    }
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Network {
    /// Adapter alias shown in the panel, e.g. "Wi-Fi".
    pub interface: String,
    /// True when picked from the default route (omarchy's "auto").
    pub automatic: bool,
    pub down_bps: f64,
    pub up_bps: f64,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct DiskIo {
    /// Physical disks summed, e.g. "nvme0" style label: "Disco 0" or the model when known.
    pub label: String,
    pub read_bps: f64,
    pub write_bps: f64,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Volume {
    /// Display label, e.g. "C: Sistema" or "D:".
    pub label: String,
    pub usage: Usage,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Gpu {
    pub name: String,
    pub util: Option<f32>,
    pub temp_c: Option<f32>,
    pub vram: Option<Usage>,
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Process {
    pub name: String,
    pub pid: u32,
    /// CPU % of the whole machine, or bytes of private memory, depending on the list.
    pub value: f64,
}

/// The latest value of everything. Collectors overwrite only their own fields.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Snapshot {
    pub hostname: String,
    pub uptime: Duration,
    /// omarchy shows Linux load average; Windows has none, so this is an exponential moving
    /// average of the processor queue length over 1/5/15 minutes (same idea, same scale).
    pub load: Option<[f32; 3]>,

    pub cpu: Option<f32>,
    pub cores: Vec<f32>,
    /// Same length as `cores` when known, else empty.
    pub core_kinds: Vec<CoreKind>,
    pub cpu_mhz: Option<u32>,
    pub cpu_temp_c: Option<f32>,
    pub processes: Option<u32>,
    pub threads: Option<u32>,

    pub memory: Option<Usage>,
    /// Page file.
    pub swap: Option<Usage>,

    pub network: Option<Network>,
    pub disk: Option<DiskIo>,
    /// NVMe/SSD temperature of the system disk, when the drive reports it.
    pub disk_temp_c: Option<f32>,
    pub volumes: Vec<Volume>,

    pub gpu: Option<Gpu>,
    pub battery: Option<Battery>,

    /// Filled only while the panel is open.
    pub top_cpu: Vec<Process>,
    pub top_memory: Vec<Process>,
}

impl Snapshot {
    /// The headline temperature for the TEMP tile and the bar's Temp mode: CPU when a sensor
    /// exists, else GPU, else the system disk. Returns the value and its source label.
    pub fn headline_temp(&self) -> Option<(f32, &'static str)> {
        self.cpu_temp_c
            .map(|t| (t, "CPU"))
            .or_else(|| self.gpu.as_ref().and_then(|g| g.temp_c).map(|t| (t, "GPU")))
            .or_else(|| self.disk_temp_c.map(|t| (t, "Disco")))
    }
}

/// A fixed-size ring buffer: allocated once, never grows.
#[derive(Clone, Debug)]
pub struct Series {
    values: [f32; HISTORY_LEN],
    start: usize,
    len: usize,
}

impl Default for Series {
    fn default() -> Self {
        Self { values: [0.0; HISTORY_LEN], start: 0, len: 0 }
    }
}

impl Series {
    pub fn push(&mut self, v: f32) {
        let end = (self.start + self.len) % HISTORY_LEN;
        self.values[end] = v;
        if self.len < HISTORY_LEN {
            self.len += 1;
        } else {
            self.start = (self.start + 1) % HISTORY_LEN;
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// Oldest first.
    pub fn iter(&self) -> impl Iterator<Item = f32> + '_ {
        (0..self.len).map(move |i| self.values[(self.start + i) % HISTORY_LEN])
    }
}

/// Chart data, one point per sampler tick. Missing values are pushed as 0 only for series the
/// panel hides when the source is unavailable (e.g. no GPU counter → no GPU chart).
#[derive(Clone, Debug, Default)]
pub struct History {
    pub cpu: Series,
    pub memory: Series,
    pub gpu: Series,
    pub net_down: Series,
    pub net_up: Series,
    pub temp: Series,
    /// Seconds between two points, for the window label ("2 MIN").
    pub tick_secs: u32,
}

impl History {
    pub fn record(&mut self, s: &Snapshot, tick_secs: u32) {
        self.tick_secs = tick_secs;
        self.cpu.push(s.cpu.unwrap_or(0.0));
        self.memory.push(s.memory.and_then(|m| m.percent()).unwrap_or(0.0));
        self.gpu.push(s.gpu.as_ref().and_then(|g| g.util).unwrap_or(0.0));
        let net = s.network.as_ref();
        self.net_down.push(net.map_or(0.0, |n| n.down_bps as f32));
        self.net_up.push(net.map_or(0.0, |n| n.up_bps as f32));
        self.temp.push(s.headline_temp().map_or(0.0, |(t, _)| t));
    }

    /// Time span the charts cover.
    pub fn window(&self) -> Duration {
        Duration::from_secs(u64::from(self.tick_secs) * self.cpu.len() as u64)
    }
}

/// What the UI reads. Updated by the sampler thread.
#[derive(Clone, Debug, Default)]
pub struct State {
    pub snapshot: Snapshot,
    pub history: History,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Replaces the shared state (sampler thread).
pub fn publish(state: State) {
    *lock() = Some(state);
}

/// A copy of the latest state (UI thread). Cheap enough: a few KB, a handful of times a second.
pub fn current() -> State {
    lock().clone().unwrap_or_default()
}

fn lock() -> MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// "1.6 MiB/s"-style rate (1024-based, like omarchy).
pub fn format_rate(bps: f64) -> String {
    format!("{}/s", format_bytes(bps))
}

/// "7.3 GiB"-style size.
pub fn format_bytes(bytes: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = bytes.max(0.0);
    let mut unit = 0;
    while v >= 1024.0 && unit < UNITS.len() - 1 {
        v /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{v:.0} {}", UNITS[0])
    } else {
        format!("{v:.1} {}", UNITS[unit])
    }
}

/// "7D 13H", "3H 05M", "12M" like omarchy's header.
pub fn format_uptime(d: Duration) -> String {
    let m = d.as_secs() / 60;
    let (days, hours, mins) = (m / 1440, (m / 60) % 24, m % 60);
    if days > 0 {
        format!("{days}D {hours}H")
    } else if hours > 0 {
        format!("{hours}H {mins:02}M")
    } else {
        format!("{mins}M")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn series_wraps_and_keeps_order() {
        let mut s = Series::default();
        for i in 0..(HISTORY_LEN + 3) {
            s.push(i as f32);
        }
        assert_eq!(s.len(), HISTORY_LEN);
        assert_eq!(s.iter().next(), Some(3.0));
        assert_eq!(s.iter().last(), Some((HISTORY_LEN + 2) as f32));
    }

    #[test]
    fn usage_percent_handles_zero_total() {
        assert_eq!(Usage { used: 1, total: 0 }.percent(), None);
        assert_eq!(Usage { used: 50, total: 200 }.percent(), Some(25.0));
    }

    #[test]
    fn headline_temp_prefers_cpu_then_gpu_then_disk() {
        let mut s = Snapshot { disk_temp_c: Some(40.0), ..Default::default() };
        assert_eq!(s.headline_temp(), Some((40.0, "Disco")));
        s.gpu = Some(Gpu { temp_c: Some(55.0), ..Default::default() });
        assert_eq!(s.headline_temp(), Some((55.0, "GPU")));
        s.cpu_temp_c = Some(61.0);
        assert_eq!(s.headline_temp(), Some((61.0, "CPU")));
    }

    #[test]
    fn formats_like_omarchy() {
        assert_eq!(format_bytes(512.0), "512 B");
        assert_eq!(format_rate(1.6 * 1024.0 * 1024.0), "1.6 MiB/s");
        assert_eq!(format_uptime(Duration::from_secs((7 * 24 + 13) * 3600)), "7D 13H");
        assert_eq!(format_uptime(Duration::from_secs(3 * 3600 + 5 * 60)), "3H 05M");
        assert_eq!(format_uptime(Duration::from_secs(720)), "12M");
    }
}
