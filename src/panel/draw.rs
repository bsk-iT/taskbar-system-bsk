use super::layout::{self, Section};
use crate::{
    model::{self, CoreKind, Series, State},
    settings,
};
use std::{
    ffi::c_void,
    mem::{size_of, zeroed},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT, SIZE},
    Graphics::Gdi::*,
    UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA},
};

pub struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    pixels: *mut u32,
    fonts: [HFONT; 4],
    pub width: i32,
    pub height: i32,
    scale: f32,
    /// Device rows that pixel-level drawing may touch (the scrolling viewport).
    clip: (i32, i32),
    text: Vec<u16>,
}

#[derive(Clone, Copy)]
struct Palette {
    bg: u32,
    tile: u32,
    text: u32,
    muted: u32,
    line: u32,
    accent: u32,
    secondary: u32,
    warning: u32,
    critical: u32,
    /// Diagonal gradient of the header lettering.
    logo: &'static [u32],
}

impl Palette {
    /// The BSK themes (design guide): bsk-claro and obsidian-bright, following the system's
    /// taskbar theme. Roles: tile = Surface, line = Dim, accent = Accent, secondary = Info,
    /// warning = Warning, critical = Error.
    fn current() -> Self {
        if settings::light_theme() {
            Self {
                bg: 0xfcfcfc,
                tile: 0xebedf0,
                text: 0x1a1a1a,
                muted: 0x5c6166,
                line: 0x9aa1a8,
                accent: 0x6b4fd8,
                secondary: 0x1f6f99,
                warning: 0x8a5d00,
                critical: 0xc4314b,
                logo: &[0x9d7aff, 0x6b4fd8, 0x5a3fc0, 0x3d2a8a],
            }
        } else {
            Self {
                bg: 0x1e1e1e,
                tile: 0x2b2825,
                text: 0xe8e8ec,
                muted: 0x9e9a95,
                line: 0x7a7570,
                accent: 0x9d7aff,
                secondary: 0x5cd9ff,
                warning: 0xffc942,
                critical: 0xff5570,
                logo: &[0xf5f5f7, 0xb599ff, 0x9d7aff, 0x7c5cd6, 0x4c3a8a],
            }
        }
    }
    fn level(self, value: Option<f32>) -> u32 {
        let (warning, critical) = settings::thresholds();
        match value.filter(|v| v.is_finite()) {
            Some(v) if v >= critical as f32 => self.critical,
            Some(v) if v >= warning as f32 => self.warning,
            _ => self.accent,
        }
    }
}

/// "BSK SYSTEM" in pixel lettering, the same technique as bsk-tools-iT (internal/ui/logo.go).
const LOGO: [&str; 5] = [
    "XX. XXX X.X   XXX X.X XXX XXX XXX X...X",
    "X.X X.. X.X   X.. X.X X.. .X. X.. XX.XX",
    "XX. XXX XX.   XXX .X. XXX .X. XXX X.X.X",
    "X.X ..X X.X   ..X .X. ..X .X. X.. X...X",
    "XX. XXX X.X   XXX .X. XXX .X. XXX X...X",
];
const LOGO_PIXEL: i32 = 6;

/// Linear interpolation between evenly spaced stops.
fn gradient(stops: &[u32], t: f32) -> u32 {
    let pos = t.clamp(0.0, 1.0) * (stops.len() - 1) as f32;
    let i = (pos as usize).min(stops.len() - 2);
    let f = pos - i as f32;
    let mix = |shift: u32| {
        let (a, b) = ((stops[i] >> shift) & 255, (stops[i + 1] >> shift) & 255);
        ((a as f32 + (b as f32 - a as f32) * f).round() as u32) << shift
    };
    mix(16) | mix(8) | mix(0)
}

fn color(rgb: u32) -> u32 {
    (rgb & 0x00ff00) | ((rgb >> 16) & 255) | ((rgb & 255) << 16)
}

