use std::mem::size_of;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Ioctl::{
    PropertyStandardQuery, StorageDeviceProperty, StorageDeviceTemperatureProperty, IOCTL_STORAGE_GET_DEVICE_NUMBER,
    IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_DEVICE_DESCRIPTOR, STORAGE_DEVICE_NUMBER, STORAGE_PROPERTY_ID,
    STORAGE_PROPERTY_QUERY, STORAGE_TEMPERATURE_DATA_DESCRIPTOR,
};
use windows::Win32::System::IO::DeviceIoControl;

use super::pdh::{Counter, Query};
use super::Collector;
use crate::model::{DiskIo, Snapshot};

pub fn collector() -> Box<dyn Collector> {
    let query = Query::new();
    let read = query.as_ref().and_then(|q| q.add(r"\PhysicalDisk(_Total)\Disk Read Bytes/sec"));
    let write = query.as_ref().and_then(|q| q.add(r"\PhysicalDisk(_Total)\Disk Write Bytes/sec"));
    let device = system_disk();
    let mut buffer = [0u8; 4096];
    let label = device
        .as_ref()
        .and_then(|device| {
            let length = property(device.0, StorageDeviceProperty, &mut buffer)?;
            model(&buffer[..length])
        })
        .unwrap_or_else(|| "Discos físicos".to_owned());
    Box::new(Disk { query, read, write, device, label, temperature: None, temperature_at: None })
}

struct Device(HANDLE);

impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn open(path: &str) -> Option<Device> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .ok()
        .map(Device)
    }
}

fn system_disk() -> Option<Device> {
    let volume = open(r"\\.\C:")?;
    let mut number = STORAGE_DEVICE_NUMBER::default();
    let mut returned = 0;
    unsafe {
        DeviceIoControl(
            volume.0,
            IOCTL_STORAGE_GET_DEVICE_NUMBER,
            None,
            0,
            Some((&mut number as *mut STORAGE_DEVICE_NUMBER).cast()),
            size_of::<STORAGE_DEVICE_NUMBER>() as u32,
            Some(&mut returned),
            None,
        )
        .ok()?;
    }
    if returned as usize != size_of::<STORAGE_DEVICE_NUMBER>() {
        return None;
    }
    open(&format!(r"\\.\PhysicalDrive{}", number.DeviceNumber))
}

fn property(handle: HANDLE, id: STORAGE_PROPERTY_ID, buffer: &mut [u8]) -> Option<usize> {
    let query = STORAGE_PROPERTY_QUERY { PropertyId: id, QueryType: PropertyStandardQuery, AdditionalParameters: [0] };
    let mut returned = 0;
    let capacity = u32::try_from(buffer.len()).ok()?;
    unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&query as *const STORAGE_PROPERTY_QUERY).cast()),
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some(buffer.as_mut_ptr().cast()),
            capacity,
            Some(&mut returned),
            None,
        )
        .ok()?;
    }
    let length = returned as usize;
    (length > 0 && length <= buffer.len()).then_some(length)
}

