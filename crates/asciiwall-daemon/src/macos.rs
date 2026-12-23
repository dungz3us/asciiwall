//! What the winit backend needs to be a wallpaper on macOS: borderless
//! windows at the desktop level (above the system wallpaper, below the
//! desktop icons) on every screen and every Space, and the checks that
//! compositors or the GNOME extension do elsewhere, once per
//! [`CHECK_INTERVAL`]: is the wallpaper covered, did the config file or the
//! screen layout change.

use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSEvent, NSEventMask, NSScreen, NSView, NSWindow, NSWindowAnimationBehavior,
    NSWindowCollectionBehavior, NSWindowOcclusionState,
};
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType, CFUUID, CGRect};
use objc2_core_graphics::{
    CGRectMakeWithDictionaryRepresentation, CGWindowLevelForKey, CGWindowLevelKey,
    CGWindowListCopyWindowInfo, CGWindowListOption, kCGWindowAlpha, kCGWindowBounds,
    kCGWindowLayer,
};
use objc2_foundation::{NSNumber, ns_string};
use winit::event_loop::ActiveEventLoop;
use winit::platform::macos::WindowAttributesExtMacOS as _;
use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
use winit::window::Window;

use crate::restart::{Watch, restart};
use crate::{Screen, Wallpapers};

const CHECK_INTERVAL: Duration = Duration::from_secs(1);
/// The wallpaper has to stay hidden this long to count as covered: macOS
/// reports hidden/visible in quick bursts while windows open and move.
const COVERED_AFTER: Duration = Duration::from_secs(1);
/// Slack, in points, when deciding whether a window fills a screen.
const FILL_SLACK: f64 = 1.0;

#[derive(Clone, Debug, PartialEq)]
struct Place {
    /// See [`Screen::id`].
    id: String,
    frame: CGRect,
    scale: f64,
}

type Layout = Vec<Place>;

/// The state behind the periodic checks.
pub struct Desktop {
    watch: Option<Watch>,
    pause: crate::pause::Handle,
    /// Whether anyone cares about "covered" (the auto-pause setting).
    track_covered: bool,
    covered: bool,
    /// Since when no window can be seen.
    hidden_since: Option<Instant>,
    /// The screens the windows were made for.
    layout: Layout,
    /// Which of them have a window, in the windows' order.
    shown: Vec<usize>,
    /// A different layout seen by the last check.
    changed_layout: Option<Layout>,
    next_check: Instant,
}

impl Desktop {
    pub fn new(watch: Option<Watch>, pause: crate::pause::Handle, track_covered: bool) -> Self {
        Desktop {
            watch,
            pause,
            track_covered,
            covered: false,
            hidden_since: None,
            layout: Vec::new(),
            shown: Vec::new(),
            changed_layout: None,
            next_check: Instant::now() + CHECK_INTERVAL,
        }
    }

    pub fn covered(&self) -> bool {
        self.covered
    }

    pub fn next_check(&self) -> Instant {
        self.next_check
    }

    /// One hidden window, and its file, for every screen that has a
    /// wallpaper; [`show`] them once drawn.
    pub fn open_windows(
        &mut self,
        el: &ActiveEventLoop,
        wallpapers: &Wallpapers,
    ) -> Result<Vec<(Arc<Window>, PathBuf)>> {
        self.layout = layout(main_thread()?);
        let mut windows = Vec::new();
        for (i, place) in self.layout.iter().enumerate() {
            let Some(file) = wallpapers.on(Some(&place.id)) else {
                continue;
            };
            let attrs = Window::default_attributes()
                .with_title("asciiwall")
                .with_decorations(false)
                .with_has_shadow(false)
                .with_active(false)
                .with_visible(false);
            let window = Arc::new(el.create_window(attrs)?);
            pin(&*ns_window(&window)?, place.frame);
            self.shown.push(i);
            windows.push((window, file.into()));
        }
        Ok(windows)
    }

    /// Replaces the process when the config file or the screens changed;
    /// returns an error if that fails.
    pub fn check(&mut self, now: Instant) -> Result<()> {
        self.next_check = now + CHECK_INTERVAL;
        if self.watch.as_ref().is_some_and(Watch::changed) {
            return Err(restart());
        }
        // Screens come and go one by one (docking, waking up), so wait until
        // two checks agree. No screens at all is a sleeping Mac: keep going.
        let layout = layout(main_thread()?);
        if layout == self.layout || layout.is_empty() {
            self.changed_layout = None;
        } else if self.changed_layout.as_ref() == Some(&layout) {
            return Err(restart());
        } else {
            self.changed_layout = Some(layout);
        }
        Ok(())
    }

