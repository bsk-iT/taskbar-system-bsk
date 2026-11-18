use super::{Collector, Every};
use crate::model::{Battery, Snapshot};
use std::time::Duration;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

pub fn collector() -> Box<dyn Collector> {
    Box::new(BatteryCollector)
}

struct BatteryCollector;

impl Collector for BatteryCollector {
    fn name(&self) -> &'static str {
        "battery"
    }
    fn every(&self) -> Every {
        Every::Slow(Duration::from_secs(30))
    }

    fn sample(&mut self, snap: &mut Snapshot, _: bool) {
        let mut status = SYSTEM_POWER_STATUS::default();
        snap.battery = if unsafe { GetSystemPowerStatus(&mut status) }.is_ok() {
            battery(status.BatteryFlag, status.BatteryLifePercent)
        } else {
            None
        };
    }
}

fn battery(flags: u8, percent: u8) -> Option<Battery> {
    if flags == 255 || flags & 128 != 0 || percent > 100 {
        return None;
    }
    Some(Battery { percent, charging: flags & 8 != 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_unknown_and_charging_batteries() {
        assert_eq!(battery(128, 100), None);
        assert_eq!(battery(255, 50), None);
        assert_eq!(battery(0, 255), None);
        assert_eq!(battery(8, 42), Some(Battery { percent: 42, charging: true }));
        assert_eq!(battery(0, 0), Some(Battery { percent: 0, charging: false }));
    }
}
