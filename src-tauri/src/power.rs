//! Power awareness, so background work stays cheap when nobody is looking.
//!
//! - While the Mac sleeps, or its displays do (lid closed, or display
//!   sleep), background polling pauses entirely. macOS still wakes the
//!   machine briefly now and then (Power Nap, network maintenance); without
//!   this the tray poller would spawn `colima`/`docker` on each of those.
//! - On battery (or in Low Power Mode) the tray poller runs less often while
//!   the dashboard is hidden.
//!
//! - Sleep and wake are also passed to [`crate::sleep`], which can pause
//!   containers or stop the VM.
//!
//! On other platforms the machine is never treated as asleep or on battery.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tauri::{AppHandle, Manager};
use tokio::sync::Notify;

#[derive(Default)]
struct Inner {
    system_asleep: AtomicBool,
    screens_asleep: AtomicBool,
    woke: Notify,
}

/// Shared sleep state, managed by the app.
#[derive(Default, Clone)]
pub struct Power(Arc<Inner>);

impl Power {
    /// True while the system or its displays are asleep.
    pub fn dormant(&self) -> bool {
        self.0.system_asleep.load(Ordering::SeqCst) || self.0.screens_asleep.load(Ordering::SeqCst)
    }

    /// Set a flag. Returns true when this woke the machine from dormant.
    fn set(&self, flag: &AtomicBool, value: bool) -> bool {
        let was = self.dormant();
        flag.store(value, Ordering::SeqCst);
        if !self.dormant() {
            self.0.woke.notify_waiters();
            return was;
        }
        false
    }

    /// Sleep for `dur`, then, if the machine is dormant, keep waiting until
    /// it wakes. Returns early on wake so callers refresh straight away.
    pub async fn pause(&self, dur: Duration) {
        let woke = self.0.woke.notified();
        tokio::pin!(woke);
        // Register before checking, so a wake in between is not missed.
        woke.as_mut().enable();
        if self.dormant() {
            woke.await;
            return;
        }
        tokio::time::sleep(dur).await;
        loop {
            let woke = self.0.woke.notified();
            tokio::pin!(woke);
            woke.as_mut().enable();
            if !self.dormant() {
                return;
            }
            woke.await;
        }
    }
}

/// True when running on battery or in Low Power Mode.
pub fn on_battery() -> bool {
    imp::on_battery()
}

/// Start tracking sleep state. Call once, on the main thread, during setup.
pub fn init(app: &AppHandle) {
    let power = Power::default();
    app.manage(power.clone());
    let app = app.clone();
    imp::observe(power, move |event| crate::sleep::on_event(&app, event));
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ptr::NonNull;

    use block2::RcBlock;
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::string::{CFString, CFStringRef};
    use objc2_app_kit::{
        NSWorkspace, NSWorkspaceDidWakeNotification, NSWorkspaceScreensDidSleepNotification,
        NSWorkspaceScreensDidWakeNotification, NSWorkspaceWillSleepNotification,
    };
    use objc2_foundation::{NSNotification, NSNotificationName, NSProcessInfo};

    use super::Power;
    use crate::sleep::Event;

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOPSCopyPowerSourcesInfo() -> core_foundation::base::CFTypeRef;
        fn IOPSGetProvidingPowerSourceType(
            snapshot: core_foundation::base::CFTypeRef,
        ) -> CFStringRef;
    }

    pub fn on_battery() -> bool {
        if NSProcessInfo::processInfo().isLowPowerModeEnabled() {
            return true;
        }
        // SAFETY: IOPSCopyPowerSourcesInfo follows the Create rule (we own the
        // snapshot); IOPSGetProvidingPowerSourceType follows the Get rule.
        unsafe {
            let snapshot = IOPSCopyPowerSourcesInfo();
            if snapshot.is_null() {
                return false;
            }
            let snapshot = CFType::wrap_under_create_rule(snapshot);
            let kind = IOPSGetProvidingPowerSourceType(snapshot.as_CFTypeRef());
            !kind.is_null() && CFString::wrap_under_get_rule(kind) == "Battery Power"
        }
    }

    pub fn observe(power: Power, on_event: impl Fn(Event) + Clone + 'static) {
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        // (notification, which flag, asleep?)
        let events: [(&NSNotificationName, bool, bool); 4] = unsafe {
            [
                (NSWorkspaceWillSleepNotification, true, true),
                (NSWorkspaceDidWakeNotification, true, false),
                (NSWorkspaceScreensDidSleepNotification, false, true),
                (NSWorkspaceScreensDidWakeNotification, false, false),
            ]
        };
        for (name, system, asleep) in events {
            let (power, on_event) = (power.clone(), on_event.clone());
            let block = RcBlock::new(move |_: NonNull<NSNotification>| {
                let flag = if system {
                    &power.0.system_asleep
                } else {
                    &power.0.screens_asleep
                };
                let was_awake = !power.dormant();
                let woke = power.set(flag, asleep);
                match (asleep, system) {
                    _ if woke => on_event(Event::Awake),
                    (true, true) => on_event(Event::SystemWillSleep),
                    // Displays sleeping after the system did needs nothing.
                    (true, false) if was_awake => on_event(Event::ScreensSleep),
                    _ => {}
                }
            });
            // SAFETY: no object filter; a nil queue runs the block on the
            // posting (main) thread, which the block (and `on_event`) expect.
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
            };
            // Observe for the app's lifetime.
            std::mem::forget(token);
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::Power;
    use crate::sleep::Event;

    pub fn on_battery() -> bool {
        false
    }

    pub fn observe(_power: Power, _on_event: impl Fn(Event) + Clone + 'static) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pause_waits_while_dormant_and_returns_on_wake() {
        let p = Power::default();
        p.set(&p.0.screens_asleep, true);
        let waiter = {
            let p = p.clone();
            tokio::spawn(async move { p.pause(Duration::from_millis(1)).await })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiter.is_finished(), "should wait while screens sleep");
        assert!(p.set(&p.0.screens_asleep, false), "reports the wake");
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("returns on wake")
            .unwrap();
    }

    #[tokio::test]
    async fn pause_sleeps_normally_when_awake() {
        let p = Power::default();
        tokio::time::timeout(Duration::from_secs(1), p.pause(Duration::from_millis(5)))
            .await
            .expect("plain sleep");
    }

    #[test]
    fn on_battery_queries_without_crashing() {
        // The answer depends on the machine; this checks the FFI links and runs.
        let _ = on_battery();
    }

    #[test]
    fn dormant_if_either_asleep() {
        let p = Power::default();
        assert!(!p.dormant());
        p.set(&p.0.system_asleep, true);
        assert!(p.dormant());
        p.set(&p.0.system_asleep, false);
        p.set(&p.0.screens_asleep, true);
        assert!(p.dormant());
    }
}