    /// Tells auto-pause whether any of `windows` can be seen.
    pub fn update_covered<'a>(&mut self, windows: impl Iterator<Item = &'a Window>) -> Result<()> {
        if !self.track_covered || self.shown.is_empty() {
            return Ok(());
        }
        let areas = work_areas(main_thread()?);
        let filled = filled(&areas, &app_windows());
        let mut hidden = true;
        for (&screen, window) in self.shown.iter().zip(windows) {
            // macOS reports a window as hidden when others cover it entirely:
            // behind a full-screen app, or with the display off. A zoomed
            // window leaves the menu bar's strip free, hence `filled`.
            let visible = ns_window(window)?
                .occlusionState()
                .contains(NSWindowOcclusionState::Visible);
            hidden &= !visible || filled.get(screen).copied().unwrap_or(false);
        }
        // Showing again counts at once.
        let now = Instant::now();
        self.hidden_since = hidden.then(|| self.hidden_since.unwrap_or(now));
        let covered = self
            .hidden_since
            .is_some_and(|since| now.duration_since(since) >= COVERED_AFTER);
        if covered != self.covered {
            self.covered = covered;
            self.pause.set_covered(covered);
        }
        Ok(())
    }
}

fn main_thread() -> Result<MainThreadMarker> {
    MainThreadMarker::new().context("not on the main thread")
}

fn layout(mtm: MainThreadMarker) -> Layout {
    NSScreen::screens(mtm)
        .iter()
        .map(|s| Place {
            id: screen_id(&s),
            frame: s.frame(),
            scale: s.backingScaleFactor(),
        })
        .collect()
}

/// The UUID that macOS itself remembers a display by. The name would not do:
/// it is numbered when two monitors are the same model, in any order.
fn screen_id(screen: &NSScreen) -> String {
    #[link(name = "ColorSync", kind = "framework")]
    unsafe extern "C" {
        fn CGDisplayCreateUUIDFromDisplayID(display: u32) -> Option<NonNull<CFUUID>>;
    }
    let number = screen
        .deviceDescription()
        .objectForKey(ns_string!("NSScreenNumber"))
        .and_then(|n| n.downcast::<NSNumber>().ok());
    // SAFETY: any number is fine to ask about, and the result is ours.
    let uuid = number
        .and_then(|n| unsafe { CGDisplayCreateUUIDFromDisplayID(n.unsignedIntValue()) })
        .map(|uuid| unsafe { CFRetained::from_raw(uuid) });
    uuid.and_then(|uuid| CFUUID::new_string(None, Some(&uuid)))
        .map_or_else(|| screen.localizedName().to_string(), |s| s.to_string())
}

pub fn screens() -> Result<Vec<Screen>> {
    let screens = NSScreen::screens(main_thread()?);
    // The first screen is the primary one, where AppKit's y axis starts.
    let primary = screens.iter().next().map_or(0.0, |s| s.frame().size.height);
    Ok(screens
        .iter()
        .map(|s| {
            let f = s.frame();
            Screen {
                id: screen_id(&s),
                name: s.localizedName().to_string(),
                x: f.origin.x as i32,
                y: (primary - (f.origin.y + f.size.height)) as i32,
                width: f.size.width as u32,
                height: f.size.height as u32,
            }
        })
        .collect())
}

fn ns_window(window: &Window) -> Result<Retained<NSWindow>> {
    let RawWindowHandle::AppKit(handle) = window.window_handle()?.as_raw() else {
        anyhow::bail!("not an AppKit window");
    };
    // SAFETY: winit hands out its live NSView, and `window` keeps it alive.
    let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
    view.window().context("the view has no window")
}

/// Makes `window` part of the desktop, filling the screen at `frame`.
fn pin(window: &NSWindow, frame: CGRect) {
    window.setLevel(CGWindowLevelForKey(CGWindowLevelKey::DesktopWindowLevelKey) as isize);
    // On every Space, and left in place by Mission Control and Cmd+`.
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    // Clicks belong to the Finder's desktop.
    window.setIgnoresMouseEvents(true);
    window.setCanHide(false);
    // Without the zoom on opening: it stops halfway while the display sleeps,
    // which is also when a changed screen layout restarts the daemon.
    window.setAnimationBehavior(NSWindowAnimationBehavior::None);
    window.setFrame_display(frame, false);
}

/// Puts a window on screen without activating this process.
pub fn show(window: &Window) -> Result<()> {
    ns_window(window)?.orderFrontRegardless();
    Ok(())
}

/// The pointer in `window`'s physical pixels, if it is over that screen.
/// Other windows in between do not matter: the glow follows underneath.
pub fn pointer(window: &Window) -> Result<Option<(f32, f32)>> {
    let ns = ns_window(window)?;
    Ok(pointer_in(
        ns.frame(),
        ns.backingScaleFactor(),
        NSEvent::mouseLocation(),
    ))
}

/// `frame` and `at` in AppKit's global coordinates (points, y upwards).
fn pointer_in(frame: CGRect, scale: f64, at: objc2_core_foundation::CGPoint) -> Option<(f32, f32)> {
    let x = at.x - frame.origin.x;
    let y = frame.origin.y + frame.size.height - at.y;
    let inside = (0.0..frame.size.width).contains(&x) && (0.0..frame.size.height).contains(&y);
    inside.then_some(((x * scale) as f32, (y * scale) as f32))
}

