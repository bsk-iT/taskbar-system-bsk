//! GPU sensors through DXGI, PDH and the vendor-neutral WDDM performance query.

use std::cmp::Reverse;
use windows::Wdk::Graphics::Direct3D::{
    D3DKMTCloseAdapter, D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo, D3DKMT_ADAPTER_PERFDATA,
    D3DKMT_CLOSEADAPTER, D3DKMT_OPENADAPTERFROMLUID, D3DKMT_QUERYADAPTERINFO, KMTQAITYPE_ADAPTERPERFDATA,
};
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory4, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND,
};

use super::pdh::{Counter, Query};
use super::Collector;
use crate::model::{Gpu, Snapshot, Usage};

pub fn collector() -> Box<dyn Collector> {
    let query = Query::new();
    let counter = query.as_ref().and_then(|q| q.add(r"\GPU Engine(*)\Utilization Percentage"));
    // Adapter-wide dedicated memory in use, as Task Manager shows it. DXGI's
    // QueryVideoMemoryInfo only reports this process's own usage.
    let memory = query.as_ref().and_then(|q| q.add(r"\GPU Adapter Memory(*)\Dedicated Usage"));
    let factory = unsafe { CreateDXGIFactory1::<IDXGIFactory4>() }.ok();
    let adapters = factory.as_ref().map(enumerate).unwrap_or_default();
    Box::new(GpuCollector { factory, adapters, chosen: None, query, counter, memory, engines: Vec::new() })
}

struct GpuCollector {
    factory: Option<IDXGIFactory4>,
    adapters: Vec<Adapter>,
    chosen: Option<usize>,
    query: Option<Query>,
    counter: Option<Counter>,
    memory: Option<Counter>,
    engines: Vec<EngineTotal>,
}

struct Adapter {
    name: String,
    luid: LUID,
    dedicated: u64,
    vram_used: Option<u64>,
    sensor: Option<TemperatureSensor>,
    util: Option<f32>,
}

impl Collector for GpuCollector {
    fn name(&self) -> &'static str {
        "gpu"
    }

    fn sample(&mut self, snap: &mut Snapshot, _panel_open: bool) {
        self.refresh_removed_adapter();
        reset_engines(&mut self.engines);
        let mut memory = Vec::new();
        if let Some(query) = &self.query {
            if query.collect() {
                if let Some(counter) = self.counter {
                    for (name, value) in query.array(counter) {
                        add_engine(&mut self.engines, &name, value);
                    }
                }
                if let Some(counter) = self.memory {
                    memory = query.array(counter);
                }
            }
        }
        for adapter in &mut self.adapters {
            let luid = luid_value(adapter.luid);
            adapter.util = busiest_engine(&self.engines, luid);
            adapter.vram_used = memory_of(&memory, luid);
        }
        self.chosen = choose_adapter(self.adapters.iter().map(|a| (a.util.is_some(), a.dedicated)));
        let Some(adapter) = self.chosen.and_then(|i| self.adapters.get(i)) else {
            snap.gpu = None;
            return;
        };
        let gpu = snap.gpu.get_or_insert_with(Gpu::default);
        gpu.name.clone_from(&adapter.name);
        gpu.util = adapter.util;
        gpu.temp_c = adapter.sensor.as_ref().and_then(TemperatureSensor::read);
        gpu.vram = adapter.vram();
    }
}

impl GpuCollector {
    fn refresh_removed_adapter(&mut self) {
        let Some(chosen) = self.chosen.and_then(|i| self.adapters.get(i)) else { return };
        let Some(factory) = &self.factory else { return };
        if unsafe { factory.IsCurrent() }.as_bool() {
            return;
        }
        let Ok(current) = (unsafe { CreateDXGIFactory1::<IDXGIFactory4>() }) else { return };
        // A changed display configuration alone does not justify enumerating every adapter.
        if matches!(unsafe { current.EnumAdapterByLuid::<IDXGIAdapter1>(chosen.luid) },
            Err(error) if error.code() == DXGI_ERROR_NOT_FOUND)
        {
            self.adapters = enumerate(&current);
            self.engines.clear();
            self.chosen = None;
        }
        self.factory = Some(current);
    }
}

