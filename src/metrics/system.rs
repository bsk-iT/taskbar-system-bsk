use super::pdh::{Counter, Query};
use super::Collector;
use crate::model::Snapshot;
use std::time::{Duration, Instant};
use windows::core::PWSTR;
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::SystemInformation::{ComputerNameDnsHostname, GetComputerNameExW, GetTickCount64};

pub fn collector() -> Box<dyn Collector> {
    let query = Query::new();
    let queue = query.as_ref().and_then(|q| q.add(r"\System\Processor Queue Length"));
    let mut buffer = [0u16; 256];
    let mut length = buffer.len() as u32;
    let hostname =
        if unsafe { GetComputerNameExW(ComputerNameDnsHostname, PWSTR(buffer.as_mut_ptr()), &mut length) }.is_ok() {
            buffer.get(..length as usize).map(String::from_utf16_lossy).unwrap_or_default()
        } else {
            String::new()
        };
    Box::new(SystemCollector { query, queue, hostname, load: [0.0; 3], last: None })
}

struct SystemCollector {
    query: Option<Query>,
    queue: Option<Counter>,
    hostname: String,
    load: [f64; 3],
    last: Option<Instant>,
}

impl Collector for SystemCollector {
    fn name(&self) -> &'static str {
        "system"
    }

    fn sample(&mut self, snap: &mut Snapshot, _: bool) {
        snap.hostname.clone_from(&self.hostname);
        snap.uptime = Duration::from_millis(unsafe { GetTickCount64() });
        let mut info =
            PERFORMANCE_INFORMATION { cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32, ..Default::default() };
        let available =
            unsafe { GetPerformanceInfo(&mut info, std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32) }.is_ok();
        snap.processes = available.then_some(info.ProcessCount);
        snap.threads = available.then_some(info.ThreadCount);
        snap.load = None;
        let Some(query) = &self.query else { return };
        if !query.collect() {
            return;
        }
        let Some(queue) = self.queue.and_then(|counter| query.value(counter)) else { return };
        if !queue.is_finite() || queue < 0.0 {
            return;
        }
        let now = Instant::now();
        if let Some(last) = self.last {
            if let Some(load) = ema(self.load, queue, now.duration_since(last).as_secs_f64()) {
                self.load = load;
                snap.load = Some(load.map(|v| v as f32));
            }
        }
        self.last = Some(now);
    }
}

fn ema(previous: [f64; 3], queue: f64, elapsed_secs: f64) -> Option<[f64; 3]> {
    if !queue.is_finite()
        || queue < 0.0
        || !elapsed_secs.is_finite()
        || elapsed_secs < 0.0
        || previous.iter().any(|v| !v.is_finite() || *v < 0.0)
    {
        return None;
    }
    let mut next = previous;
    for (value, period) in next.iter_mut().zip([60.0, 300.0, 900.0]) {
        let decay = (-elapsed_secs / period).exp();
        *value = *value * decay + queue * (1.0 - decay);
    }
    Some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_uses_real_elapsed_time_and_linux_decay() {
        let minute = ema([0.0; 3], 4.0, 60.0).expect("valid queue");
        assert!((minute[0] - 4.0 * (1.0 - (-1.0f64).exp())).abs() < 1e-12);
        assert!(minute[0] > minute[1] && minute[1] > minute[2]);
        let split = ema(ema([0.0; 3], 4.0, 13.0).expect("valid queue"), 4.0, 47.0).expect("valid queue");
        for i in 0..3 {
            assert!((split[i] - minute[i]).abs() < 1e-12);
        }
        assert_eq!(ema(minute, 0.0, 0.0), Some(minute));
        assert_eq!(ema(minute, -1.0, 2.0), None);
        assert_eq!(ema(minute, 1.0, f64::NAN), None);
    }
}