/// Calls `moved` whenever the pointer moves, until the result is dropped.
/// The wallpaper never gets mouse events itself: the Finder's desktop is on
/// top of it. Watching the mouse, unlike the keyboard, needs no permission.
pub fn watch_pointer(moved: impl Fn() + 'static) -> Option<PointerWatch> {
    let block = RcBlock::new(move |_: NonNull<NSEvent>| moved());
    let mask = NSEventMask::MouseMoved
        | NSEventMask::LeftMouseDragged
        | NSEventMask::RightMouseDragged
        | NSEventMask::OtherMouseDragged;
    NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &block).map(PointerWatch)
}

pub struct PointerWatch(Retained<AnyObject>);

impl Drop for PointerWatch {
    fn drop(&mut self) {
        // SAFETY: the object came from addGlobalMonitor and is removed once.
        unsafe { NSEvent::removeMonitor(&self.0) };
    }
}

/// Every screen minus menu bar and Dock, with the origin at the top left of
/// the primary screen and y downwards, like [`app_windows`].
fn work_areas(mtm: MainThreadMarker) -> Vec<CGRect> {
    let screens = NSScreen::screens(mtm);
    // The first screen is the primary one, where AppKit's y axis starts.
    let Some(primary) = screens.iter().next().map(|s| s.frame().size.height) else {
        return Vec::new();
    };
    screens
        .iter()
        .map(|s| {
            let mut r = s.visibleFrame();
            r.origin.y = primary - (r.origin.y + r.size.height);
            r
        })
        .collect()
}

/// Which `areas` one of `windows` fills on its own.
fn filled(areas: &[CGRect], windows: &[CGRect]) -> Vec<bool> {
    let fills = |w: &CGRect, a: &CGRect| {
        w.origin.x <= a.origin.x + FILL_SLACK
            && w.origin.y <= a.origin.y + FILL_SLACK
            && w.origin.x + w.size.width >= a.origin.x + a.size.width - FILL_SLACK
            && w.origin.y + w.size.height >= a.origin.y + a.size.height - FILL_SLACK
    };
    areas
        .iter()
        .map(|a| windows.iter().any(|w| fills(w, a)))
        .collect()
}

/// Bounds of the ordinary, opaque application windows on screen. Reading
/// bounds (unlike titles or contents) needs no screen-recording permission.
fn app_windows() -> Vec<CGRect> {
    let options =
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(list) = CGWindowListCopyWindowInfo(options, 0) else {
        return Vec::new();
    };
    // SAFETY: documented to be an array of dictionaries with string keys.
    let list = unsafe { list.cast_unchecked::<CFDictionary<CFString, CFType>>() };
    list.iter()
        .filter_map(|info| {
            let number = |key: &CFString| info.get(key)?.downcast_ref::<CFNumber>()?.as_f64();
            // SAFETY: constant strings exported by CoreGraphics.
            let (layer, alpha, bounds) =
                unsafe { (kCGWindowLayer, kCGWindowAlpha, kCGWindowBounds) };
            if number(layer)? != 0.0 || number(alpha)? < 1.0 {
                return None;
            }
            let bounds: CFRetained<CFDictionary> = info.get(bounds)?.downcast().ok()?;
            let mut rect = CGRect::default();
            // SAFETY: `bounds` is a rectangle in dictionary form.
            unsafe { CGRectMakeWithDictionaryRepresentation(Some(&bounds), &mut rect) }
                .then_some(rect)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_foundation::{CGPoint, CGSize};

    fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
        CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
    }

    #[test]
    fn a_screen_is_filled_by_one_window_only() {
        let areas = [
            rect(0.0, 25.0, 1000.0, 700.0),
            rect(1000.0, 0.0, 500.0, 900.0),
        ];
        let zoomed = rect(0.0, 25.0, 1000.0, 700.0);
        assert_eq!(filled(&areas, &[zoomed]), [true, false]);
        let halves = [
            rect(0.0, 25.0, 500.0, 700.0),
            rect(500.0, 25.0, 500.0, 700.0),
        ];
        assert_eq!(filled(&areas, &halves), [false, false]);
        // A full-screen window on the second screen.
        assert_eq!(filled(&areas, &[areas[1]]), [false, true]);
    }

    #[test]
    fn pointer_is_flipped_and_scaled() {
        // A 2x screen to the left of and above the primary one.
        let frame = rect(-800.0, 100.0, 800.0, 600.0);
        let at = |x, y| pointer_in(frame, 2.0, CGPoint::new(x, y));
        assert_eq!(at(-800.0, 700.0), Some((0.0, 0.0)));
        assert_eq!(at(-790.0, 680.0), Some((20.0, 40.0)));
        assert_eq!(at(10.0, 680.0), None, "on the primary screen");
        assert_eq!(at(-790.0, 50.0), None, "below the screen");
    }
}