fn enumerate(factory: &IDXGIFactory4) -> Vec<Adapter> {
    let mut adapters = Vec::new();
    let mut index = 0u32;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(index) } {
        let Some(next) = index.checked_add(1) else { break };
        index = next;
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else { continue };
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 || (desc.VendorId == 0x1414 && desc.DeviceId == 0x008c)
        {
            continue;
        }
        let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..end]).trim().to_owned();
        adapters.push(Adapter {
            name,
            luid: desc.AdapterLuid,
            dedicated: desc.DedicatedVideoMemory as u64,
            vram_used: None,
            sensor: TemperatureSensor::open(desc.AdapterLuid),
            util: None,
        });
    }
    adapters
}

impl Adapter {
    fn vram(&self) -> Option<Usage> {
        let used = self.vram_used?;
        (self.dedicated > 0).then_some(Usage { used: used.min(self.dedicated), total: self.dedicated })
    }
}

struct TemperatureSensor(u32);

impl TemperatureSensor {
    fn open(luid: LUID) -> Option<Self> {
        let mut request = D3DKMT_OPENADAPTERFROMLUID { AdapterLuid: luid, hAdapter: 0 };
        let status = unsafe { D3DKMTOpenAdapterFromLuid(&mut request) };
        (status.0 >= 0 && request.hAdapter != 0).then(|| Self(request.hAdapter))
    }

    fn read(&self) -> Option<f32> {
        let mut data = D3DKMT_ADAPTER_PERFDATA::default();
        let mut request = D3DKMT_QUERYADAPTERINFO {
            hAdapter: self.0,
            Type: KMTQAITYPE_ADAPTERPERFDATA,
            pPrivateDriverData: (&mut data as *mut D3DKMT_ADAPTER_PERFDATA).cast(),
            PrivateDriverDataSize: std::mem::size_of::<D3DKMT_ADAPTER_PERFDATA>() as u32,
        };
        let status = unsafe { D3DKMTQueryAdapterInfo(&mut request) };
        (status.0 >= 0 && data.Temperature > 0).then_some(data.Temperature as f32 / 10.0)
    }
}

impl Drop for TemperatureSensor {
    fn drop(&mut self) {
        unsafe {
            let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: self.0 });
        }
    }
}

fn luid_value(luid: LUID) -> u64 {
    ((luid.HighPart as u32 as u64) << 32) | luid.LowPart as u64
}

fn luid_of(name: &str) -> Option<u64> {
    let (_, rest) = name.split_once("luid_")?;
    let mut parts = rest.split('_');
    let hex = |part: &str| {
        let value = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X"))?;
        if value.is_empty() || value.len() > 8 || !value.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(value, 16).ok()
    };
    let high = hex(parts.next()?)?;
    let low = hex(parts.next()?)?;
    Some(((high as u64) << 32) | low as u64)
}

/// Dedicated memory in use for one adapter, summed over its physical instances
/// ("luid_0x00000000_0x0000D1C9_phys_0"). None when the counter has no instance for it.
fn memory_of(instances: &[(String, f64)], luid: u64) -> Option<u64> {
    let mut found = false;
    let mut total = 0.0;
    for (name, value) in instances {
        if luid_of(name) == Some(luid) && value.is_finite() && *value >= 0.0 {
            found = true;
            total += value;
        }
    }
    found.then_some(total as u64)
}

struct EngineTotal {
    luid: u64,
    kind: String,
    total: f64,
    seen: bool,
}

fn reset_engines(engines: &mut [EngineTotal]) {
    for engine in engines {
        engine.total = 0.0;
        engine.seen = false;
    }
}

fn add_engine(engines: &mut Vec<EngineTotal>, name: &str, value: f64) {
    if !value.is_finite() {
        return;
    }
    let Some(luid) = luid_of(name) else { return };
    let Some((_, kind)) = name.split_once("_engtype_") else { return };
    // PDH appends #N when instance names collide; it is not part of the engine type.
    let kind = kind.split('#').next().unwrap_or("");
    if kind.is_empty() {
        return;
    }
    if let Some(engine) = engines.iter_mut().find(|e| e.luid == luid && e.kind == kind) {
        engine.total += value.max(0.0);
        engine.seen = true;
    } else {
        engines.push(EngineTotal { luid, kind: kind.to_owned(), total: value.max(0.0), seen: true });
    }
}

