# taskbar-system-bsk

Lightweight Rust system monitor for the Windows 11 taskbar: CPU, memory, GPU, temperature and network in the taskbar, and a full dashboard (with disk and processes) one click away. Dashboard inspired by [omarchy-system-monitor](https://github.com/Harshith292002/omarchy-system-monitor) (Linux).

<p align="center"><a href="README.md">Português</a> · <strong>English</strong></p>

<p align="center">
  <img src="taskbar-system-bsk.png" alt="BSK System dashboard: CPU, memory and temperature cards, CPU and memory chart, cores, GPU, network, disk, volume capacity and processes" width="360">
</p>

---

**Download:** `taskbar-system-bsk.exe` is on the [Releases](https://github.com/bsk-iT/taskbar-system-bsk/releases) page. No installation needed.

- **Light:** one portable executable (~530 KB), ~1.4 MB of RAM and ~0.02% CPU when idle.
- **No administrator rights and no network:** only Windows' own APIs; nothing is sent anywhere.
- **Honest:** a value the computer does not report shows as "—", never as a fake 0.

The interface is in Portuguese.

## Features

| Part | Contents |
|---|---|
| Taskbar | widget with CPU, RAM and network (or another mode), warning and critical colors, tray icon as a fallback, start with Windows, diagnostics |
| Dashboard | CPU, memory and temperature cards, recent CPU and memory chart, cores (P and E apart), GPU, network, disk, volume capacity, processes |
| Theme | light or dark following the Windows taskbar, in the BSK colors (dashboard and menu) |
| Alerts | notification when CPU, memory or temperature stay critical for 1 minute |

## Usage

Run `taskbar-system-bsk.exe` from a permanent folder. The widget appears in the taskbar, next to the notification area. The executable is not signed; SmartScreen may warn (**More info → Run anyway**). The release build turns **Iniciar com o Windows** (start with Windows) on by default; turn it off in the menu if you prefer.

| In the taskbar | Action |
|---|---|
| Left click | Opens or closes the dashboard |
| Right click | Menu: taskbar mode, refresh now, interval, thresholds, network interface, taskbar or tray, alerts, start with Windows, copy diagnostics, quit |
| Middle click | Opens Task Manager |

The default taskbar mode, **CPU + RAM + Rede**, shows two lines: CPU and memory use on top, download (↓) and upload (↑) below. Other modes: Adaptive (whichever of CPU and memory is under more pressure), CPU, Memory, GPU, Temperature, CPU + Memory and Icon only. CPU, memory and GPU turn yellow at the warning threshold (80%) and red at the critical one (95%), both configurable; in Temperature mode the same numbers apply in °C. Network never changes color.

If the taskbar is vertical or the widget cannot be created, the app falls back to a tray icon automatically. Other widgets next to the notification area are not covered.

The dashboard and the menu open away from the taskbar, next to the widget (above it, or below if the taskbar is at the top), and close on an outside click or with `Esc`. By default, the dashboard refreshes every 2 s while open and the taskbar every 5 s while it is closed (menu **Intervalo**). GPU, VRAM and temperatures show only if the driver reports them; processes are collected only while the dashboard is open.

| With the dashboard open | Action |
|---|---|
| `R` | Refresh |
| `B` | Open Task Manager |
| `Esc` | Close |

Isolated spikes do not trigger an alert: only a critical level held for a full minute.

## Where the numbers come from

| Metric | Source |
|---|---|
| Total and per-core CPU | `NtQuerySystemInformation` |
| Frequency | `Processor Information` counters |
| Memory / page file | `GlobalMemoryStatusEx` / `Paging File` |
| Load average | 1/5/15 min moving average of the processor queue (Windows has no load average) |
| Network | `GetIfTable2` + default route |
| Disk | `PhysicalDisk` counters; temperature via storage query |
| GPU | `GPU Engine` and `GPU Adapter Memory` counters (the same as Task Manager); temperature via WDDM |
| Processes | `NtQuerySystemInformation` |

CPU temperature is not read: Windows only exposes it through a kernel driver with administrator rights. The temperature card uses the GPU (or the SSD) instead.

## Command line

```text
taskbar-system-bsk.exe --list    print a full reading to the console and exit
taskbar-system-bsk.exe --quit    close the running instance
```

Diagnostics go to `%LOCALAPPDATA%\taskbar-system-bsk\diagnostics.log` (menu **Copiar diagnóstico**).

## Building

Requirements: Rust (MSVC toolchain) and Visual Studio Build Tools with the Windows SDK.

```sh
cargo build --release
```

## License

[MIT](LICENSE).

Third-party notices, including the original projects, are in [NOTICE](NOTICE).
