use super::{Collector, Every};
use crate::model::{Process, Snapshot};
use std::collections::HashMap;
use std::time::Instant;
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows::Win32::System::Threading::{GetActiveProcessorCount, ALL_PROCESSOR_GROUPS};

#[repr(C)]
#[derive(Clone, Copy)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

// Native SYSTEM_PROCESS_INFORMATION prefix, through PrivatePageCount (private committed bytes).
#[repr(C)]
#[derive(Clone, Copy)]
struct ProcessInfo {
    next_entry_offset: u32,
    number_of_threads: u32,
    working_set_private_size: i64,
    hard_fault_count: u32,
    number_of_threads_high_watermark: u32,
    cycle_time: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    image_name: UnicodeString,
    base_priority: i32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
    handle_count: u32,
    session_id: u32,
    unique_process_key: usize,
    peak_virtual_size: usize,
    virtual_size: usize,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_page_count: usize,
}

pub fn collector() -> Box<dyn Collector> {
    Box::new(ProcessCollector {
        buffer: vec![0; 8192],
        previous: HashMap::new(),
        last: None,
        logical_cpus: unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) },
    })
}

struct Previous {
    cpu: i64,
    seen: bool,
}

struct ProcessCollector {
    buffer: Vec<u64>,
    previous: HashMap<(u32, i64), Previous>,
    last: Option<Instant>,
    logical_cpus: u32,
}

impl ProcessCollector {
    fn query(&mut self) -> Option<usize> {
        for _ in 0..4 {
            let bytes = self.buffer.len().checked_mul(8).and_then(|n| u32::try_from(n).ok())?;
            let mut returned = 0u32;
            let status = unsafe {
                NtQuerySystemInformation(
                    SystemProcessInformation,
                    self.buffer.as_mut_ptr().cast(),
                    bytes,
                    &mut returned,
                )
            };
            if status.is_ok() {
                return (returned <= bytes && returned as usize >= std::mem::size_of::<ProcessInfo>())
                    .then_some(returned as usize);
            }
            if status.0 != 0xC0000004u32 as i32 {
                return None;
            }
            let wanted = (returned as usize).max(bytes as usize * 2).checked_add(65536)?;
            if wanted > 64 * 1024 * 1024 {
                return None;
            }
            let words = wanted.div_ceil(8);
            self.buffer.try_reserve(words.saturating_sub(self.buffer.len())).ok()?;
            self.buffer.resize(words, 0);
        }
        None
    }
}

impl Collector for ProcessCollector {
    fn name(&self) -> &'static str {
        "processes"
    }
    fn every(&self) -> Every {
        Every::PanelOnly
    }

    fn sample(&mut self, snap: &mut Snapshot, panel_open: bool) {
        snap.top_cpu.clear();
        snap.top_memory.clear();
        if !panel_open {
            self.previous = HashMap::new();
            self.last = None;
            return;
        }
        let Some(length) = self.query() else {
            self.previous.clear();
            self.last = None;
            return;
        };
        let now = Instant::now();
        let elapsed = self.last.map(|last| now.duration_since(last).as_secs_f64());
        for previous in self.previous.values_mut() {
            previous.seen = false;
        }
        let bytes = unsafe { std::slice::from_raw_parts(self.buffer.as_ptr().cast::<u8>(), length) };
        let mut offset = 0usize;
        while let Some(record) = bytes.get(offset..).and_then(|tail| tail.get(..std::mem::size_of::<ProcessInfo>())) {
            let process = unsafe { std::ptr::read_unaligned(record.as_ptr().cast::<ProcessInfo>()) };
            if let Ok(pid) = u32::try_from(process.unique_process_id) {
                if pid != 0 {
                    let name = image_name(bytes, process.image_name).unwrap_or(&[]);
                    offer(&mut snap.top_memory, pid, process.private_page_count as f64, name);
                    if let Some(time) = process.kernel_time.checked_add(process.user_time).filter(|time| *time >= 0) {
                        let key = (pid, process.create_time);
                        if let (Some(previous), Some(elapsed)) = (self.previous.get(&key), elapsed) {
                            if let Some(percent) = cpu_percent(previous.cpu, time, elapsed, self.logical_cpus) {
                                offer(&mut snap.top_cpu, pid, percent, name);
                            }
                        }
                        self.previous.insert(key, Previous { cpu: time, seen: true });
                    }
                }
            }
            let next = process.next_entry_offset as usize;
            if next == 0 {
                break;
            }
            if next < std::mem::size_of::<ProcessInfo>() {
                break;
            }
            let Some(next_offset) = offset.checked_add(next).filter(|next| *next < length) else { break };
            offset = next_offset;
        }
        self.previous.retain(|_, previous| previous.seen);
        self.last = Some(now);
    }
}