fn busiest_engine(engines: &[EngineTotal], luid: u64) -> Option<f32> {
    engines.iter().filter(|e| e.luid == luid && e.seen).map(|e| e.total.clamp(0.0, 100.0) as f32).reduce(f32::max)
}

fn choose_adapter(candidates: impl Iterator<Item = (bool, u64)>) -> Option<usize> {
    candidates
        .enumerate()
        .max_by_key(|(index, (has_util, dedicated))| (*has_util, *dedicated, Reverse(*index)))
        .map(|(index, _)| index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn instance(luid: &str, process: u32, kind: &str) -> String {
        format!("pid_{process}_luid_{luid}_phys_0_eng_0_engtype_{kind}")
    }

    #[test]
    fn sums_dedicated_memory_per_adapter() {
        let rows = vec![
            ("luid_0x00000000_0x0000D1C9_phys_0".to_string(), 1024.0),
            ("luid_0x00000000_0x0000D1C9_phys_1".to_string(), 512.0),
            ("luid_0x00000000_0x0000AAAA_phys_0".to_string(), 9.0),
        ];
        assert_eq!(memory_of(&rows, 0xD1C9), Some(1536));
        assert_eq!(memory_of(&rows, 0xBEEF), None, "no instance means unknown, not 0");
    }

    #[test]
    fn parses_luid_without_losing_high_bits() {
        assert_eq!(luid_of("pid_5_luid_0xffffffff_0x12345678_phys_0"), Some(0xffffffff12345678));
        assert_eq!(luid_of("luid_0X00000001_0XABCDEF01"), Some(0x00000001abcdef01));
        assert_eq!(luid_of("luid_0x0_0x0_phys_0"), Some(0));
        assert_eq!(luid_value(LUID { HighPart: -1, LowPart: 0x12345678 }), 0xffffffff12345678);
        for invalid in ["pid_1", "luid_0x1", "luid_0xz_0x1", "luid_0x1_0x", "luid_0x100000000_0x1", "luid_1_2"] {
            assert_eq!(luid_of(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn sums_processes_by_engine_type_then_takes_busiest_type() {
        let mut engines = Vec::new();
        for (process, kind, value) in [(1, "3D", 30.0), (2, "3D#1", 25.0), (1, "Copy", 40.0), (3, "VideoDecode", 0.0)] {
            add_engine(&mut engines, &instance("0x0_0x1", process, kind), value);
        }
        add_engine(&mut engines, &instance("0x0_0x2", 1, "3D"), 90.0);
        assert_eq!(busiest_engine(&engines, 1), Some(55.0));
        assert_eq!(busiest_engine(&engines, 2), Some(90.0));
        assert_eq!(busiest_engine(&engines, 3), None);
        reset_engines(&mut engines);
        assert_eq!(busiest_engine(&engines, 1), None);
        add_engine(&mut engines, &instance("0x0_0x1", 1, "3D"), 0.0);
        assert_eq!(busiest_engine(&engines, 1), Some(0.0));
    }

    #[test]
    fn clamps_load_and_ignores_unavailable_instances() {
        let mut engines = Vec::new();
        add_engine(&mut engines, "invalid", 99.0);
        add_engine(&mut engines, &instance("0x0_0x1", 1, "3D"), f64::NAN);
        add_engine(&mut engines, &instance("0x0_0x1", 1, "3D"), f64::INFINITY);
        assert_eq!(busiest_engine(&engines, 1), None);
        add_engine(&mut engines, &instance("0x0_0x1", 1, "3D"), -12.0);
        assert_eq!(busiest_engine(&engines, 1), Some(0.0));
        add_engine(&mut engines, &instance("0x0_0x1", 2, "3D"), 140.0);
        assert_eq!(busiest_engine(&engines, 1), Some(100.0));
    }

    #[test]
    fn ranks_counter_presence_before_memory_and_keeps_first_tie() {
        assert_eq!(choose_adapter([(false, 16), (true, 1)].into_iter()), Some(1));
        assert_eq!(choose_adapter([(true, 2), (true, 8)].into_iter()), Some(1));
        assert_eq!(choose_adapter([(false, 2), (false, 8)].into_iter()), Some(1));
        assert_eq!(choose_adapter([(true, 8), (true, 8)].into_iter()), Some(0));
        assert_eq!(choose_adapter(std::iter::empty()), None);
    }
}
