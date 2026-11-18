//! Toast notifications for sustained pressure: CPU, memory or temperature above the critical
//! threshold for a whole minute (a single spike never alerts).
//!
//! Unpackaged apps can show toasts once their AppUserModelID is registered under
//! HKCU\Software\Classes\AppUserModelId\<id> with a DisplayName.

use crate::model::Snapshot;
use crate::settings;
use std::time::{Duration, Instant};
use windows::core::HSTRING;
use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};

pub const APP_ID: &str = "TaskbarSystemBsk";
/// How long a value must stay critical before alerting.
const SUSTAIN: Duration = Duration::from_secs(60);
/// Temperatures (°C) treated as critical; percent thresholds don't apply to them.
const CRITICAL_TEMP_C: f32 = 90.0;

/// One watched value: when it went critical, and whether this episode already alerted.
#[derive(Default)]
struct Watch {
    since: Option<Instant>,
    alerted: bool,
}

impl Watch {
    /// True exactly once per episode, after `SUSTAIN` of continuous critical readings.
    fn update(&mut self, critical: bool, now: Instant) -> bool {
        if !critical {
            *self = Self::default();
            return false;
        }
        let since = *self.since.get_or_insert(now);
        if !self.alerted && now.duration_since(since) >= SUSTAIN {
            self.alerted = true;
            return true;
        }
        false
    }
}

#[derive(Default)]
pub struct Alerts {
    cpu: Watch,
    memory: Watch,
    temp: Watch,
}

impl Alerts {
    pub fn check(&mut self, s: &Snapshot) {
        let now = Instant::now();
        let (_, critical) = settings::thresholds();
        let critical = critical as f32;
        let mut fire = Vec::new();
        if let Some(cpu) = s.cpu {
            if self.cpu.update(cpu >= critical, now) {
                fire.push(format!("CPU em {cpu:.0}% há mais de 1 minuto."));
            }
        }
        if let Some(mem) = s.memory.and_then(|m| m.percent()) {
            if self.memory.update(mem >= critical, now) {
                fire.push(format!("Memória em {mem:.0}% há mais de 1 minuto."));
            }
        }
        if let Some((t, source)) = s.headline_temp() {
            if self.temp.update(t >= CRITICAL_TEMP_C, now) {
                fire.push(format!("Temperatura ({source}) em {t:.0} °C há mais de 1 minuto."));
            }
        }
        if fire.is_empty() || !settings::alerts_enabled() {
            return;
        }
        if let Err(e) = show("Sistema sob pressão", &fire.join("\n")) {
            crate::diag::event("notify", format!("toast failed: {e}"));
        }
    }
}

pub fn show(title: &str, body: &str) -> windows::core::Result<()> {
    let xml = format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>",
        escape(title),
        escape(body)
    );
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(xml))?;
    let toast = ToastNotification::CreateToastNotification(&doc)?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))?.Show(&toast)
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alerts_once_after_a_sustained_minute() {
        let mut w = Watch::default();
        let t0 = Instant::now();
        assert!(!w.update(true, t0));
        assert!(!w.update(true, t0 + Duration::from_secs(59)));
        assert!(w.update(true, t0 + Duration::from_secs(60)));
        assert!(!w.update(true, t0 + Duration::from_secs(120)), "once per episode");
        assert!(!w.update(false, t0 + Duration::from_secs(121)));
        assert!(!w.update(true, t0 + Duration::from_secs(122)), "a new episode restarts the clock");
    }

    #[test]
    fn a_dip_resets_the_clock() {
        let mut w = Watch::default();
        let t0 = Instant::now();
        w.update(true, t0);
        w.update(false, t0 + Duration::from_secs(30));
        assert!(!w.update(true, t0 + Duration::from_secs(70)));
    }
}