fn descriptor_string(buffer: &[u8], offset: u32) -> Option<String> {
    let offset = offset as usize;
    if offset < std::mem::offset_of!(STORAGE_DEVICE_DESCRIPTOR, RawDeviceProperties) {
        return None;
    }
    let tail = buffer.get(offset..)?;
    let end = tail.iter().position(|&byte| byte == 0)?;
    let text = String::from_utf8_lossy(&tail[..end]).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn model(buffer: &[u8]) -> Option<String> {
    if buffer.len() < size_of::<STORAGE_DEVICE_DESCRIPTOR>() {
        return None;
    }
    // IOCTL byte buffers have no struct alignment guarantee.
    let descriptor = unsafe { buffer.as_ptr().cast::<STORAGE_DEVICE_DESCRIPTOR>().read_unaligned() };
    if (descriptor.Size as usize) < size_of::<STORAGE_DEVICE_DESCRIPTOR>() {
        return None;
    }
    let data = &buffer[..buffer.len().min(descriptor.Size as usize)];
    let product = descriptor_string(data, descriptor.ProductIdOffset)?;
    match descriptor_string(data, descriptor.VendorIdOffset) {
        Some(vendor) if !product.starts_with(&vendor) => Some(format!("{vendor} {product}")),
        _ => Some(product),
    }
}

fn temperature(buffer: &[u8]) -> Option<f32> {
    if buffer.len() < size_of::<STORAGE_TEMPERATURE_DATA_DESCRIPTOR>() {
        return None;
    }
    let descriptor = unsafe { buffer.as_ptr().cast::<STORAGE_TEMPERATURE_DATA_DESCRIPTOR>().read_unaligned() };
    if descriptor.InfoCount == 0 || (descriptor.Size as usize) < size_of::<STORAGE_TEMPERATURE_DATA_DESCRIPTOR>() {
        return None;
    }
    let celsius = descriptor.TemperatureInfo[0].Temperature;
    (celsius > 0 && celsius < 120).then_some(celsius as f32)
}

fn valid_rate(value: f64) -> Option<f64> {
    (value.is_finite() && value >= 0.0).then_some(value)
}

struct Disk {
    query: Option<Query>,
    read: Option<Counter>,
    write: Option<Counter>,
    device: Option<Device>,
    label: String,
    temperature: Option<f32>,
    temperature_at: Option<Instant>,
}

impl Collector for Disk {
    fn name(&self) -> &'static str {
        "disk"
    }

    fn sample(&mut self, snap: &mut Snapshot, _: bool) {
        snap.disk = None;
        if let Some(query) = &self.query {
            if query.collect() {
                if let Some((read_bps, write_bps)) = self
                    .read
                    .zip(self.write)
                    .and_then(|(read, write)| Some((valid_rate(query.value(read)?)?, valid_rate(query.value(write)?)?)))
                {
                    snap.disk = Some(DiskIo { label: self.label.clone(), read_bps, write_bps });
                }
            }
        }
        let now = Instant::now();
        if self.temperature_at.is_none_or(|last| now.duration_since(last) >= Duration::from_secs(30)) {
            self.temperature = self.device.as_ref().and_then(|device| {
                let mut buffer = [0u8; 4096];
                let length = property(device.0, StorageDeviceTemperatureProperty, &mut buffer)?;
                temperature(&buffer[..length])
            });
            self.temperature_at = Some(now);
        }
        snap.disk_temp_c = self.temperature;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_rates_are_unavailable_not_idle() {
        assert_eq!(valid_rate(0.0), Some(0.0));
        assert_eq!(valid_rate(4096.0), Some(4096.0));
        assert_eq!(valid_rate(-1.0), None);
        assert_eq!(valid_rate(f64::NAN), None);
        assert_eq!(valid_rate(f64::INFINITY), None);
    }

    #[test]
    fn temperature_checks_size_count_and_sentinels() {
        use windows::Win32::System::Ioctl::STORAGE_TEMPERATURE_INFO;
        let mut buffer = [0u8; size_of::<STORAGE_TEMPERATURE_DATA_DESCRIPTOR>()];
        let size_offset = std::mem::offset_of!(STORAGE_TEMPERATURE_DATA_DESCRIPTOR, Size);
        let count_offset = std::mem::offset_of!(STORAGE_TEMPERATURE_DATA_DESCRIPTOR, InfoCount);
        let temperature_offset = std::mem::offset_of!(STORAGE_TEMPERATURE_DATA_DESCRIPTOR, TemperatureInfo)
            + std::mem::offset_of!(STORAGE_TEMPERATURE_INFO, Temperature);
        buffer[size_offset..size_offset + 4]
            .copy_from_slice(&(size_of::<STORAGE_TEMPERATURE_DATA_DESCRIPTOR>() as u32).to_ne_bytes());
        buffer[count_offset..count_offset + 2].copy_from_slice(&1u16.to_ne_bytes());
        buffer[temperature_offset..temperature_offset + 2].copy_from_slice(&42i16.to_ne_bytes());
        assert_eq!(temperature(&buffer), Some(42.0));
        assert_eq!(temperature(&buffer[..8]), None);
        buffer[count_offset..count_offset + 2].copy_from_slice(&0u16.to_ne_bytes());
        assert_eq!(temperature(&buffer), None);
        buffer[count_offset..count_offset + 2].copy_from_slice(&1u16.to_ne_bytes());
        for invalid in [0, -1, i16::MIN, i16::MAX, 120] {
            buffer[temperature_offset..temperature_offset + 2].copy_from_slice(&invalid.to_ne_bytes());
            assert_eq!(temperature(&buffer), None);
        }
    }

    #[test]
    fn model_checks_offsets_and_null_termination() {
        let header_size = size_of::<STORAGE_DEVICE_DESCRIPTOR>();
        let mut buffer = [0u8; 128];
        let size_offset = std::mem::offset_of!(STORAGE_DEVICE_DESCRIPTOR, Size);
        let vendor_offset = std::mem::offset_of!(STORAGE_DEVICE_DESCRIPTOR, VendorIdOffset);
        let product_offset = std::mem::offset_of!(STORAGE_DEVICE_DESCRIPTOR, ProductIdOffset);
        buffer[size_offset..size_offset + 4].copy_from_slice(&128u32.to_ne_bytes());
        buffer[vendor_offset..vendor_offset + 4].copy_from_slice(&(header_size as u32).to_ne_bytes());
        buffer[product_offset..product_offset + 4].copy_from_slice(&((header_size + 8) as u32).to_ne_bytes());
        buffer[header_size..header_size + 8].copy_from_slice(b"Vendor \0");
        buffer[header_size + 8..header_size + 14].copy_from_slice(b"Drive\0");
        assert_eq!(model(&buffer).as_deref(), Some("Vendor Drive"));
        buffer[product_offset..product_offset + 4].copy_from_slice(&u32::MAX.to_ne_bytes());
        assert_eq!(model(&buffer), None);
        assert_eq!(model(&buffer[..8]), None);
        buffer.fill(b'X');
        assert_eq!(descriptor_string(&buffer, header_size as u32), None);
    }
}
