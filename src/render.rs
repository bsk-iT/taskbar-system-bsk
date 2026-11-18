//! Grayscale GDI coverage converted to premultiplied alpha for the taskbar and tray.
use crate::{model::Snapshot, settings::BarMode, wide};
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, POINT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, UpdateLayeredWindow, HICON, ICONINFO, ULW_ALPHA,
};

pub const GLYPH: &str = "\u{E9D9}";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Normal,
    Warning,
    Critical,
}

fn valid(value: Option<f32>) -> Option<f32> {
    value.filter(|v| v.is_finite() && *v >= 0.0)
}

pub fn adaptive(cpu: Option<f32>, memory: Option<f32>) -> BarMode {
    match (valid(cpu), valid(memory)) {
        (Some(cpu), Some(memory)) if memory > cpu => BarMode::Memory,
        (None, Some(_)) => BarMode::Memory,
        _ => BarMode::Cpu,
    }
}

pub fn effective_mode(s: &Snapshot, mode: BarMode) -> BarMode {
    if mode == BarMode::Adaptive || (mode == BarMode::Gpu && valid(s.gpu.as_ref().and_then(|g| g.util)).is_none()) {
        adaptive(s.cpu, s.memory.and_then(|m| m.percent()))
    } else {
        mode
    }
}

pub fn value(s: &Snapshot, mode: BarMode) -> Option<f32> {
    let memory = s.memory.and_then(|m| m.percent());
    match effective_mode(s, mode) {
        BarMode::Cpu => valid(s.cpu),
        BarMode::Memory => valid(memory),
        BarMode::Gpu => valid(s.gpu.as_ref().and_then(|g| g.util)),
        BarMode::Temp => valid(s.headline_temp().map(|(t, _)| t)),
        _ => match (valid(s.cpu), valid(memory)) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        },
    }
}

pub fn level(value: Option<f32>, thresholds: (u32, u32)) -> Level {
    match valid(value) {
        Some(v) if v >= thresholds.1 as f32 => Level::Critical,
        Some(v) if v >= thresholds.0 as f32 => Level::Warning,
        _ => Level::Normal,
    }
}

pub fn color(level: Level, light: bool) -> u32 {
    match (level, light) {
        (Level::Normal, true) => 0x171717,
        (Level::Normal, false) => 0xFFFFFF,
        (Level::Warning, true) => 0x895800,
        (Level::Warning, false) => 0xF5C451,
        (Level::Critical, true) => 0xC42B1C,
        (Level::Critical, false) => 0xFF6B6B,
    }
}

fn number(value: Option<f32>, suffix: &str) -> String {
    valid(value).map(|v| format!("{:.0}{suffix}", v.round())).unwrap_or_else(|| "—".into())
}

/// "17K"/"1.5M"-style rate that fits the two-line bar; the tooltip keeps the full unit.
fn compact_rate(bps: Option<f64>) -> String {
    let Some(mut v) = bps.filter(|v| v.is_finite() && *v >= 0.0) else {
        return "—".into();
    };
    let mut unit = 0;
    while v >= 1000.0 && unit < 3 {
        v /= 1024.0;
        unit += 1;
    }
    let suffix = ["B", "K", "M", "G"][unit];
    if unit > 0 && v < 9.95 {
        format!("{v:.1}{suffix}")
    } else {
        format!("{v:.0}{suffix}")
    }
}

/// Overview runs as (text, line, color slot): slot 0 CPU, 1 RAM, 2 network.
fn overview_runs(s: &Snapshot) -> [(String, usize, usize); 3] {
    let net = s.network.as_ref();
    [
        (format!("CPU {}  ", number(s.cpu, "%")), 0, 0),
        (format!("RAM {}", number(s.memory.and_then(|m| m.percent()), "%")), 0, 1),
        (format!("↓ {}  ↑ {}", compact_rate(net.map(|n| n.down_bps)), compact_rate(net.map(|n| n.up_bps))), 1, 2),
    ]
}

