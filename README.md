# asciiwall

Ultra-light animated ASCII wallpapers. Feed it an image or a video; it turns
every frame into colored characters once, then plays them back for almost no
CPU.

> Status: early. Works as a wallpaper on GNOME (Wayland), on compositors
> with wlr layer-shell (Sway, Hyprland, KDE Plasma, river, labwc, ...) and
> on macOS.

## Install

On x86_64 Linux (any distro with glibc 2.35 or newer) and on Apple silicon
Macs (macOS 11 or newer), no root needed:

```sh
curl -fsSL https://raw.githubusercontent.com/dungz3us/asciiwall/stable/install.sh | sh
```

This downloads the latest release, checks its SHA-256 and runs
`asciiwall install`, which copies `asciiwall`, `asciiwall-tui` and
`asciiwall-gui` to `~/.local/bin`, adds the app to the menu, and sets the
wallpaper up for your desktop: the GNOME extension on GNOME (log out and in
once after the first install), a login entry on KDE Plasma, a launchd agent
on macOS, and the line to add to your config on Sway, Hyprland and other
layer-shell compositors. On macOS the app goes to `~/Applications`.
Converting videos needs `ffmpeg` (`sudo apt install ffmpeg`,
`brew install ffmpeg`).

```sh
asciiwall update            # install a newer release (--check only looks, --beta for beta builds)
asciiwall uninstall         # remove it again (--purge also deletes settings and wallpapers)
```

From a downloaded tarball, run `./asciiwall install` inside it; from a
build, `target/release/asciiwall install`.

## Usage

### As a wallpaper (GNOME)

```sh
asciiwall gnome install        # done by `asciiwall install`; then log out and back in
asciiwall set clip.mp4         # converts and shows it (images and .asc files work too)
asciiwall unset
```

The GNOME Shell extension (GNOME 47–50) starts `asciiwall daemon`, which
draws one borderless window per monitor; the extension pins those windows
below everything else (under the desktop icons, hidden from the overview and
Alt+Tab). Changing the wallpaper or the monitor layout restarts the daemon.

GNOME's lock screen shows the desktop background picture (blurred), not
windows, so the daemon also renders one still of the wallpaper to
`~/.local/share/asciiwall/lockscreen-*.png` and sets it as the GNOME
background (`org.gnome.desktop.background picture-uri`, light and dark). It
replaces whatever picture was set before; `asciiwall gnome lock-screen off`
stops that (then pick a picture in Settings > Appearance).

### As a wallpaper (Sway, Hyprland, KDE Plasma, ...)

Start the daemon from your compositor's autostart; it puts a background
layer on every output and follows outputs as they come and go:

```sh
exec asciiwall daemon          # e.g. in ~/.config/sway/config
asciiwall set clip.mp4         # the daemon picks it up within 2 seconds
```

It restarts itself whenever the config file changes, and waits if no
wallpaper is set yet.

### As a wallpaper (macOS)

```sh
asciiwall install              # starts the wallpaper now and at every login
asciiwall set clip.mp4         # the daemon picks it up within a second or two
```

`asciiwall install` registers a launchd agent that runs `asciiwall daemon`,
which puts one window per screen at the desktop level: above the system
wallpaper, below the desktop icons, on every Space. It restarts itself when
the config file or the screen layout changes, and logs to
`~/Library/Logs/asciiwall.log`. Your system wallpaper is left alone, so the
lock screen keeps showing that. Quit other live-wallpaper apps: they draw at
the same level and may cover asciiwall. `asciiwall uninstall` removes the
agent and the app.

### A different wallpaper per screen

```sh
asciiwall screens                        # number, name, size and wallpaper of each screen
asciiwall set portrait.mp4 --screen 2    # only there; a name works too (-s DP-1)
asciiwall unset --screen 2               # nothing on that screen
asciiwall set clip.mp4                   # the same on all screens again
```

A screen keeps its wallpaper when it is unplugged and comes back. Screens
that show the same file share one decoder.

### A playlist

```sh
asciiwall playlist add a.mp4 b.jpg c.asc   # converts what needs it
asciiwall playlist every 15                # minutes each one stays (default 30)
asciiwall playlist shuffle on              # random order, never the same twice in a row
asciiwall playlist                         # the list; * marks the one on now
asciiwall playlist remove 2                # by number or name
asciiwall playlist clear                   # back to the wallpaper from `asciiwall set`
```

While the playlist has files, they take turns on every screen that has no
wallpaper of its own (`--screen`). The old picture dissolves cell by cell and
the new one appears the same way. The order follows the clock, so restarting
or logging in again carries on where it was. On GNOME the lock screen picture
follows along. The desktop app and the terminal UI edit the playlist too.

