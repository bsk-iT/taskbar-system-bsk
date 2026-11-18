#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod diag;
mod metrics;
mod model;
mod notify;
mod panel;
mod render;
mod settings;
mod tray;
mod widget;
mod worker;

use model::format_bytes;
use std::time::Duration;

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Initializes COM (multithreaded) on the calling thread, needed for the WinRT APIs.
pub(crate) fn init_com() {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
    }
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--list") => list(),
        Some("--quit") => widget::quit_running(),
        _ => widget::run(),
    }
}

/// Prints one full sample (panel-open collectors included) to the console.
fn list() {
    attach_console();
    init_com();
    diag::start();
    let mut sampler = metrics::Sampler::default();
    let tick = Duration::from_secs(1);
    sampler.tick(true, tick, true);
    // Rates (CPU, network, disk) need two samples.
    std::thread::sleep(tick);
    let s = sampler.tick(true, tick, true).snapshot.clone();
    let pct = |v: Option<f32>| v.map_or("—".into(), |v| format!("{v:.0}%"));
    let usage = |u: Option<model::Usage>| {
        u.map_or("—".into(), |u| format!("{} / {}", format_bytes(u.used as f64), format_bytes(u.total as f64)))
    };
    let temp = |t: Option<f32>| t.map_or("—".into(), |t| format!("{t:.0} °C"));
    println!("Host      {}  (up {})", s.hostname, model::format_uptime(s.uptime));
    println!("Load      {}", s.load.map_or("—".into(), |l| format!("{:.2} / {:.2} / {:.2}", l[0], l[1], l[2])));
    println!(
        "CPU       {}  {} núcleos  {}  temp {}",
        pct(s.cpu),
        s.cores.len(),
        s.cpu_mhz.map_or("—".into(), |m| format!("{m} MHz")),
        temp(s.cpu_temp_c)
    );
    println!("Núcleos   {}", s.cores.iter().map(|c| format!("{c:.0}")).collect::<Vec<_>>().join(" "));
    println!("Memória   {}  ({})", usage(s.memory), pct(s.memory.and_then(|m| m.percent())));
    println!("Swap      {}", usage(s.swap));
    match &s.network {
        Some(n) => println!(
            "Rede      {}{}  ↓ {}  ↑ {}",
            n.interface,
            if n.automatic { " (auto)" } else { "" },
            model::format_rate(n.down_bps),
            model::format_rate(n.up_bps)
        ),
        None => println!("Rede      —"),
    }
    match &s.disk {
        Some(d) => println!(
            "Disco     {}  R {}  W {}  temp {}",
            d.label,
            model::format_rate(d.read_bps),
            model::format_rate(d.write_bps),
            temp(s.disk_temp_c)
        ),
        None => println!("Disco     —"),
    }
    for v in &s.volumes {
        println!("Volume    {}  {}", v.label, usage(Some(v.usage)));
    }
    match &s.gpu {
        Some(g) => println!("GPU       {}  {}  temp {}  VRAM {}", g.name, pct(g.util), temp(g.temp_c), usage(g.vram)),
        None => println!("GPU       —"),
    }
    if let Some(b) = s.battery {
        println!("Bateria   {}%{}", b.percent, if b.charging { " (carregando)" } else { "" });
    }
    println!("Processos {}  threads {}", opt(s.processes), opt(s.threads));
    for p in &s.top_cpu {
        println!("  CPU  {:>5.1}%  {}", p.value, p.name);
    }
    for p in &s.top_memory {
        println!("  RAM  {:>9}  {}", format_bytes(p.value), p.name);
    }
}

fn opt(v: Option<u32>) -> String {
    v.map_or("—".into(), |v| v.to_string())
}

/// Release builds have no console of their own; print to the one that started us.
fn attach_console() {
    use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}