fn window_label(h: &model::History) -> String {
    let seconds = h.window().as_secs();
    if seconds >= 60 {
        format!("{} MIN", seconds / 60)
    } else {
        format!("{seconds} S")
    }
}

impl Surface {
    pub unsafe fn new(width: i32, height: i32, dpi: u32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return None;
        }
        let mut info: BITMAPINFO = zeroed();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = -height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut bits: *mut c_void = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bitmap.is_null() || bits.is_null() {
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
            DeleteDC(dc);
            return None;
        }
        let previous = SelectObject(dc, bitmap);
        if previous.is_null() || previous as isize == -1 {
            DeleteObject(bitmap);
            DeleteDC(dc);
            return None;
        }
        let scale = dpi.max(96) as f32 / 96.0;
        let font = |size: i32, weight: i32, face: &str| {
            let face: Vec<u16> = face.encode_utf16().chain([0]).collect();
            CreateFontW(
                -((size as f32 * scale).round() as i32),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                ANTIALIASED_QUALITY as u32,
                0,
                face.as_ptr(),
            )
        };
        let fonts = [
            font(12, 400, "Consolas"),
            font(14, 400, "Consolas"),
            font(18, 600, "Consolas"),
            font(14, 400, "Segoe Fluent Icons"),
        ];
        let surface = Self {
            dc,
            bitmap,
            previous,
            pixels: bits.cast(),
            fonts,
            width,
            height,
            scale,
            clip: (0, height),
            text: Vec::with_capacity(256),
        };
        if fonts.iter().any(|f| f.is_null()) {
            return None;
        }
        SetBkMode(dc, TRANSPARENT as i32);
        Some(surface)
    }

    fn px(&self, dip: i32) -> i32 {
        (dip as f32 * self.scale).round() as i32
    }
    fn rect(&self, x: i32, y: i32, w: i32, h: i32) -> RECT {
        RECT { left: self.px(x), top: self.px(y), right: self.px(x + w), bottom: self.px(y + h) }
    }
    unsafe fn fill(&self, x: i32, y: i32, w: i32, h: i32, rgb: u32) {
        let brush = CreateSolidBrush(color(rgb));
        if !brush.is_null() {
            FillRect(self.dc, &self.rect(x, y, w, h), brush);
            DeleteObject(brush);
        }
    }
    unsafe fn line(&self, x: i32, y: i32, x2: i32, y2: i32, rgb: u32) {
        let pen = CreatePen(PS_SOLID, self.px(1).max(1), color(rgb));
        if pen.is_null() {
            return;
        }
        let old = SelectObject(self.dc, pen);
        MoveToEx(self.dc, self.px(x), self.px(y), null_mut());
        LineTo(self.dc, self.px(x2), self.px(y2));
        SelectObject(self.dc, old);
        DeleteObject(pen);
    }
    // Drawing primitives take explicit geometry; bundling it into structs would only move the
    // same positional list into a constructor at every call site.
    #[allow(clippy::too_many_arguments)]
    unsafe fn text(&mut self, value: &str, x: i32, y: i32, w: i32, font: usize, rgb: u32, right: bool) {
        self.text.clear();
        self.text.extend(value.encode_utf16());
        let old = SelectObject(self.dc, self.fonts[font]);
        SetTextColor(self.dc, color(rgb));
        let mut rect = self.rect(x, y, w.max(0), if font == 2 { 26 } else { 22 });
        DrawTextW(
            self.dc,
            self.text.as_ptr(),
            self.text.len().min(i32::MAX as usize) as i32,
            &mut rect,
            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX | if right { DT_RIGHT } else { DT_LEFT },
        );
        SelectObject(self.dc, old);
    }
    unsafe fn logo(&self, x: i32, y: i32, p: Palette) {
        let (cols, rows) = (LOGO[0].len(), LOGO.len());
        for (row, line) in LOGO.iter().enumerate() {
            for (col, cell) in line.bytes().enumerate() {
                if cell != b'X' {
                    continue;
                }
                let t = (col as f32 / (cols - 1) as f32 + row as f32 / (rows - 1) as f32) / 2.0;
                let (px, py) = (x + col as i32 * LOGO_PIXEL, y + row as i32 * LOGO_PIXEL);
                self.fill(px, py, LOGO_PIXEL, LOGO_PIXEL, gradient(p.logo, t));
            }
        }
    }
    unsafe fn meter(&self, x: i32, y: i32, width: i32, value: Option<f32>, p: Palette) {
        self.fill(x, y, width, 3, p.line);
        if let Some(v) = value.and_then(layout::finite) {
            self.fill(x, y, (width as f32 * v.clamp(0.0, 100.0) / 100.0).round() as i32, 3, p.level(value));
        }
    }
    #[allow(clippy::too_many_arguments)] // see `text`
    unsafe fn tile(
        &mut self,
        x: i32,
        y: i32,
        width: i32,
        title: &str,
        value: &str,
        detail: &str,
        meter: Option<f32>,
        p: Palette,
    ) {
        self.fill(x, y, width, 90, p.line);
        self.fill(x + 1, y + 1, width - 2, 88, p.tile);
        self.text(title, x + 10, y + 6, width - 20, 0, p.muted, false);
        self.text(value, x + 10, y + 28, width - 20, 2, p.level(meter), false);
        self.text(detail, x + 10, y + 53, width - 20, 0, p.muted, false);
        self.meter(x + 10, y + 77, width - 20, meter, p);
    }
    unsafe fn heading(&mut self, title: &str, detail: &str, y: i32, width: i32, p: Palette) {
        self.text(title, layout::PAD, y, width * 2 / 3, 0, p.muted, false);
        self.text(detail, layout::PAD + width / 2, y, width / 2, 0, p.muted, true);
    }
    /// Blends `rgb` over one device pixel; skipped outside the bitmap and the scroll viewport.
    fn blend(&self, x: i32, y: i32, rgb: u32, alpha: f32) {
        if x < 0 || x >= self.width || y < self.clip.0.max(0) || y >= self.clip.1.min(self.height) || alpha <= 0.0 {
            return;
        }
        // SAFETY: (x, y) is bounds-checked against the DIB section allocated in `new`.
        let pixel = unsafe { &mut *self.pixels.add((y * self.width + x) as usize) };
        let a = alpha.min(1.0);
        let mix = |shift: u32| {
            let (from, to) = ((*pixel >> shift & 255) as f32, (rgb >> shift & 255) as f32);
            ((from + (to - from) * a).round() as u32) << shift
        };
        *pixel = mix(16) | mix(8) | mix(0);
    }
    /// Antialiased line over a soft gradient fill, drawn straight into the pixel buffer
    /// because GDI pens are aliased and 1 device pixel wide at any DPI.
    #[allow(clippy::too_many_arguments)] // see `text`
    fn chart(
        &self,
        series: &Series,
        y: i32,
        width: i32,
        height: i32,
        maximum: f32,
        rgb: u32,
        mirrored: bool,
        direction: i32,
    ) {
        let count = series.len();
        if count < 2 {
            return;
        }
        let mut values = [0.0f32; model::HISTORY_LEN];
        for (slot, value) in values.iter_mut().zip(series.iter()) {
            *slot = if value.is_finite() && maximum > 0.0 { (value / maximum).clamp(0.0, 1.0) } else { 0.0 };
        }
        let s = self.scale;
        let (axis, span) = if mirrored {
            ((y as f32 + height as f32 / 2.0) * s, (height as f32 / 2.0 - 1.0) * s)
        } else {
            ((y + height) as f32 * s, (height as f32 - 1.0) * s)
        };
        let dir = direction as f32;
        let (left, right) = (layout::PAD as f32 * s, (layout::PAD + width) as f32 * s);
        let curve = |px: f32| {
            let t = ((px - left) / (right - left)).clamp(0.0, 1.0) * (count - 1) as f32;
            let i = (t as usize).min(count - 2);
            let v = values[i] + (values[i + 1] - values[i]) * (t - i as f32);
            axis + dir * v * span
        };
        let half = 0.75 * s;
        for x in left.floor() as i32..right.ceil() as i32 {
            let center = x as f32 + 0.5;
            let (a, b) = (curve(center - 0.5), curve(center + 0.5));
            let edge = curve(center);
            // Fill: strongest just under the line, fading toward the axis.
            let (from, to) = if dir < 0.0 { (edge, axis) } else { (axis, edge) };
            let depth = (to - from).max(1.0);
            for row in from.floor() as i32..to.ceil() as i32 {
                let distance = if dir < 0.0 { row as f32 + 0.5 - from } else { to - row as f32 - 0.5 };
                self.blend(x, row, rgb, 0.12 * (1.0 - distance / depth).clamp(0.0, 1.0) + 0.02);
            }
            let (top, bottom) = (a.min(b) - half, a.max(b) + half);
            for row in top.floor() as i32..bottom.ceil() as i32 {
                let coverage = (bottom.min(row as f32 + 1.0) - top.max(row as f32)).clamp(0.0, 1.0);
                self.blend(x, row, rgb, coverage);
            }
        }
    }

    pub unsafe fn paint(&mut self, state: &State, rows: &[(Section, i32)], scroll: i32, focus: usize) {
        let p = Palette::current();
        let width = (self.width as f32 / self.scale).round() as i32;
        let height = (self.height as f32 / self.scale).round() as i32;
        let content = (width - 2 * layout::PAD).max(1);
        self.fill(0, 0, width + 1, height + 1, p.bg);
        let s = &state.snapshot;
        let load = s
            .load
            .filter(|v| v.iter().all(|n| n.is_finite()))
            .map_or_else(|| "—".into(), |v| format!("{:.2} / {:.2} / {:.2}", v[0], v[1], v[2]));
        self.logo(52, 9, p);
        self.text(
            &format!("ATIVO {} · CARGA {load}", model::format_uptime(s.uptime)),
            52,
            42,
            width - 112,
            0,
            p.muted,
            false,
        );
        // A chip drawn as strokes stays available without an icon-font dependency.
        self.fill(22, 26, 20, 20, p.accent);
        self.fill(26, 30, 12, 12, p.bg);
        for n in [0, 1, 2] {
            self.line(26 + n * 5, 22, 26 + n * 5, 50, p.accent);
            self.line(18, 30 + n * 5, 46, 30 + n * 5, p.accent);
        }
        self.button(width - 49, 17, 31, 32, "", focus == 0, p);
        self.text("\u{E72C}", width - 41, 22, 16, 3, p.text, false);
        self.line(layout::PAD, 66, width - layout::PAD, 66, p.line);
        let saved = SaveDC(self.dc);
        IntersectClipRect(self.dc, 0, self.px(layout::HEADER), self.width, self.px(height - layout::FOOTER));
        self.clip = (self.px(layout::HEADER), self.px(height - layout::FOOTER));
        let mut y = layout::HEADER - scroll;
        for &(section, row_height) in rows {
            if y + row_height >= layout::HEADER && y < height - layout::FOOTER {
                self.section(section, y, content, state, p);
            }
            y += row_height;
        }
        RestoreDC(self.dc, saved);
        self.clip = (0, self.height);
        let footer = height - layout::FOOTER;
        self.line(layout::PAD, footer, width - layout::PAD, footer, p.line);
        let half = (content - 10) / 2;
        self.button(
            layout::PAD,
            footer + 12,
            half,
            34,
            &format!("Barra · {}", settings::bar_mode().label()),
            focus == 1,
            p,
        );
        self.button(
            layout::PAD + half + 10,
            footer + 12,
            content - half - 10,
            34,
            "Gerenciador de Tarefas",
            focus == 2,
            p,
        );
        let total: i32 = rows.iter().map(|r| r.1).sum();
        let viewport = height - layout::HEADER - layout::FOOTER;
        if total > viewport && viewport > 0 {
            let thumb = (viewport * viewport / total).max(16);
            let top = layout::HEADER + scroll * (viewport - thumb) / (total - viewport);
            self.fill(width - 7, top, 3, thumb, p.muted);
        }
        self.finish_alpha();
    }

    #[allow(clippy::too_many_arguments)] // see `text`
    unsafe fn button(&mut self, x: i32, y: i32, w: i32, h: i32, text: &str, focused: bool, p: Palette) {
        self.fill(x, y, w, h, if focused { p.accent } else { p.line });
        self.fill(x + 1, y + 1, w - 2, h - 2, p.bg);
        self.text(text, x + 9, y + (h - 22) / 2, w - 18, 0, p.text, false);
    }

    unsafe fn section(&mut self, section: Section, y: i32, width: i32, state: &State, p: Palette) {
        let s = &state.snapshot;
        let h = &state.history;
        let x = layout::PAD;
        match section {
            Section::Tiles => {
                let w = (width - 20) / 3;
                let threads = if s.cores.is_empty() { "—".into() } else { format!("{} threads", s.cores.len()) };
                self.tile(x, y + 6, w, "CPU", &layout::percent(s.cpu), &threads, s.cpu, p);
                let memory = s.memory.and_then(|m| m.percent());
                self.tile(
                    x + w + 10,
                    y + 6,
                    w,
                    "MEMÓRIA",
                    &layout::percent(memory),
                    &layout::usage(s.memory),
                    memory,
                    p,
                );
                let temp = s.headline_temp();
                self.tile(
                    x + (w + 10) * 2,
                    y + 6,
                    width - 2 * (w + 10),
                    "TEMP",
                    &layout::temperature(temp.map(|t| t.0)),
                    temp.map_or("Sem sensor", |t| t.1),
                    temp.map(|t| t.0),
                    p,
                );
            }
            Section::History => {
                let window = window_label(h);
                self.heading("CPU & MEMÓRIA", &window, y, width, p);
                self.text("100%", x, y + 22, 60, 0, p.muted, false);
                self.text(
                    &format!("● CPU {}", layout::percent(s.cpu)),
                    x + width - 220,
                    y + 22,
                    110,
                    0,
                    p.accent,
                    true,
                );
                let memory = s.memory.and_then(|m| m.percent());
                self.text(
                    &format!("● RAM {}", layout::percent(memory)),
                    x + width - 100,
                    y + 22,
                    100,
                    0,
                    p.secondary,
                    true,
                );
                for level in [0, 1, 2] {
                    self.line(x, y + 48 + level * 32, x + width, y + 48 + level * 32, p.line);
                }
                if s.memory.is_some() {
                    self.chart(&h.memory, y + 48, width, 64, 100.0, p.secondary, false, -1);
                }
                if s.cpu.is_some() {
                    self.chart(&h.cpu, y + 48, width, 64, 100.0, p.accent, false, -1);
                }
            }
            Section::Cores => {
                let peak = layout::peak(s.cores.iter().copied());
                self.heading(
                    "NÚCLEOS",
                    &format!("{} threads · pico {}", s.cores.len(), layout::percent(Some(peak))),
                    y,
                    width,
                    p,
                );
                let mut top = y + 28;
                if layout::hybrid(s) {
                    for (kind, label) in [
                        (CoreKind::Performance, "P · DESEMPENHO"),
                        (CoreKind::Efficiency, "E · EFICIÊNCIA"),
                        (CoreKind::Unknown, "OUTROS"),
                    ] {
                        let count = s.core_kinds.iter().filter(|k| **k == kind).count();
                        if count == 0 {
                            continue;
                        }
                        self.text(label, x, top, width, 0, p.muted, false);
                        top += 20;
                        self.core_grid(
                            s.cores
                                .iter()
                                .enumerate()
                                .filter(|(i, _)| s.core_kinds.get(*i) == Some(&kind))
                                .map(|(_, v)| *v),
                            count,
                            top,
                            width,
                            p,
                        );
                        top += layout::grid_rows(count, width) * 26;
                    }
                } else {
                    self.core_grid(s.cores.iter().copied(), s.cores.len(), top, width, p);
                }
            }
            Section::Gpu => {
                if let Some(g) = &s.gpu {
                    self.heading("GPU", &g.name, y, width, p);
                    let count =
                        usize::from(g.util.is_some()) + usize::from(g.temp_c.is_some()) + usize::from(g.vram.is_some());
                    let mut index = 0;
                    let w = (width - (count.saturating_sub(1) * 10) as i32) / count.max(1) as i32;
                    for (title, value, detail, meter, present) in [
                        ("USO", layout::percent(g.util), String::new(), g.util, g.util.is_some()),
                        ("TEMP", layout::temperature(g.temp_c), "GPU".into(), g.temp_c, g.temp_c.is_some()),
                        (
                            "VRAM",
                            layout::percent(g.vram.and_then(|v| v.percent())),
                            layout::usage(g.vram),
                            g.vram.and_then(|v| v.percent()),
                            g.vram.is_some(),
                        ),
                    ] {
                        if present {
                            self.tile(x + index * (w + 10), y + 27, w, title, &value, &detail, meter, p);
                            index += 1;
                        }
                    }
                    if g.util.is_some() {
                        self.text(&format!("USO · {}", window_label(h)), x, y + 124, width, 0, p.muted, false);
                        self.line(x, y + 192, x + width, y + 192, p.line);
                        self.chart(&h.gpu, y + 148, width, 44, 100.0, p.accent, false, -1);
                    }
                }
            }
            Section::Network => {
                let n = s.network.as_ref();
                let label = n.map_or("—".to_owned(), |n| {
                    if n.automatic {
                        format!("auto · {}", n.interface)
                    } else {
                        n.interface.clone()
                    }
                });
                let peak = layout::peak(h.net_up.iter().chain(h.net_down.iter()));
                let scale =
                    if n.is_some() { format!("pico {}", model::format_rate(peak as f64)) } else { "—".into() };
                self.heading(&format!("REDE · {label}"), &scale, y, width, p);
                self.text(
                    &format!("↑ {}", n.map_or("—".into(), |n| model::format_rate(n.up_bps))),
                    x,
                    y + 24,
                    width / 2,
                    1,
                    p.accent,
                    false,
                );
                self.text(
                    &format!("↓ {}", n.map_or("—".into(), |n| model::format_rate(n.down_bps))),
                    x + width / 2,
                    y + 24,
                    width / 2,
                    1,
                    p.secondary,
                    true,
                );
                self.line(x, y + 77, x + width, y + 77, p.line);
                if n.is_some() {
                    self.chart(&h.net_up, y + 52, width, 50, peak.max(0.001), p.accent, true, -1);
                    self.chart(&h.net_down, y + 52, width, 50, peak.max(0.001), p.secondary, true, 1);
                }
            }
            Section::Disk => {
                let d = s.disk.as_ref();
                self.heading(&format!("DISCO · {}", d.map_or("—", |d| d.label.as_str())), "", y, width, p);
                self.text(
                    &d.map_or("W —   R —".into(), |d| {
                        format!("W {}   R {}", model::format_rate(d.write_bps), model::format_rate(d.read_bps))
                    }),
                    x,
                    y + 22,
                    width,
                    0,
                    p.text,
                    true,
                );
                if s.disk_temp_c.is_some() {
                    self.text(
                        &format!("Temperatura {}", layout::temperature(s.disk_temp_c)),
                        x,
                        y + 44,
                        width,
                        0,
                        p.muted,
                        false,
                    );
                }
            }
            Section::Capacity => {
                self.heading("CAPACIDADE", "", y, width, p);
                for (i, (label, usage)) in s
                    .volumes
                    .iter()
                    .map(|v| (v.label.as_str(), v.usage))
                    .chain(s.swap.map(|u| ("Arquivo de paginação", u)))
                    .enumerate()
                {
                    let top = y + 27 + i as i32 * 38;
                    self.text(label, x, top, width / 2, 0, p.text, false);
                    self.text(&layout::usage(Some(usage)), x + width / 2, top, width / 2, 0, p.muted, true);
                    self.meter(x, top + 25, width, usage.percent(), p);
                }
            }
            Section::Processes => {
                self.heading("PROCESSOS", "", y, width, p);
                let half = (width - 16) / 2;
                for (column, title, list) in [(0, "CPU", &s.top_cpu), (1, "MEMÓRIA", &s.top_memory)] {
                    if list.is_empty() {
                        continue;
                    }
                    let left = x + column * (half + 16);
                    self.text(title, left, y + 25, half, 0, p.muted, false);
                    for (i, process) in list.iter().enumerate() {
                        let top = y + 50 + i as i32 * 23;
                        self.text(&process.name, left, top, half * 3 / 5, 0, p.text, false);
                        let value = if column == 0 {
                            layout::percent(Some(process.value as f32))
                        } else {
                            model::format_bytes(process.value)
                        };
                        self.text(&value, left + half * 3 / 5, top, half * 2 / 5, 0, p.muted, true);
                    }
                }
            }
        }
        if section != Section::Tiles {
            self.line(x, y - 5, x + width, y - 5, p.line);
        }
    }

    unsafe fn core_grid(&mut self, values: impl Iterator<Item = f32>, count: usize, y: i32, width: i32, p: Palette) {
        let columns = layout::grid_columns(count, width);
        let w = (width + 4) / columns as i32;
        for (i, value) in values.enumerate() {
            let x = layout::PAD + (i % columns) as i32 * w;
            let top = y + (i / columns) as i32 * 26;
            self.fill(x, top, w - 4, 22, p.tile);
            self.fill(x, top + 20, ((w - 4) as f32 * value.clamp(0.0, 100.0) / 100.0) as i32, 2, p.level(Some(value)));
            self.text(&layout::percent(Some(value)), x + 3, top, w - 10, 0, p.text, false);
        }
    }

    unsafe fn finish_alpha(&mut self) {
        let pixels = std::slice::from_raw_parts_mut(self.pixels, self.width as usize * self.height as usize);
        let radius = (12.0 * self.scale).round();
        for y in 0..self.height {
            for x in 0..self.width {
                let dx = (radius - (x as f32 + 0.5).min(self.width as f32 - x as f32 - 0.5)).max(0.0);
                let dy = (radius - (y as f32 + 0.5).min(self.height as f32 - y as f32 - 0.5)).max(0.0);
                let alpha = if dx > 0.0 && dy > 0.0 {
                    ((radius + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0) * 255.0) as u32
                } else {
                    255
                };
                let pixel = &mut pixels[(y * self.width + x) as usize];
                let rgb = *pixel;
                *pixel = (alpha << 24)
                    | (((rgb >> 16 & 255) * alpha / 255) << 16)
                    | (((rgb >> 8 & 255) * alpha / 255) << 8)
                    | ((rgb & 255) * alpha / 255);
            }
        }
    }

    pub unsafe fn present(&self, hwnd: HWND, x: i32, y: i32) -> bool {
        let size = SIZE { cx: self.width, cy: self.height };
        let origin = POINT { x: 0, y: 0 };
        let position = POINT { x, y };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(hwnd, null_mut(), &position, &size, self.dc, &origin, 0, &blend, ULW_ALPHA) != 0
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            for font in self.fonts {
                if !font.is_null() {
                    DeleteObject(font);
                }
            }
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn logo_rows_align_and_gradient_hits_the_stops() {
        assert!(LOGO.iter().all(|row| row.len() == LOGO[0].len()));
        let stops = [0x000000, 0xff8040];
        assert_eq!(gradient(&stops, 0.0), 0x000000);
        assert_eq!(gradient(&stops, 1.0), 0xff8040);
        assert_eq!(gradient(&stops, 0.5), 0x804020);
    }
}