### Desktop app and terminal UI

`asciiwall-gui` is a desktop app: pick a wallpaper from the library strip
(double-click or Enter sets it, the arrow keys browse), and tune the style and
auto-pause on the right (saved as you go). To add a video or picture, click
"Add", drop it on the window, or copy its path and paste it there. The
preview is drawn by the wallpaper renderer itself, so it shows the effects
too; hover it to try the mouse glow. With more than one screen, a small map
of them sits next to the button: click a screen to set a wallpaper only there
(the preview takes its shape), click it again for all of them. "Add to
playlist" under Playlist puts the selected wallpaper in turns (numbered in the
library), with how often they change and whether to shuffle. "Letter size"
applies to files you add from then on; "Convert again" remakes the selected
wallpaper in that size from its original, and asks where that is if it does
not know. While you move the slider,
the preview shows one frame in that size.

`asciiwall-tui` does the same in a terminal: browse your wallpapers with a
live preview, set one with Enter, tune the style with the arrow keys, and
press `c` to convert a new video or image, `p` to put the selected one in the
playlist or take it out. "letter size", the last row under Style, is for
conversions; `a` converts the selected wallpaper again in that size. It always
sets all screens.

### Style

How cells are drawn is applied at render time, so changing it needs no
re-conversion and takes effect immediately:

```sh
asciiwall style --background 0.3   # fill behind letters, fraction of their color (0 = black)
asciiwall style --fade 0.5         # dark letters fade into that fill
asciiwall style --bold-above 0.4   # bold letters for cells at least this bright (--no-bold to disable)
asciiwall style --plain            # black background, regular letters, no effects
asciiwall style --reset            # back to the defaults
```

Effects (all off by default; `--no-effects` turns them all off):

```sh
asciiwall style --flicker 0.3      # cells dim at random
asciiwall style --ripple 0.2       # waves run out from the center
asciiwall style --glitch 0.3       # rows jump sideways now and then
asciiwall style --reveal 3         # type the picture in over 3 s at start
asciiwall style --mouse 10         # letters glow and scramble around the pointer
asciiwall style --rain 0.8         # columns of letters fall; the picture shows in their trails
asciiwall style --audio 0.7        # the picture pulses with the sound playing (Linux)
asciiwall style --clock 0.25       # a clock in big letters, a quarter of the screen high
```

`--audio` listens to what the computer plays through `pw-record` (PipeWire)
or `parec` (PulseAudio); it redraws only while there is sound. The clock
redraws once a minute (`--clock 0` hides it).

Flicker, ripple, glitch and rain redraw continuously, even on a still image (about
30 fps), so they cost more than a plain still. The mouse effect only sees the
pointer where the wallpaper is not covered: on GNOME with desktop icons
enabled, the icons window sits on top and takes the pointer. On macOS the
glow follows the pointer everywhere, also behind windows.

The same flags work on `preview` and `snapshot` for a one-off try;
`snapshot --at 2 --pointer 600,300` renders the effects as they look 2 s in
with the mouse at that spot.

### Auto-pause

The wallpaper stops animating (and keeps its current frame, using no CPU)
while windows cover every monitor, and while the computer runs on battery.
It carries on from the same frame afterwards.

```sh
asciiwall auto-pause                     # show the settings
asciiwall auto-pause --battery off       # keep playing on battery
asciiwall auto-pause --covered off       # keep playing behind windows
```

On GNOME, the extension counts a monitor as covered when one window fills
its whole work area (maximized, fullscreen, or just that big). On Sway and
other layer-shell compositors the daemon notices by itself: the compositor
stops asking a hidden wallpaper for frames (behind opaque windows, or with
the screen off), and after a second without any, it pauses. On macOS a
screen counts as covered when one window fills it (menu bar and Dock aside)
or when windows hide the wallpaper completely. Anything else
can pause the daemon by sending it `SIGUSR1` and resume it with `SIGUSR2`.

Fractional display scales (125%, 150%, ...) are drawn at the exact pixel
size on compositors with `wp_fractional_scale_v1` (Sway, Hyprland, KDE).

### Converting and previewing

```sh
asciiwall convert clip.mp4 -c 200 -t 30   # → clip.asc (200 columns, first 30 s)
asciiwall convert photo.jpg                # stills work too
asciiwall play clip.asc                    # in a truecolor terminal (q to quit)
asciiwall preview clip.asc                 # in a window, rendered like the wallpaper
asciiwall snapshot clip.asc -o frame.png   # first frame as an image (.png, else PPM), no display needed
asciiwall info clip.asc
```

