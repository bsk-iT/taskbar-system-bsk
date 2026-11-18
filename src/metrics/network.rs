use std::mem::size_of;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetBestInterfaceEx, GetIfTable2, IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL, MIB_IF_ROW2,
    MIB_IF_TABLE2,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR, SOCKADDR_IN};

use super::Collector;
use crate::model::{Network, Snapshot};
use crate::settings;

pub fn collector() -> Box<dyn Collector> {
    Box::new(NetworkCollector { previous: Vec::new(), sampled_at: None })
}

struct NetworkCollector {
    previous: Vec<Counters>,
    sampled_at: Option<Instant>,
}

#[derive(Clone, Copy)]
struct Counters {
    luid: u64,
    received: u64,
    sent: u64,
}

impl Counters {
    fn from_row(row: &MIB_IF_ROW2) -> Self {
        Self { luid: unsafe { row.InterfaceLuid.Value }, received: row.InOctets, sent: row.OutOctets }
    }
}

struct Table(*mut MIB_IF_TABLE2);

impl Table {
    fn read() -> Option<Self> {
        let mut table = std::ptr::null_mut();
        if unsafe { GetIfTable2(&mut table) } != ERROR_SUCCESS || table.is_null() {
            return None;
        }
        Some(Self(table))
    }

    fn rows(&self) -> &[MIB_IF_ROW2] {
        let count = unsafe { (*self.0).NumEntries } as usize;
        if count > isize::MAX as usize / size_of::<MIB_IF_ROW2>() {
            return &[];
        }
        unsafe { std::slice::from_raw_parts((*self.0).Table.as_ptr(), count) }
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        unsafe { FreeMibTable(self.0.cast()) };
    }
}

fn delta(current: Counters, previous: Counters) -> Option<(u64, u64)> {
    if current.luid != previous.luid {
        return None;
    }
    Some((current.received.checked_sub(previous.received)?, current.sent.checked_sub(previous.sent)?))
}

fn rates(current: Counters, previous: Counters, elapsed: Duration) -> Option<(f64, f64)> {
    if elapsed.is_zero() {
        return None;
    }
    let (received, sent) = delta(current, previous)?;
    Some((received as f64 / elapsed.as_secs_f64(), sent as f64 / elapsed.as_secs_f64()))
}

fn alias_matches(row: &MIB_IF_ROW2, alias: &str) -> bool {
    row.Alias.iter().copied().take_while(|&c| c != 0).eq(alias.encode_utf16())
}

fn choose<'a>(
    rows: &'a [MIB_IF_ROW2],
    configured: Option<&str>,
    route: Option<u32>,
    previous: &[Counters],
) -> Option<(&'a MIB_IF_ROW2, bool)> {
    if let Some(alias) = configured {
        if let Some(row) = rows.iter().find(|row| alias_matches(row, alias)) {
            return Some((row, false));
        }
    }
    if let Some(index) = route {
        if let Some(row) = rows.iter().find(|row| row.InterfaceIndex == index && row.OperStatus == IfOperStatusUp) {
            return Some((row, true));
        }
    }
    rows.iter()
        .filter(|row| {
            row.OperStatus == IfOperStatusUp
                && row.InterfaceAndOperStatusFlags._bitfield & 1 != 0
                && row.Type != IF_TYPE_SOFTWARE_LOOPBACK
                && row.Type != IF_TYPE_TUNNEL
        })
        .max_by_key(|row| {
            let current = Counters::from_row(row);
            let activity = previous
                .iter()
                .find(|p| p.luid == current.luid)
                .and_then(|&p| delta(current, p))
                .map(|(down, up)| down.saturating_add(up))
                .unwrap_or(0);
            (activity, std::cmp::Reverse(row.InterfaceIndex))
        })
        .map(|row| (row, false))
}

fn default_route() -> Option<u32> {
    let address = SOCKADDR_IN { sin_family: AF_INET, ..Default::default() };
    let mut index = 0;
    let status = unsafe { GetBestInterfaceEx((&address as *const SOCKADDR_IN).cast::<SOCKADDR>(), &mut index) };
    (status == ERROR_SUCCESS.0 && index != 0).then_some(index)
}