fn image_name(bytes: &[u8], name: UnicodeString) -> Option<&[u16]> {
    let length = name.length as usize;
    let address = name.buffer as usize;
    let base = bytes.as_ptr() as usize;
    if length == 0 || !length.is_multiple_of(2) || name.length > name.maximum_length || !address.is_multiple_of(2) {
        return None;
    }
    let start = address.checked_sub(base)?;
    bytes.get(start..start.checked_add(length)?)?;
    Some(unsafe { std::slice::from_raw_parts(name.buffer, length / 2) })
}

fn cpu_percent(previous: i64, current: i64, elapsed: f64, logical_cpus: u32) -> Option<f64> {
    if previous < 0 || !elapsed.is_finite() || elapsed <= 0.0 || logical_cpus == 0 {
        return None;
    }
    let delta = current.checked_sub(previous)?;
    if delta < 0 {
        return None;
    }
    Some((delta as f64 / 10_000_000.0 / elapsed / logical_cpus as f64 * 100.0).clamp(0.0, 100.0))
}

fn offer(rows: &mut Vec<Process>, pid: u32, value: f64, name: &[u16]) {
    if !value.is_finite() || value < 0.0 {
        return;
    }
    let index =
        rows.iter().position(|row| value > row.value || (value == row.value && pid < row.pid)).unwrap_or(rows.len());
    if index >= 5 {
        return;
    }
    if rows.len() == 5 {
        rows.pop();
    }
    let name = if name.is_empty() {
        if pid == 4 {
            "Sistema".to_string()
        } else {
            format!("PID {pid}")
        }
    } else {
        String::from_utf16_lossy(name)
    };
    rows.insert(index, Process { name, pid, value });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_process_prefix_matches_windows_x64_layout() {
        assert_eq!(std::mem::size_of::<ProcessInfo>(), 208);
        assert_eq!(std::mem::offset_of!(ProcessInfo, user_time), 40);
        assert_eq!(std::mem::offset_of!(ProcessInfo, kernel_time), 48);
        assert_eq!(std::mem::offset_of!(ProcessInfo, image_name), 56);
        assert_eq!(std::mem::offset_of!(ProcessInfo, private_page_count), 200);
    }

    #[test]
    fn cpu_is_percent_of_all_logical_processors() {
        assert_eq!(cpu_percent(10_000_000, 30_000_000, 2.0, 4), Some(25.0));
        assert_eq!(cpu_percent(30, 10, 2.0, 4), None);
        assert_eq!(cpu_percent(0, 10, 0.0, 4), None);
        assert_eq!(cpu_percent(0, 10, 2.0, 0), None);
        assert_eq!(cpu_percent(0, 10, f64::NAN, 4), None);
        assert_eq!(cpu_percent(0, i64::MAX, 1.0, 1), Some(100.0));
    }

    #[test]
    fn top_five_is_bounded_sorted_and_ties_are_stable() {
        let mut rows = Vec::new();
        for (pid, value) in [(8, 8.0), (1, 1.0), (7, 7.0), (2, 2.0), (6, 6.0), (3, 3.0), (5, 5.0), (4, 5.0)] {
            offer(&mut rows, pid, value, &[65]);
        }
        assert_eq!(rows.iter().map(|row| row.pid).collect::<Vec<_>>(), vec![8, 7, 6, 4, 5]);
        offer(&mut rows, 9, f64::NAN, &[]);
        assert_eq!(rows.len(), 5);
    }

    #[test]
    fn image_names_reject_external_and_odd_pointers() {
        let buffer = [65u16, 66, 0];
        let bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), 6) };
        assert_eq!(
            image_name(bytes, UnicodeString { length: 4, maximum_length: 6, buffer: buffer.as_ptr() }),
            Some(&buffer[..2])
        );
        assert_eq!(image_name(bytes, UnicodeString { length: 4, maximum_length: 6, buffer: std::ptr::null() }), None);
        assert_eq!(image_name(bytes, UnicodeString { length: 3, maximum_length: 6, buffer: buffer.as_ptr() }), None);
    }
}
