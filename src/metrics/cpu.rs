use super::pdh::{Counter, Query};
use super::Collector;
use crate::model::{CoreKind, Snapshot};
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessorPerformanceInformation};
use windows::Win32::System::SystemInformation::{
    GetLogicalProcessorInformationEx, RelationProcessorCore, GROUP_AFFINITY,
};
use windows::Win32::System::Threading::{GetActiveProcessorCount, ALL_PROCESSOR_GROUPS};

// Layout of SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION; kernel time includes idle time.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CpuTimes {
    idle: i64,
    kernel: i64,
    user: i64,
    reserved: [i64; 2],
    interrupts: u32,
}

pub fn collector() -> Box<dyn Collector> {
    let count = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) } as usize;
    let query = Query::new();
    let performance = query.as_ref().and_then(|q| q.add(r"\Processor Information(*)\% Processor Performance"));
    let frequency = query.as_ref().and_then(|q| q.add(r"\Processor Information(*)\Processor Frequency"));
    Box::new(CpuCollector {
        current: vec![CpuTimes::default(); count.max(1)],
        previous: vec![CpuTimes::default(); count.max(1)],
        previous_count: 0,
        kinds: core_kinds(count),
        query,
        performance,
        frequency,
    })
}

struct CpuCollector {
    current: Vec<CpuTimes>,
    previous: Vec<CpuTimes>,
    previous_count: usize,
    kinds: Vec<CoreKind>,
    query: Option<Query>,
    performance: Option<Counter>,
    frequency: Option<Counter>,
}

impl Collector for CpuCollector {
    fn name(&self) -> &'static str {
        "cpu"
    }

    fn sample(&mut self, snap: &mut Snapshot, _: bool) {
        snap.cpu = None;
        snap.cores.clear();
        snap.core_kinds.clear();
        snap.cpu_mhz = None;
        snap.cpu_temp_c = None;
        if let (Some(query), Some(performance), Some(frequency)) = (&self.query, self.performance, self.frequency) {
            if query.collect() {
                snap.cpu_mhz = average_clock(&query.array(performance), &query.array(frequency));
            }
        }
        let mut returned = 0u32;
        let Some(bytes) =
            self.current.len().checked_mul(std::mem::size_of::<CpuTimes>()).and_then(|n| u32::try_from(n).ok())
        else {
            return;
        };
        let status = unsafe {
            NtQuerySystemInformation(
                SystemProcessorPerformanceInformation,
                self.current.as_mut_ptr().cast(),
                bytes,
                &mut returned,
            )
        };
        let size = std::mem::size_of::<CpuTimes>();
        let count = returned as usize / size;
        if status.is_err() || !(returned as usize).is_multiple_of(size) || count == 0 || count > self.current.len() {
            self.previous_count = 0;
            return;
        }
        if count == self.previous_count {
            let mut busy = 0u64;
            let mut total = 0u64;
            for (current, previous) in self.current[..count].iter().zip(&self.previous[..count]) {
                let Some((used, elapsed)) = cpu_delta(*previous, *current) else {
                    snap.cores.clear();
                    break;
                };
                snap.cores.push((used as f64 * 100.0 / elapsed as f64) as f32);
                busy = busy.saturating_add(used);
                total = total.saturating_add(elapsed);
            }
            if snap.cores.len() == count && total > 0 {
                snap.cpu = Some((busy as f64 * 100.0 / total as f64) as f32);
                snap.core_kinds.extend((0..count).map(|i| self.kinds.get(i).copied().unwrap_or_default()));
            }
        }
        std::mem::swap(&mut self.current, &mut self.previous);
        self.previous_count = count;
    }
}

fn cpu_delta(previous: CpuTimes, current: CpuTimes) -> Option<(u64, u64)> {
    let kernel = u64::try_from(current.kernel.checked_sub(previous.kernel)?).ok()?;
    let user = u64::try_from(current.user.checked_sub(previous.user)?).ok()?;
    let idle = u64::try_from(current.idle.checked_sub(previous.idle)?).ok()?;
    let total = kernel.checked_add(user)?;
    if total == 0 || idle > total {
        return None;
    }
    Some((total - idle, total))
}

