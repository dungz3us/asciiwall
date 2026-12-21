# asciiwall

Ultra-light animated ASCII wallpapers. Feed it an image or a video; it turns
every frame into colored characters once, then plays them back for almost no
CPU.

> Status: early. Works as a wallpaper on GNOME (Wayland) and on compositors
> with wlr layer-shell (Sway, Hyprland, KDE Plasma, river, labwc, ...).

## Install

On x86_64 Linux (any distro with glibc 2.35 or newer), no root needed:

```sh
curl -fsSL https://raw.githubusercontent.com/dungz3us/asciiwall/stable/install.sh | sh
```

This downloads the latest release, checks its SHA-256 and runs
`asciiwall install`, which copies `asciiwall`, `asciiwall-tui` and
`asciiwall-gui` to `~/.local/bin`, adds the app to the menu, and sets the
wallpaper up for your desktop: the GNOME extension on GNOME (log out and in
once after the first install), a login entry on KDE Plasma, and the line to
add to your config on Sway, Hyprland and other layer-shell compositors.
Converting videos needs `ffmpeg` (`sudo apt install ffmpeg`).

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

### Desktop app and terminal UI

`asciiwall-gui` is a desktop app: pick a wallpaper (double-click sets it),
tune the style and auto-pause with sliders and checkboxes (saved as you
go), and drop a video or image on the window to convert it. Its preview is
drawn by the wallpaper renderer itself, so it shows the effects too; hover
it to try the mouse glow.

`asciiwall-tui` does the same in a terminal: browse your wallpapers with a
live preview, set one with Enter, tune the style with the arrow keys, and
press `c` to convert a new video or image.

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
```

Flicker, ripple and glitch redraw continuously, even on a still image (about
30 fps), so they cost more than a plain still. The mouse effect only sees the
pointer where the wallpaper is not covered: on GNOME with desktop icons
enabled, the icons window sits on top and takes the pointer.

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
the screen off), and after a second without any, it pauses. Anything else
can pause the daemon by sending it `SIGUSR1` and resume it with `SIGUSR2`.

Fractional display scales (125%, 150%, ...) are drawn at the exact pixel
size on compositors with `wp_fractional_scale_v1` (Sway, Hyprland, KDE).

### Converting and previewing

```sh
asciiwall convert clip.mp4 -c 200 -t 30   # → clip.asc (200 columns, first 30 s)
asciiwall convert photo.jpg                # stills work too
asciiwall play clip.asc                    # in a truecolor terminal (q to quit)
asciiwall preview clip.asc                 # in a window, rendered like the wallpaper
asciiwall snapshot clip.asc -o frame.ppm   # first frame as an image, no display needed
asciiwall info clip.asc
```

`convert` needs `ffmpeg` and `ffprobe` on your `PATH`. Useful options:
`--cols/--rows`, `--fps`, `--charset " .:-=+*#%@"`, `--invert`,
`--color-bits` (fewer bits, smaller file).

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
| `asciiwall-daemon` | GPU wallpaper renderer (wgpu; winit windows or wlr layer-shell) |
| `asciiwall` | the command-line tool |
| `asciiwall-tui` | terminal UI (separate binary) |
| `asciiwall-gui` | desktop app (separate binary, egui) |
| `gnome-extension/` | GNOME Shell extension, bundled into the binary |

## Roadmap

1. ~~Converter + terminal player~~
2. ~~Wallpaper on Linux: GNOME (via a small Shell extension), wlroots/KDE (layer-shell)~~
3. ~~GPU renderer + effects (flicker, ripple, typing reveal, glitch, mouse interaction)~~
4. ~~Auto-pause (covered by windows, battery)~~, audio
5. Windows, then macOS
6. ~~Optional front-ends, shipped as separate builds: TUI, GUI~~

## Development

Everything builds inside Docker; you do not need Rust installed.

```sh
./dev cargo build --release     # builds the image on first run
./dev cargo test
./dev                           # shell inside the container
```

The image uses the same Ubuntu release as the main dev machine, so
`target/release/asciiwall` runs directly on the host.

### CI and releases

GitHub Actions run `cargo fmt --check`, clippy (warnings are errors) and the
tests on every push and pull request, in the same Docker image as `./dev`.
Builds come from two branches:

| Branch   | On push                                                                 |
|----------|-------------------------------------------------------------------------|
| `master` | checks only                                                             |
| `beta`   | checks, then replaces the `latest-beta` pre-release with a fresh build  |
| `stable` | checks, then publishes release `v<version>` from `Cargo.toml`; fails if that version exists |

Typical flow: merge `master` into `beta` to try a build, then `beta` into
`stable` after bumping `[workspace.package] version`. Release binaries
(`asciiwall`, `asciiwall-tui`, `asciiwall-gui`, x86_64 Linux) are built in Ubuntu 22.04 and
run on any distro with glibc 2.35 or newer.

## License

The bundled DejaVu Sans Mono fonts (regular and bold) have their own
permissive license, see
`crates/asciiwall-daemon/assets/LICENSE-DejaVu.txt`.

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or
[MIT](LICENSE-MIT), at your option. Contributions are dual-licensed the same
way unless stated otherwise.