pub fn bar_text(s: &Snapshot, mode: BarMode) -> String {
    match effective_mode(s, mode) {
        BarMode::Icon => GLYPH.into(),
        BarMode::Overview => {
            let [cpu, ram, net] = overview_runs(s);
            format!("{}{}\n{}", cpu.0, ram.0, net.0)
        }
        BarMode::Both => {
            format!("CPU {} · RAM {}", number(s.cpu, "%"), number(s.memory.and_then(|m| m.percent()), "%"))
        }
        BarMode::Temp => format!("TEMP {}", number(value(s, mode), "°")),
        m => format!(
            "{} {}",
            if m == BarMode::Memory {
                "RAM"
            } else if m == BarMode::Gpu {
                "GPU"
            } else {
                "CPU"
            },
            number(value(s, mode), "%")
        ),
    }
}

pub fn tray_text(s: &Snapshot, mode: BarMode) -> String {
    if mode == BarMode::Icon {
        GLYPH.into()
    } else {
        number(value(s, mode), "")
    }
}

pub fn tooltip(s: &Snapshot) -> String {
    let temperature = s
        .headline_temp()
        .map(|(t, source)| format!("{} ({source})", number(Some(t), " °C")))
        .unwrap_or_else(|| "—".into());
    let network = s
        .network
        .as_ref()
        .map(|n| {
            format!(
                "{} · ↓ {} · ↑ {}",
                n.interface,
                crate::model::format_rate(n.down_bps),
                crate::model::format_rate(n.up_bps)
            )
        })
        .unwrap_or_else(|| "—".into());
    format!(
        "CPU: {}\nRAM: {}\nGPU: {}\nTemp: {}\nRede: {}",
        number(s.cpu, "%"),
        number(s.memory.and_then(|m| m.percent()), "%"),
        number(s.gpu.as_ref().and_then(|g| g.util), "%"),
        temperature,
        network
    )
}

fn reserved_text(mode: BarMode) -> &'static str {
    match mode {
        BarMode::Icon => GLYPH,
        BarMode::Both => "CPU 100% · RAM 100%",
        BarMode::Overview => "CPU 100%  RAM 100%",
        BarMode::Temp => "TEMP 100°",
        _ => "CPU 100%",
    }
}

pub unsafe fn draw(
    hwnd: HWND,
    s: &Snapshot,
    mode: BarMode,
    thresholds: (u32, u32),
    dpi: u32,
    height: i32,
    light: bool,
) -> (i32, i32) {
    let scale = dpi.clamp(96, 768) as i32;
    let effective = effective_mode(s, mode);
    let tint = |v: Option<f32>| color(level(v, thresholds), light);
    let runs: Vec<(String, usize, usize)> =
        if effective == BarMode::Overview { overview_runs(s).into() } else { vec![(bar_text(s, mode), 0, 0)] };
    let colors = if effective == BarMode::Overview {
        [tint(valid(s.cpu)), tint(valid(s.memory.and_then(|m| m.percent()))), tint(None)]
    } else {
        [tint(value(s, mode)); 3]
    };
    let font = font(mode == BarMode::Icon, -(12 * scale / 96));
    let dc = CreateCompatibleDC(null_mut());
    if dc.is_null() || font.is_null() {
        if !font.is_null() {
            DeleteObject(font);
        }
        if !dc.is_null() {
            DeleteDC(dc);
        }
        return (0, 0);
    }
    let old_font = SelectObject(dc, font);
    let reserve = wide(reserved_text(mode));
    let mut extent: SIZE = zeroed();
    GetTextExtentPoint32W(dc, reserve.as_ptr(), (reserve.len() - 1) as i32, &mut extent);
    let width = extent.cx + 12 * scale / 96;
    let height = height.clamp(1, 512);
    let bitmap = bitmap(dc, &runs, colors, width, height, true);
    let mut painted = false;
    if !bitmap.is_null() {
        let old = SelectObject(dc, bitmap);
        let size = SIZE { cx: width, cy: height };
        let origin = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        painted = UpdateLayeredWindow(hwnd, null_mut(), null(), &size, dc, &origin, 0, &blend, ULW_ALPHA) != 0;
        SelectObject(dc, old);
        DeleteObject(bitmap);
    }
    SelectObject(dc, old_font);
    DeleteObject(font);
    DeleteDC(dc);
    if painted {
        (width, height)
    } else {
        (0, 0)
    }
}

