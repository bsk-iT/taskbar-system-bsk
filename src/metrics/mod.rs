//! Collectors and the sampler that runs them.
//!
//! A collector owns one area (CPU, network...), keeps whatever state it needs between samples
//! (previous counters for rates, open handles, PDH queries) and writes only its own fields of
//! the [`Snapshot`]. Rules:
//! - No panics on odd OS data: check sizes, use `.get()`, saturate arithmetic.
//! - A value the machine cannot provide stays `None` (drawn as "—"), never a false 0.
//! - Expensive work (process lists, per-volume queries) only when [`Every`] says so.
//! - Open handles/queries once and reuse them; sampling must not allocate per call beyond small
//!   `String`/`Vec` updates of the snapshot.

pub mod pdh;

mod battery;
mod capacity;
mod cpu;
mod disk;
mod gpu;
mod memory;
mod network;
mod processes;
mod system;

use crate::diag;
#[cfg(test)]
use crate::model::History;
use crate::model::{Snapshot, State};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

/// When a collector runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Every {
    /// Every sampler tick (2 s with the panel open, 5 s closed, user configurable).
    Tick,
    /// At most this often, panel open or not (capacity, battery).
    Slow(Duration),
    /// Every tick while the panel is open; never while closed (process lists).
    PanelOnly,
}

pub trait Collector {
    /// Short stable name for diagnostics, e.g. "cpu".
    fn name(&self) -> &'static str;
    fn every(&self) -> Every {
        Every::Tick
    }
    /// Reads the OS and updates this collector's fields of `snap`. `panel_open` lets a collector
    /// clear panel-only data when the panel closes.
    fn sample(&mut self, snap: &mut Snapshot, panel_open: bool);
}

/// Every collector, in sample order (CPU first: others may use its timing).
fn all() -> Vec<Box<dyn Collector>> {
    vec![
        cpu::collector(),
        memory::collector(),
        system::collector(),
        network::collector(),
        disk::collector(),
        capacity::collector(),
        gpu::collector(),
        battery::collector(),
        processes::collector(),
    ]
}

struct Slot {
    collector: Box<dyn Collector>,
    last: Option<Instant>,
    disabled: bool,
}

pub struct Sampler {
    slots: Vec<Slot>,
    state: State,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::with(all())
    }
}

impl Sampler {
    fn with(collectors: Vec<Box<dyn Collector>>) -> Self {
        let slots = collectors.into_iter().map(|collector| Slot { collector, last: None, disabled: false }).collect();
        Self { slots, state: State::default() }
    }

    /// One tick: runs the due collectors, records history, returns the new state.
    /// `forced` (startup, "Atualizar agora", resume) runs every collector except panel-only ones
    /// while the panel is closed.
    pub fn tick(&mut self, panel_open: bool, tick: Duration, forced: bool) -> &State {
        let now = Instant::now();
        for slot in self.slots.iter_mut().filter(|s| !s.disabled) {
            let due = match slot.collector.every() {
                Every::Tick => true,
                Every::PanelOnly => panel_open,
                Every::Slow(d) => forced || slot.last.is_none_or(|t| now.duration_since(t) >= d),
            };
            // Panel-only collectors still get one call after closing, to clear their data.
            let clear = matches!(slot.collector.every(), Every::PanelOnly) && !panel_open && slot.last.is_some();
            if !due && !clear {
                continue;
            }
            let started = Instant::now();
            let snap = &mut self.state.snapshot;
            let result = catch_unwind(AssertUnwindSafe(|| slot.collector.sample(snap, panel_open)));
            let name = slot.collector.name();
            match result {
                Ok(()) => {
                    slot.last = if clear { None } else { Some(now) };
                    let took = started.elapsed();
                    if took >= Duration::from_millis(200) {
                        diag::event(&format!("sample:{name}"), format!("took {} ms", took.as_millis()));
                    }
                }
                Err(_) => {
                    slot.disabled = true;
                    diag::event(&format!("sample:{name}"), "collector panicked; disabled until restart");
                }
            }
        }
        let secs = tick.as_secs().max(1) as u32;
        let State { snapshot, history } = &mut self.state;
        history.record(snapshot, secs);
        &self.state
    }

    #[cfg(test)]
    fn snapshot(&self) -> &Snapshot {
        &self.state.snapshot
    }

    #[cfg(test)]
    fn history(&self) -> &History {
        &self.state.history
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    struct Fake {
        calls: Rc<Cell<u32>>,
        every: Every,
        panic: bool,
    }

    impl Collector for Fake {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn every(&self) -> Every {
            self.every
        }
        fn sample(&mut self, snap: &mut Snapshot, panel_open: bool) {
            self.calls.set(self.calls.get() + 1);
            assert!(!self.panic, "boom");
            snap.cpu = panel_open.then_some(50.0);
        }
    }

    fn sampler(every: Every, panic: bool) -> (Sampler, Rc<Cell<u32>>) {
        let calls = Rc::new(Cell::new(0));
        (Sampler::with(vec![Box::new(Fake { calls: calls.clone(), every, panic })]), calls)
    }

    #[test]
    fn panel_only_runs_while_open_and_clears_once_after() {
        let (mut s, calls) = sampler(Every::PanelOnly, false);
        s.tick(false, Duration::from_secs(5), true);
        assert_eq!(calls.get(), 0);
        s.tick(true, Duration::from_secs(2), false);
        assert_eq!(s.snapshot().cpu, Some(50.0));
        s.tick(false, Duration::from_secs(5), false);
        assert_eq!(s.snapshot().cpu, None, "cleared after closing");
        s.tick(false, Duration::from_secs(5), false);
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn slow_collectors_respect_their_interval_unless_forced() {
        let (mut s, calls) = sampler(Every::Slow(Duration::from_secs(3600)), false);
        s.tick(false, Duration::from_secs(5), false);
        s.tick(false, Duration::from_secs(5), false);
        assert_eq!(calls.get(), 1);
        s.tick(false, Duration::from_secs(5), true);
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn panicking_collector_is_disabled_and_history_still_records() {
        let (mut s, calls) = sampler(Every::Tick, true);
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        s.tick(true, Duration::from_secs(2), true);
        std::panic::set_hook(prev);
        s.tick(true, Duration::from_secs(2), false);
        assert_eq!(calls.get(), 1);
        assert_eq!(s.history().cpu.len(), 2);
        assert_eq!(s.history().window(), Duration::from_secs(4));
    }
}