fn average_clock(performance: &[(String, f64)], frequency: &[(String, f64)]) -> Option<u32> {
    let mut sum = 0.0;
    let mut count = 0u32;
    for (name, mhz) in frequency {
        let Some((group, index)) = name.split_once(',') else { continue };
        if group.parse::<u16>().is_err() || index.parse::<u16>().is_err() {
            continue;
        }
        let Some((_, percent)) = performance.iter().find(|(instance, _)| instance == name) else { continue };
        let clock = mhz * percent / 100.0;
        if !mhz.is_finite() || *mhz <= 0.0 || !clock.is_finite() || clock < 0.0 {
            continue;
        }
        sum += clock;
        count += 1;
    }
    (count > 0).then(|| (sum / count as f64).round() as u32)
}

fn classify(classes: &[Option<u8>]) -> Vec<CoreKind> {
    let minimum = classes.iter().flatten().min();
    let maximum = classes.iter().flatten().max();
    classes
        .iter()
        .map(|class| match (class, minimum, maximum) {
            (Some(class), Some(low), Some(high)) if low != high => {
                if class == high {
                    CoreKind::Performance
                } else {
                    CoreKind::Efficiency
                }
            }
            _ => CoreKind::Unknown,
        })
        .collect()
}

fn core_kinds(count: usize) -> Vec<CoreKind> {
    let mut length = 0u32;
    unsafe {
        let _ = GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut length);
    }
    if length == 0 {
        return vec![CoreKind::Unknown; count];
    }
    let mut buffer = vec![0u64; (length as usize).div_ceil(8)];
    if unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, Some(buffer.as_mut_ptr().cast()), &mut length) }
        .is_err()
        || length as usize > buffer.len() * 8
    {
        return vec![CoreKind::Unknown; count];
    }
    let bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), length as usize) };
    let mut classes = vec![None; count];
    let mut offset = 0usize;
    while let Some(header) = bytes.get(offset..).and_then(|tail| tail.get(..32)) {
        let size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        let Some(record) = bytes.get(offset..).and_then(|tail| tail.get(..size)).filter(|record| record.len() >= 32)
        else {
            break;
        };
        let groups = u16::from_le_bytes([header[30], header[31]]) as usize;
        for group_index in 0..groups {
            let start = 32 + group_index * std::mem::size_of::<GROUP_AFFINITY>();
            let Some(mask_bytes) =
                record.get(start..).and_then(|tail| tail.get(..std::mem::size_of::<GROUP_AFFINITY>()))
            else {
                break;
            };
            let affinity = unsafe { std::ptr::read_unaligned(mask_bytes.as_ptr().cast::<GROUP_AFFINITY>()) };
            let base: usize = (0..affinity.Group).map(|group| unsafe { GetActiveProcessorCount(group) } as usize).sum();
            for bit in 0..usize::BITS as usize {
                if affinity.Mask & (1usize << bit) != 0 {
                    if let Some(class) = classes.get_mut(base + bit) {
                        *class = Some(header[9]);
                    }
                }
            }
        }
        offset += size;
    }
    classify(&classes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_cpu_record_matches_windows_layout() {
        assert_eq!(std::mem::size_of::<CpuTimes>(), 48);
    }

    #[test]
    fn delta_subtracts_idle_from_kernel_and_rejects_resets() {
        let previous = CpuTimes { idle: 10, kernel: 20, user: 5, ..Default::default() };
        let current = CpuTimes { idle: 30, kernel: 50, user: 15, ..Default::default() };
        assert_eq!(cpu_delta(previous, current), Some((20, 40)));
        assert_eq!(cpu_delta(current, previous), None);
        assert_eq!(cpu_delta(current, current), None);
    }

    #[test]
    fn clocks_match_instances_and_ignore_totals() {
        let perf = vec![("0,0".into(), 150.0), ("0,1".into(), 50.0), ("_Total".into(), 100.0)];
        let base = vec![("0,1".into(), 2000.0), ("0,0".into(), 2000.0), ("_Total".into(), 9000.0)];
        assert_eq!(average_clock(&perf, &base), Some(2000));
        assert_eq!(average_clock(&[], &base), None);
    }

    #[test]
    fn homogeneous_and_unknown_cores_are_not_efficiency_cores() {
        assert_eq!(classify(&[Some(0), Some(0), None]), vec![CoreKind::Unknown; 3]);
        assert_eq!(
            classify(&[Some(0), Some(1), None]),
            vec![CoreKind::Efficiency, CoreKind::Performance, CoreKind::Unknown]
        );
    }
}
