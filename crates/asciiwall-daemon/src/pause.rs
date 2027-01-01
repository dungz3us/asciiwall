//! Auto-pause: decides when playback should stop or slow down, and tells the
//! event loop.
//!
//! - **Covered**: whoever runs the daemon sends `SIGUSR1` when windows cover
//!   every monitor and `SIGUSR2` when the wallpaper shows again (the GNOME
//!   extension does). The handlers are installed in every daemon mode, so
//!   these signals never kill it, even with the policy turned off. The layer
//!   and macOS backends report it themselves, through [`Handle::set_covered`].
//! - **Battery** (Linux, macOS): the power supplies (sysfs, IOKit) are read
//!   every few seconds; "on battery" means the mains adapter is offline.

use std::sync::{Arc, Mutex};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::time::Duration;

use anyhow::Result;
use asciiwall_config::{OnBattery, Pause};

#[cfg(any(target_os = "linux", target_os = "macos"))]
const BATTERY_POLL: Duration = Duration::from_secs(5);

/// How playback should go on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pace {
    pub paused: bool,
    /// Redraw at most this often, for now.
    pub max_fps: Option<u16>,
}

fn pace(policy: Pause, covered: bool, battery: bool) -> Pace {
    Pace {
        paused: (policy.covered && covered) || (policy.battery == OnBattery::Pause && battery),
        max_fps: match policy.battery {
            OnBattery::Slow(fps) if battery => Some(fps),
            _ => None,
        },
    }
}

type Notify = Box<dyn Fn(Pace) + Send + Sync>;

struct Inner {
    policy: Pause,
    /// (covered, on battery, what was decided)
    state: Mutex<(bool, bool, Pace)>,
    notify: Notify,
}

impl Inner {
    fn update(&self, f: impl FnOnce(&mut bool, &mut bool)) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (covered, battery, was) = &mut *s;
        f(covered, battery);
        let new = pace(self.policy, *covered, *battery);
        if new != *was {
            *was = new;
            let why = match (
                self.policy.covered && *covered,
                self.policy.battery == OnBattery::Pause && *battery,
            ) {
                (true, true) => "covered, on battery",
                (true, false) => "covered",
                (false, _) => "on battery",
            };
            match new {
                Pace { paused: true, .. } => eprintln!("asciiwall: paused ({why})"),
                Pace {
                    max_fps: Some(fps), ..
                } => eprintln!("asciiwall: playing at up to {fps} fps (on battery)"),
                _ => eprintln!("asciiwall: playing"),
            }
            (self.notify)(new);
        }
    }
}

/// Lets a backend report "covered" itself.
#[derive(Clone)]
pub struct Handle(Arc<Inner>);

impl Handle {
    /// May call the `notify` callback given to [`watch`] right away.
    pub fn set_covered(&self, value: bool) {
        self.0.update(|covered, _| *covered = value);
    }
}

/// Starts watching; `notify(pace)` is called (from a background thread,
/// or from [`Handle::set_covered`]) whenever the decision changes. Call it
/// before opening any window, so the signal handlers are in place before
/// anyone can send a signal.
pub fn watch(policy: Pause, notify: impl Fn(Pace) + Send + Sync + 'static) -> Result<Handle> {
    let inner = Arc::new(Inner {
        policy,
        state: Mutex::new((false, false, Pace::default())),
        notify: Box::new(notify),
    });

    #[cfg(unix)]
    {
        use signal_hook::consts::{SIGUSR1, SIGUSR2};
        let mut signals = signal_hook::iterator::Signals::new([SIGUSR1, SIGUSR2])?;
        let inner = inner.clone();
        std::thread::Builder::new()
            .name("asciiwall-signals".into())
            .spawn(move || {
                for sig in signals.forever() {
                    inner.update(|covered, _| *covered = sig == SIGUSR1);
                }
            })?;
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if policy.battery != OnBattery::Play && on_battery().is_some() {
        let inner = inner.clone();
        std::thread::Builder::new()
            .name("asciiwall-battery".into())
            .spawn(move || {
                loop {
                    let now = on_battery().unwrap_or(false);
                    inner.update(|_, battery| *battery = now);
                    std::thread::sleep(BATTERY_POLL);
                }
            })?;
    }
    Ok(Handle(inner))
}

/// `Some(true)` when every mains adapter is offline, `None` when there is
/// none (a desktop computer, or no sysfs).
#[cfg(target_os = "linux")]
fn on_battery() -> Option<bool> {
    let mut found = false;
    for entry in std::fs::read_dir("/sys/class/power_supply").ok()?.flatten() {
        let path = entry.path();
        let read = |name: &str| std::fs::read_to_string(path.join(name)).unwrap_or_default();
        if read("type").trim() != "Mains" {
            continue;
        }
        found = true;
        if read("online").trim() == "1" {
            return Some(false);
        }
    }
    found.then_some(true)
}

/// `Some(true)` when the Mac draws from its battery, `None` when it has none
/// (a desktop computer).
#[cfg(target_os = "macos")]
fn on_battery() -> Option<bool> {
    use objc2_core_foundation::{CFArray, CFRetained, CFString, CFType};
    use std::ptr::NonNull;

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPSCopyPowerSourcesInfo() -> Option<NonNull<CFType>>;
        fn IOPSCopyPowerSourcesList(info: &CFType) -> Option<NonNull<CFArray>>;
        fn IOPSGetProvidingPowerSourceType(info: &CFType) -> Option<NonNull<CFString>>;
    }

    // SAFETY: the signatures match IOPowerSources.h. "Copy" functions return
    // an owned object, "Get" one that lives as long as `info`.
    unsafe {
        let info = CFRetained::from_raw(IOPSCopyPowerSourcesInfo()?);
        let sources = CFRetained::from_raw(IOPSCopyPowerSourcesList(&info)?);
        if sources.is_empty() {
            return None;
        }
        let kind = IOPSGetProvidingPowerSourceType(&info)?;
        Some(kind.as_ref().to_string() == "Battery Power")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_stops_slows_or_does_nothing() {
        let on = |battery| {
            let policy = Pause {
                covered: true,
                battery,
            };
            assert_eq!(pace(policy, false, false), Pace::default());
            assert!(pace(policy, true, false).paused);
            assert!(pace(policy, true, true).paused);
            pace(policy, false, true)
        };
        assert!(on(OnBattery::Pause).paused);
        let slow = Pace {
            paused: false,
            max_fps: Some(10),
        };
        assert_eq!(on(OnBattery::Slow(10)), slow);
        assert_eq!(on(OnBattery::Play), Pace::default());
        assert_eq!(pace(Pause::NEVER, true, true), Pace::default());
    }
}