pub unsafe fn icon(s: &Snapshot, mode: BarMode, thresholds: (u32, u32), size: i32, light: bool) -> HICON {
    let size = size.clamp(16, 128);
    let text = tray_text(s, mode);
    let height = if text.chars().count() >= 3 { size * 3 / 5 } else { size * 4 / 5 };
    let font = font(mode == BarMode::Icon, -height);
    let dc = CreateCompatibleDC(null_mut());
    if dc.is_null() || font.is_null() {
        if !font.is_null() {
            DeleteObject(font);
        }
        if !dc.is_null() {
            DeleteDC(dc);
        }
        return null_mut();
    }
    let old_font = SelectObject(dc, font);
    let color_bitmap =
        bitmap(dc, &[(text, 0, 0)], [color(level(value(s, mode), thresholds), light); 3], size, size, false);
    let mask_bits = [0u8; 2048];
    let mask = CreateBitmap(size, size, 1, 1, mask_bits.as_ptr().cast());
    let result = if !color_bitmap.is_null() && !mask.is_null() {
        let info = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color_bitmap };
        CreateIconIndirect(&info)
    } else {
        null_mut()
    };
    if !mask.is_null() {
        DeleteObject(mask);
    }
    if !color_bitmap.is_null() {
        DeleteObject(color_bitmap);
    }
    SelectObject(dc, old_font);
    DeleteObject(font);
    DeleteDC(dc);
    result
}

/// Draws each run in its own primary color so one grayscale-antialiased pass yields a
/// per-slot coverage channel, then maps slot coverage to `colors` as premultiplied alpha.
unsafe fn bitmap(
    dc: HDC,
    runs: &[(String, usize, usize)],
    colors: [u32; 3],
    width: i32,
    height: i32,
    clickable: bool,
) -> HBITMAP {
    if width <= 0 || width > 4096 || height <= 0 || height > 512 {
        return null_mut();
    }
    let mut info: BITMAPINFO = zeroed();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        biHeight: -height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..zeroed()
    };
    let mut bits: *mut c_void = null_mut();
    let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if bitmap.is_null() || bits.is_null() {
        if !bitmap.is_null() {
            DeleteObject(bitmap);
        }
        return null_mut();
    }
    let old = SelectObject(dc, bitmap);
    std::ptr::write_bytes(bits, 0, (width * height * 4) as usize);
    SetBkMode(dc, TRANSPARENT as i32);
    let texts: Vec<Vec<u16>> = runs.iter().map(|r| wide(&r.0)).collect();
    let extents: Vec<SIZE> = texts
        .iter()
        .map(|t| {
            let mut extent: SIZE = zeroed();
            GetTextExtentPoint32W(dc, t.as_ptr(), (t.len() - 1) as i32, &mut extent);
            extent
        })
        .collect();
    let lines = runs.iter().map(|r| r.1 + 1).max().unwrap_or(1) as i32;
    let line_height = extents.iter().map(|e| e.cy).max().unwrap_or(0);
    let top = (height - lines * line_height) / 2;
    for line in 0..lines as usize {
        let members = || runs.iter().zip(&texts).zip(&extents).filter(move |((r, _), _)| r.1 == line);
        let mut x = (width - members().map(|(_, e)| e.cx).sum::<i32>()) / 2;
        for ((run, text), extent) in members() {
            // COLORREF is 0x00BBGGRR: slot 0 lands in the DIB's red byte, 1 in green, 2 in blue.
            SetTextColor(dc, 0xFF << (run.2.min(2) * 8));
            TextOutW(dc, x, top + line as i32 * line_height, text.as_ptr(), (text.len() - 1) as i32);
            x += extent.cx;
        }
    }
    GdiFlush();
    for pixel in std::slice::from_raw_parts_mut(bits as *mut u32, (width * height) as usize) {
        let coverage = [(*pixel >> 16) & 255, (*pixel >> 8) & 255, *pixel & 255];
        let alpha = coverage.into_iter().max().unwrap_or(0);
        let channel = |shift: u32| {
            coverage.iter().zip(colors).map(|(c, rgb)| c * ((rgb >> shift) & 255) / 255).sum::<u32>().min(alpha)
        };
        *pixel = if alpha == 0 && clickable {
            0x01000000
        } else {
            (alpha << 24) | (channel(16) << 16) | (channel(8) << 8) | channel(0)
        };
    }
    SelectObject(dc, old);
    bitmap
}

