//! Auto-pause: decides when playback should stop, and tells the event loop.
//!
//! - **Covered**: whoever runs the daemon sends `SIGUSR1` when windows cover
//!   every monitor and `SIGUSR2` when the wallpaper shows again (the GNOME
//!   extension does). The handlers are installed in every daemon mode, so
//!   these signals never kill it, even with the policy turned off. The layer
//!   backend also reports it itself, through [`Handle::set_covered`].
//! - **Battery** (Linux): the power supplies in sysfs are read every few
//!   seconds; "on battery" means there is a mains adapter and it is offline.

use std::sync::{Arc, Mutex};
#[cfg(target_os = "linux")]
use std::time::Duration;

use anyhow::Result;
use asciiwall_config::Pause;

#[cfg(target_os = "linux")]
const BATTERY_POLL: Duration = Duration::from_secs(5);

type Notify = Box<dyn Fn(bool) + Send + Sync>;

struct Inner {
    policy: Pause,
    /// (covered, on battery, paused)
    state: Mutex<(bool, bool, bool)>,
    notify: Notify,
}

impl Inner {
    fn update(&self, f: impl FnOnce(&mut bool, &mut bool)) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (covered, battery, was) = &mut *s;
        f(covered, battery);
        let paused = (self.policy.covered && *covered) || (self.policy.battery && *battery);
        if paused != *was {
            *was = paused;
            let why = match (
                self.policy.covered && *covered,
                self.policy.battery && *battery,
            ) {
                (true, true) => "covered, on battery",
                (true, false) => "covered",
                (false, true) => "on battery",
                (false, false) => "",
            };
            if paused {
                eprintln!("asciiwall: paused ({why})");
            } else {
                eprintln!("asciiwall: playing");
            }
            (self.notify)(paused);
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

/// Starts watching; `notify(paused)` is called (from a background thread,
/// or from [`Handle::set_covered`]) whenever the decision changes. Call it
/// before opening any window, so the signal handlers are in place before
/// anyone can send a signal.
pub fn watch(policy: Pause, notify: impl Fn(bool) + Send + Sync + 'static) -> Result<Handle> {
    let inner = Arc::new(Inner {
        policy,
        state: Mutex::new((false, false, false)),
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

    #[cfg(target_os = "linux")]
    if policy.battery && on_battery().is_some() {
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