impl Collector for NetworkCollector {
    fn name(&self) -> &'static str {
        "network"
    }

    fn sample(&mut self, snap: &mut Snapshot, _: bool) {
        snap.network = None;
        let Some(table) = Table::read() else {
            self.previous.clear();
            self.sampled_at = None;
            return;
        };
        let now = Instant::now();
        let rows = table.rows();
        let configured = settings::network_interface();
        if let Some((row, automatic)) = choose(rows, configured.as_deref(), default_route(), &self.previous) {
            let current = Counters::from_row(row);
            if row.OperStatus == IfOperStatusUp {
                if let Some((down_bps, up_bps)) = self.sampled_at.and_then(|time| {
                    let previous = self.previous.iter().find(|p| p.luid == current.luid)?;
                    rates(current, *previous, now.duration_since(time))
                }) {
                    let end = row.Alias.iter().position(|&c| c == 0).unwrap_or(row.Alias.len());
                    snap.network = Some(Network {
                        interface: String::from_utf16_lossy(&row.Alias[..end]),
                        automatic,
                        down_bps,
                        up_bps,
                    });
                }
            }
        }
        self.previous.clear();
        self.previous.extend(rows.iter().filter(|row| row.OperStatus == IfOperStatusUp).map(Counters::from_row));
        self.sampled_at = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::NetworkManagement::Ndis::{IfOperStatusDown, NET_LUID_LH};

    fn counters(received: u64, sent: u64) -> Counters {
        Counters { luid: 1, received, sent }
    }

    fn adapter(index: u32, alias: &str, physical: bool) -> MIB_IF_ROW2 {
        let mut row = MIB_IF_ROW2 {
            InterfaceIndex: index,
            InterfaceLuid: NET_LUID_LH { Value: index as u64 },
            OperStatus: IfOperStatusUp,
            ..Default::default()
        };
        row.InterfaceAndOperStatusFlags._bitfield = u8::from(physical);
        for (target, value) in row.Alias.iter_mut().zip(alias.encode_utf16()) {
            *target = value;
        }
        row
    }

    #[test]
    fn rates_use_actual_elapsed_time() {
        assert_eq!(rates(counters(1100, 2200), counters(100, 200), Duration::from_millis(2500)), Some((400.0, 800.0)));
        assert_eq!(rates(counters(100, 200), counters(100, 200), Duration::from_secs(1)), Some((0.0, 0.0)));
        assert_eq!(rates(counters(100, 200), counters(100, 200), Duration::ZERO), None);
    }

    #[test]
    fn resets_and_wraps_skip_whole_sample() {
        assert_eq!(rates(counters(1, 200), counters(u64::MAX, 100), Duration::from_secs(1)), None);
        assert_eq!(rates(counters(200, 1), counters(100, 200), Duration::from_secs(1)), None);
        let mut other = counters(200, 200);
        other.luid = 2;
        assert_eq!(delta(other, counters(100, 100)), None);
    }

    #[test]
    fn configured_alias_wins_over_route() {
        let rows = [adapter(1, "Ethernet", true), adapter(2, "Wi-Fi", true)];
        let (row, automatic) = choose(&rows, Some("Wi-Fi"), Some(1), &[]).expect("configured adapter");
        assert_eq!(row.InterfaceIndex, 2);
        assert!(!automatic);
        let (row, automatic) = choose(&rows, Some("removed"), Some(1), &[]).expect("route adapter");
        assert_eq!(row.InterfaceIndex, 1);
        assert!(automatic);
    }

    #[test]
    fn route_may_select_virtual_adapter() {
        let rows = [adapter(1, "Ethernet", true), adapter(2, "VPN", false)];
        let (row, automatic) = choose(&rows, None, Some(2), &[]).expect("route adapter");
        assert_eq!(row.InterfaceIndex, 2);
        assert!(automatic);
    }

    #[test]
    fn fallback_picks_busiest_up_physical_adapter() {
        let mut rows = [
            adapter(1, "Ethernet", true),
            adapter(2, "Wi-Fi", true),
            adapter(3, "VPN", false),
            adapter(4, "Down", true),
        ];
        rows[0].InOctets = 1_000_100;
        rows[1].InOctets = 500;
        rows[2].InOctets = 10_000;
        rows[3].InOctets = 20_000;
        rows[3].OperStatus = IfOperStatusDown;
        let previous = [Counters { luid: 1, received: 1_000_000, sent: 0 }, Counters { luid: 2, received: 0, sent: 0 }];
        let (row, automatic) = choose(&rows, None, Some(4), &previous).expect("physical fallback");
        assert_eq!(row.InterfaceIndex, 2);
        assert!(!automatic);
        assert!(choose(&rows[2..], None, None, &previous).is_none());
    }
}
