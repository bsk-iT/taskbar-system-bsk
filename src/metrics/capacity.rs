use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};
use windows::Win32::System::SystemInformation::GetWindowsDirectoryW;

use super::{Collector, Every};
use crate::model::{Snapshot, Usage, Volume};

pub fn collector() -> Box<dyn Collector> {
    let mut directory = [0u16; 260];
    let length = unsafe { GetWindowsDirectoryW(Some(&mut directory)) } as usize;
    let system = if length >= 2 && length < directory.len() && directory[1] == b':' as u16 {
        u8::try_from(directory[0]).ok().filter(u8::is_ascii_alphabetic).map(|c| c.to_ascii_uppercase())
    } else {
        None
    };
    Box::new(Capacity { system: system.unwrap_or(b'C') })
}

struct Capacity {
    system: u8,
}

fn volume_order(letter: u8, system: u8) -> (bool, u8) {
    (letter != system, letter)
}

impl Collector for Capacity {
    fn name(&self) -> &'static str {
        "capacity"
    }

    fn every(&self) -> Every {
        Every::Slow(Duration::from_secs(30))
    }

    fn sample(&mut self, snap: &mut Snapshot, _: bool) {
        let mask = unsafe { GetLogicalDrives() };
        snap.volumes.clear();
        // Never probe A:/B: even querying an empty floppy can spin its motor.
        for index in 2..26u8 {
            if mask & (1u32 << index) == 0 {
                continue;
            }
            let letter = b'A' + index;
            let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
            let path = PCWSTR(root.as_ptr());
            if !matches!(unsafe { GetDriveTypeW(path) }, 2 | 3) {
                continue;
            }
            let (mut free, mut total) = (0u64, 0u64);
            if unsafe { GetDiskFreeSpaceExW(path, None, Some(&mut total), Some(&mut free)) }.is_err()
                || total == 0
                || free > total
            {
                continue;
            }
            let mut name = [0u16; 261];
            let label = if unsafe { GetVolumeInformationW(path, Some(&mut name), None, None, None, None) }.is_ok() {
                let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
                String::from_utf16_lossy(&name[..end])
            } else {
                String::new()
            };
            let label =
                if label.is_empty() { format!("{}:", letter as char) } else { format!("{}: {label}", letter as char) };
            snap.volumes.push(Volume { label, usage: Usage { used: total - free, total } });
        }
        snap.volumes.sort_unstable_by_key(|volume| {
            volume_order(volume.label.as_bytes().first().copied().unwrap_or(b'Z'), self.system)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_volume_precedes_letter_order() {
        let mut letters = *b"ZCFD";
        letters.sort_unstable_by_key(|&letter| volume_order(letter, b'F'));
        assert_eq!(letters, [b'F', b'C', b'D', b'Z']);
    }

    #[test]
    fn missing_system_volume_keeps_letter_order() {
        let mut letters = *b"ZED";
        letters.sort_unstable_by_key(|&letter| volume_order(letter, b'C'));
        assert_eq!(letters, [b'D', b'E', b'Z']);
    }
}