unsafe fn font(icon: bool, height: i32) -> HFONT {
    let mut lf: LOGFONTW = zeroed();
    lf.lfHeight = height;
    lf.lfWeight = FW_NORMAL as i32;
    lf.lfQuality = ANTIALIASED_QUALITY;
    let face = if icon { "Segoe Fluent Icons" } else { "Consolas" };
    for (dst, src) in lf.lfFaceName.iter_mut().zip(face.encode_utf16()) {
        *dst = src;
    }
    CreateFontIndirectW(&lf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Gpu, Usage};
    #[test]
    fn adaptive_handles_missing_and_ties() {
        assert_eq!(adaptive(Some(7.0), Some(43.0)), BarMode::Memory);
        assert_eq!(adaptive(Some(43.0), Some(43.0)), BarMode::Cpu);
        assert_eq!(adaptive(Some(f32::NAN), Some(0.0)), BarMode::Memory);
        assert_eq!(adaptive(None, None), BarMode::Cpu);
    }
    #[test]
    fn inclusive_thresholds() {
        assert_eq!(level(Some(79.9), (80, 95)), Level::Normal);
        assert_eq!(level(Some(80.0), (80, 95)), Level::Warning);
        assert_eq!(level(Some(95.0), (80, 95)), Level::Critical);
        assert_eq!(level(None, (80, 95)), Level::Normal);
        assert_eq!(level(Some(f32::INFINITY), (80, 95)), Level::Normal);
    }
    #[test]
    fn text_and_fallbacks() {
        let mut s = Snapshot { cpu: Some(7.0), memory: Some(Usage { used: 43, total: 100 }), ..Snapshot::default() };
        assert_eq!(bar_text(&s, BarMode::Adaptive), "RAM 43%");
        assert_eq!(bar_text(&s, BarMode::Both), "CPU 7% · RAM 43%");
        assert_eq!(bar_text(&s, BarMode::Gpu), "RAM 43%");
        assert_eq!(bar_text(&s, BarMode::Temp), "TEMP —");
        assert_eq!(bar_text(&s, BarMode::Icon), GLYPH);
        assert_eq!(value(&s, BarMode::Icon), Some(43.0));
        s.gpu = Some(Gpu { util: Some(95.0), temp_c: Some(52.0), ..Gpu::default() });
        assert_eq!(bar_text(&s, BarMode::Gpu), "GPU 95%");
        s.cpu = Some(6.5);
        assert_eq!(bar_text(&s, BarMode::Cpu), "CPU 7%");
        assert_eq!(bar_text(&s, BarMode::Temp), "TEMP 52°");
        assert_eq!(bar_text(&Snapshot::default(), BarMode::Cpu), "CPU —");
    }
    #[test]
    fn overview_two_lines_and_compact_rates() {
        let mut s = Snapshot { cpu: Some(21.0), memory: Some(Usage { used: 85, total: 100 }), ..Snapshot::default() };
        assert_eq!(bar_text(&s, BarMode::Overview), "CPU 21%  RAM 85%\n↓ —  ↑ —");
        s.network = Some(crate::model::Network { down_bps: 17_817.0, up_bps: 1_536.0, ..Default::default() });
        assert_eq!(bar_text(&s, BarMode::Overview), "CPU 21%  RAM 85%\n↓ 17K  ↑ 1.5K");
        assert_eq!(compact_rate(Some(999.0)), "999B");
        assert_eq!(compact_rate(Some(1_000.0)), "1.0K");
        assert_eq!(compact_rate(Some(10_188.0)), "9.9K");
        assert_eq!(compact_rate(Some(10_240.0)), "10K");
        assert_eq!(compact_rate(Some(1_000.0 * 1024.0)), "1.0M");
        assert_eq!(compact_rate(Some(f64::NAN)), "—");
    }
}
