//! Minimal Performance Data Helper (PDH) wrapper. Each collector owns one [`Query`], adds the
//! counters it needs once, and calls [`Query::collect`] per sample. Rate counters need two
//! collections, so a fresh query reports nothing until its second sample.
//!
//! Counter paths are English (`PdhAddEnglishCounterW`), so they work on any Windows language.

use windows::core::PCWSTR;
use windows::Win32::System::Performance::*;

/// Doubles, not capped at 100: per-engine GPU and multi-core CPU counters can exceed it.
const FMT: PDH_FMT = PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000);

pub struct Query {
    handle: isize,
}

/// A counter added to a [`Query`]; valid while the query lives.
#[derive(Clone, Copy, Debug)]
pub struct Counter(isize);

impl Query {
    pub fn new() -> Option<Self> {
        let mut handle = 0isize;
        (unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut handle) } == 0).then_some(Self { handle })
    }

    /// Adds a counter such as `\PhysicalDisk(_Total)\Disk Read Bytes/sec`, or a wildcard one
    /// such as `\GPU Engine(*)\Utilization Percentage`. None when the counter doesn't exist on
    /// this machine (old drivers, VMs).
    pub fn add(&self, path: &str) -> Option<Counter> {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let mut counter = 0isize;
        let status = unsafe { PdhAddEnglishCounterW(self.handle, PCWSTR(wide.as_ptr()), 0, &mut counter) };
        (status == 0).then_some(Counter(counter))
    }

    /// Takes a new sample of every counter. False on failure (values keep their last state).
    pub fn collect(&self) -> bool {
        unsafe { PdhCollectQueryData(self.handle) == 0 }
    }

    /// Formatted value of a single-instance counter.
    pub fn value(&self, c: Counter) -> Option<f64> {
        let mut v = PDH_FMT_COUNTERVALUE::default();
        let status = unsafe { PdhGetFormattedCounterValue(c.0, FMT, None, &mut v) };
        (status == 0 && v.CStatus == 0).then_some(unsafe { v.Anonymous.doubleValue })
    }

    /// Every instance of a wildcard counter as (instance name, value). Empty when unavailable.
    pub fn array(&self, c: Counter) -> Vec<(String, f64)> {
        unsafe {
            let (mut size, mut count) = (0u32, 0u32);
            let status = PdhGetFormattedCounterArrayW(c.0, FMT, &mut size, &mut count, None);
            if status != PDH_MORE_DATA || size == 0 {
                return Vec::new();
            }
            // u64 storage keeps the item structs aligned.
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(c.0, FMT, &mut size, &mut count, Some(items)) != 0 {
                return Vec::new();
            }
            std::slice::from_raw_parts(items, count as usize)
                .iter()
                .filter(|it| it.FmtValue.CStatus == 0)
                .map(|it| (it.szName.to_string().unwrap_or_default(), it.FmtValue.Anonymous.doubleValue))
                .collect()
        }
    }
}

impl Drop for Query {
    fn drop(&mut self) {
        unsafe {
            let _ = PdhCloseQuery(self.handle);
        }
    }
}