`convert` needs `ffmpeg` and `ffprobe` on your `PATH`. Useful options:
`--cols/--rows`, `--fps`, `--charset`, `--invert`, `--color-bits` (fewer
bits, smaller file). `--charset` takes the glyphs from darkest to brightest
(`" .:-=+*#%@"`) or a named set: `classic` (the default), `detailed` (70
glyphs), `blocks` (`░▒▓█`), `dots` (`·•●`) or `binary` (`10`).

Dark videos, and those in one strong color, are brightened while converting,
judged from a few frames across the whole clip; ones that are bright enough
stay as they are. `--no-auto-brightness` keeps the original colors. Files
converted by older versions have to be converted again to benefit.

## How it works

- **Convert once.** ffmpeg scales each frame down to one pixel per character
  cell. Each pixel becomes a glyph chosen by brightness and keeps its color.
- **The `.asc` format.** Every frame is a grid of `(glyph, r, g, b)` cells,
  XORed with the previous frame and zstd-compressed, so unchanged cells cost
  almost nothing. See `crates/asciiwall-core`.
- **Play cheaply.** Each frame uploads a tiny texture (one texel per cell);
  a single fragment shader draws every glyph from a font atlas rasterized at
  the exact cell size, so text stays crisp. Still images draw once and sleep.
- **Stay off the discrete GPU.** On Linux the daemon first tries Vulkan with
  only integrated drivers, then any driver, then OpenGL.

## Layout

| Crate | Purpose |
|---|---|
| `asciiwall-core` | `.asc` reader/writer |
| `asciiwall-convert` | image/video → `.asc` via the ffmpeg CLI |
| `asciiwall-term` | terminal player |
| `asciiwall-config` | config file, data paths and render style |
| `asciiwall-daemon` | GPU wallpaper renderer (wgpu; winit windows, wlr layer-shell or macOS desktop windows) |
| `asciiwall` | the command-line tool |
| `asciiwall-tui` | terminal UI (separate binary) |
| `asciiwall-gui` | desktop app (separate binary, egui) |
| `gnome-extension/` | GNOME Shell extension, bundled into the binary |

## Roadmap

1. ~~Converter + terminal player~~
2. ~~Wallpaper on Linux: GNOME (via a small Shell extension), wlroots/KDE (layer-shell)~~
3. ~~GPU renderer + effects (flicker, ripple, typing reveal, glitch, mouse interaction)~~
4. ~~Auto-pause (covered by windows, battery), audio~~
5. ~~macOS~~, then Windows
6. ~~Optional front-ends, shipped as separate builds: TUI, GUI~~

## Development

On Linux everything builds inside Docker; you do not need Rust installed.

```sh
./dev cargo build --release     # builds the image on first run
./dev cargo test
./dev                           # shell inside the container
```

The image uses the same Ubuntu release as the main dev machine, so
`target/release/asciiwall` runs directly on the host.

On macOS, install Rust with [rustup](https://rustup.rs) and use `cargo`
directly (`cargo build --release`, `cargo test`): the container cannot build
macOS programs. `./dev` still works there for checking the Linux side; it
builds into `target/linux`.

### CI and releases

GitHub Actions run `cargo fmt --check`, clippy (warnings are errors) and the
tests on every push and pull request, in the same Docker image as `./dev`,
and clippy and the tests natively on macOS.
Builds come from two branches:

| Branch   | On push                                                                 |
|----------|-------------------------------------------------------------------------|
| `master` | checks only                                                             |
| `beta`   | checks, then replaces the `latest-beta` pre-release with a fresh build  |
| `stable` | checks, then publishes release `v<version>` from `Cargo.toml`; fails if that version exists |

Typical flow: merge `master` into `beta` to try a build, then `beta` into
`stable` after bumping `[workspace.package] version`. Release binaries
(`asciiwall`, `asciiwall-tui`, `asciiwall-gui`) for x86_64 Linux are built in
Ubuntu 22.04 and run on any distro with glibc 2.35 or newer; those for Apple
silicon Macs run on macOS 11 or newer. They are not notarized: if you
download the macOS tarball with a browser, run
`xattr -dr com.apple.quarantine` on the unpacked folder first (`install.sh`
does not need this).

## License

The bundled fonts have their own permissive licenses: DejaVu Sans Mono
(wallpapers), see `crates/asciiwall-daemon/assets/LICENSE-DejaVu.txt`, and
Inter (the desktop app), see `crates/asciiwall-gui/assets/LICENSE-Inter.txt`.

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or
[MIT](LICENSE-MIT), at your option. Contributions are dual-licensed the same
way unless stated otherwise.
