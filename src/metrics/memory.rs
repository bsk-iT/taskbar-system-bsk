use super::pdh::{Counter, Query};
use super::Collector;
use crate::model::{Snapshot, Usage};
use std::ffi::c_void;
use windows::core::PCWSTR;
use windows::Win32::Foundation::BOOL;
use windows::Win32::System::ProcessStatus::{EnumPageFilesW, ENUM_PAGE_FILE_INFORMATION};
use windows::Win32::System::SystemInformation::{GetSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO};

pub fn collector() -> Box<dyn Collector> {
    let query = Query::new();
    let usage = query.as_ref().and_then(|q| q.add(r"\Paging File(_Total)\% Usage"));
    let mut info = SYSTEM_INFO::default();
    unsafe { GetSystemInfo(&mut info) };
    Box::new(MemoryCollector { query, usage, page_size: info.dwPageSize as u64 })
}

struct MemoryCollector {
    query: Option<Query>,
    usage: Option<Counter>,
    page_size: u64,
}

unsafe extern "system" fn count_pages(context: *mut c_void, info: *mut ENUM_PAGE_FILE_INFORMATION, _: PCWSTR) -> BOOL {
    if let (Some(pages), Some(info)) = ((context as *mut u64).as_mut(), info.as_ref()) {
        *pages = pages.saturating_add(info.TotalSize as u64);
    }
    BOOL(1)
}

impl Collector for MemoryCollector {
    fn name(&self) -> &'static str {
        "memory"
    }

    fn sample(&mut self, snap: &mut Snapshot, _: bool) {
        let mut status =
            MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        snap.memory = unsafe { GlobalMemoryStatusEx(&mut status) }.ok().map(|_| Usage {
            used: status.ullTotalPhys.saturating_sub(status.ullAvailPhys),
            total: status.ullTotalPhys,
        });
        snap.swap = None;
        // PDH measures actual page-file usage, unlike commit charge, which also includes RAM.
        // Enumerate file sizes each tick because Windows can grow a system-managed page file.
        let mut pages = 0u64;
        if unsafe { EnumPageFilesW(Some(count_pages), &mut pages as *mut _ as *mut c_void) }.is_err() {
            return;
        }
        let Some(total) = pages.checked_mul(self.page_size) else { return };
        let Some(query) = &self.query else { return };
        if !query.collect() {
            return;
        }
        snap.swap = self.usage.and_then(|counter| query.value(counter)).and_then(|percent| page_usage(total, percent));
    }
}

fn page_usage(total: u64, percent: f64) -> Option<Usage> {
    if total == 0 || !percent.is_finite() || !(0.0..=100.0).contains(&percent) {
        return None;
    }
    Some(Usage { total, used: ((total as f64 * percent / 100.0).round() as u64).min(total) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_file_percent_is_not_commit_charge() {
        assert_eq!(page_usage(8000, 25.0), Some(Usage { used: 2000, total: 8000 }));
        assert_eq!(page_usage(8000, 0.0), Some(Usage { used: 0, total: 8000 }));
        assert_eq!(page_usage(0, 0.0), None);
        assert_eq!(page_usage(8000, f64::NAN), None);
        assert_eq!(page_usage(8000, 101.0), None);
    }
}
