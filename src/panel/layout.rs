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

/// (left, top, right, bottom) in screen pixels.
pub type Rect = (i32, i32, i32, i32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

/// Screen edge of the taskbar when the system does not report it: the half the anchor is in.
pub fn guess_edge(anchor: Rect, work: Rect) -> Edge {
    if anchor.1 + anchor.3 < work.1 + work.3 {
        Edge::Top
    } else {
        Edge::Bottom
    }
}

/// Work area with the taskbar cut out on its edge. An auto-hide taskbar lies inside the work
/// area, and a panel placed only by its icon would cover the rest of the bar.
pub fn free_area(work: Rect, bar: Rect, edge: Edge) -> Rect {
    let (mut l, mut t, mut r, mut b) = work;
    match edge {
        Edge::Top => t = t.max(bar.3),
        Edge::Bottom => b = b.min(bar.1),
        Edge::Left => l = l.max(bar.2),
        Edge::Right => r = r.min(bar.0),
    }
    (l, t, r, b)
}

/// Opens like the system flyouts: `gap` away from the taskbar and the screen edges, growing away
/// from the bar (down from a top bar, up from a bottom one) and aligned to the anchor otherwise.
pub fn position(anchor: Rect, size: (i32, i32), free: Rect, edge: Edge, gap: i32) -> (i32, i32) {
    let (x_min, y_min) = (free.0 + gap, free.1 + gap);
    let x_max = (free.2 - size.0 - gap).max(x_min);
    let y_max = (free.3 - size.1 - gap).max(y_min);
    let x = match edge {
        Edge::Left => x_min,
        Edge::Right => x_max,
        _ => anchor.2 - size.0,
    };
    let y = match edge {
        Edge::Top => y_min,
        Edge::Bottom => y_max,
        _ => anchor.3 - size.1,
    };
    (x.clamp(x_min, x_max), y.clamp(y_min, y_max))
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
    }
    #[test]
    fn panel_opens_away_from_the_taskbar_with_a_gap() {
        let size = (480, 600);
        // Bottom taskbar: above it, 12 px clear.
        let free = free_area((0, 0, 1920, 1032), (0, 1032, 1920, 1080), Edge::Bottom);
        assert_eq!(position((1700, 1040, 1800, 1080), size, free, Edge::Bottom, 12), (1320, 420));
        // Top taskbar: below it.
        let free = free_area((0, 48, 1920, 1080), (0, 0, 1920, 48), Edge::Top);
        assert_eq!(position((1700, 0, 1800, 48), size, free, Edge::Top, 12), (1320, 60));
        // Auto-hide bottom bar inside the work area, anchored on an icon above the bar's top edge.
        let free = free_area((0, 0, 1920, 1080), (0, 1032, 1920, 1080), Edge::Bottom);
        assert_eq!(free, (0, 0, 1920, 1032));
        assert_eq!(position((1700, 1038, 1724, 1074), size, free, Edge::Bottom, 12).1 + 600, 1020);
        // Left and right bars: beside them, never over them.
        let free = free_area((0, 0, 1920, 1080), (0, 0, 48, 1080), Edge::Left);
        assert_eq!(position((10, 900, 38, 930), size, free, Edge::Left, 12), (60, 330));
        let free = free_area((0, 0, 1920, 1080), (1872, 0, 1920, 1080), Edge::Right);
        assert_eq!(position((1880, 900, 1910, 930), size, free, Edge::Right, 12).0 + 480, 1860);
        // Panel taller than the free area: pinned at the gap, clamp never inverts.
        assert_eq!(position((100, 1040, 200, 1080), (480, 1100), (0, 0, 1920, 1032), Edge::Bottom, 12), (12, 12));
        assert_eq!(guess_edge((1700, 0, 1800, 48), (0, 0, 1920, 1080)), Edge::Top);
    }
}
