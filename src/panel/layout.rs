use crate::model::{CoreKind, Snapshot, Usage};

pub const WIDTH: i32 = 480;
pub const HEADER: i32 = 72;
pub const FOOTER: i32 = 58;
pub const PAD: i32 = 18;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Tiles,
    History,
    Cores,
    Gpu,
    Network,
    Disk,
    Capacity,
    Processes,
}

pub fn grid_columns(count: usize, width: i32) -> usize {
    count.min(((width.max(1) + 4) / 50).max(1) as usize).max(1)
}

pub fn grid_rows(count: usize, width: i32) -> i32 {
    count.div_ceil(grid_columns(count, width)) as i32
}

pub fn hybrid(s: &Snapshot) -> bool {
    s.core_kinds.len() == s.cores.len()
        && s.core_kinds.contains(&CoreKind::Performance)
        && s.core_kinds.contains(&CoreKind::Efficiency)
}

pub fn sections(s: &Snapshot, width: i32) -> Vec<(Section, i32)> {
    let mut rows = vec![(Section::Tiles, 110), (Section::History, 132)];
    if !s.cores.is_empty() {
        let h = if hybrid(s) {
            [CoreKind::Performance, CoreKind::Efficiency, CoreKind::Unknown]
                .iter()
                .map(|kind| s.core_kinds.iter().filter(|k| *k == kind).count())
                .filter(|n| *n > 0)
                .map(|n| 20 + grid_rows(n, width) * 26)
                .sum::<i32>()
        } else {
            grid_rows(s.cores.len(), width) * 26
        };
        rows.push((Section::Cores, 38 + h));
    }
    if let Some(g) = &s.gpu {
        let tiles = g.util.is_some() || g.temp_c.is_some() || g.vram.is_some();
        rows.push((Section::Gpu, 34 + if tiles { 90 } else { 0 } + if g.util.is_some() { 80 } else { 0 }));
    }
    rows.push((Section::Network, 110));
    rows.push((Section::Disk, if s.disk_temp_c.is_some() { 70 } else { 48 }));
    let capacities = s.volumes.len() + usize::from(s.swap.is_some());
    if capacities > 0 {
        rows.push((Section::Capacity, 34 + capacities as i32 * 38));
    }
    let processes = s.top_cpu.len().max(s.top_memory.len());
    if processes > 0 {
        rows.push((Section::Processes, 56 + processes as i32 * 23));
    }
    rows
}

pub fn finite(value: f32) -> Option<f32> {
    value.is_finite().then_some(value)
}

pub fn percent(value: Option<f32>) -> String {
    value.and_then(finite).map_or_else(|| "—".into(), |v| format!("{:.0}%", v.clamp(0.0, 100.0)))
}

pub fn temperature(value: Option<f32>) -> String {
    value.and_then(finite).map_or_else(|| "—".into(), |v| format!("{v:.0}°C"))
}

pub fn usage(value: Option<Usage>) -> String {
    let Some(v) = value else {
        return "—".into();
    };
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut unit = 0;
    let mut divisor = 1.0;
    while v.total as f64 / divisor >= 1024.0 && unit < UNITS.len() - 1 {
        divisor *= 1024.0;
        unit += 1;
    }
    format!("{:.1} / {:.1} {}", v.used as f64 / divisor, v.total as f64 / divisor, UNITS[unit])
}

pub fn peak(values: impl Iterator<Item = f32>) -> f32 {
    values.filter(|v| v.is_finite()).fold(0.0, f32::max)
}

pub fn position(anchor: (i32, i32), size: (i32, i32), work: (i32, i32, i32, i32), gap: i32) -> (i32, i32) {
    (
        (anchor.0 - size.0).clamp(work.0, (work.2 - size.0).max(work.0)),
        (anchor.1 - size.1 - gap).clamp(work.1, (work.3 - size.1).max(work.1)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grid_covers_all_threads() {
        assert_eq!(grid_rows(17, 444), 3);
        assert_eq!(grid_columns(0, 0), 1);
        assert_eq!(grid_rows(0, 444), 0);
    }
    #[test]
    fn optional_sections_change_height() {
        let mut s = Snapshot::default();
        assert!(!sections(&s, 444).iter().any(|r| r.0 == Section::Gpu));
        s.gpu = Some(crate::model::Gpu::default());
        assert!(sections(&s, 444).contains(&(Section::Gpu, 34)));
        s.swap = Some(Usage { used: 1, total: 2 });
        assert!(sections(&s, 444).contains(&(Section::Capacity, 72)));
        s.cores = vec![10.0; 2];
        s.core_kinds = vec![CoreKind::Performance, CoreKind::Efficiency];
        assert!(sections(&s, 444).contains(&(Section::Cores, 130)));
    }
    #[test]
    fn peak_ignores_non_finite() {
        assert_eq!(peak([f32::NAN, f32::INFINITY, -2.0, 6.0].into_iter()), 6.0);
    }
    #[test]
    fn unavailable_format_and_work_area() {
        assert_eq!(percent(Some(f32::NAN)), "—");
        assert_eq!(percent(Some(120.0)), "100%");
        assert_eq!(usage(Some(Usage { used: 1024, total: 2048 })), "1.0 / 2.0 KiB");
        assert_eq!(position((20, 20), (480, 800), (-100, 0, 900, 900), 8), (-100, 0));
    }
}
