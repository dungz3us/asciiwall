# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

asciiwall turns images/videos into animated colored-ASCII wallpapers. Conversion happens once (to an `.asc` file); playback is meant to cost almost no CPU. A wallpaper on GNOME (via a Shell extension) and on wlr layer-shell compositors (Sway, Hyprland, KDE, ...); a terminal player, a TUI (`asciiwall-tui`) and a preview window work anywhere.

## Commands

Everything runs inside a Docker dev container via `./dev` (Rust is not installed on the host). On the main dev machine Docker is Docker Desktop: start it with `systemctl --user start docker-desktop` and run `./dev` with `DOCKER_CONTEXT=desktop-linux` (the default context's `/var/run/docker.sock` does not exist). The image is Ubuntu 26.04, same as the host, so `target/release/asciiwall` runs directly on the host. `CARGO_HOME` is the repo-local `.cargo-home/`.

```sh
./dev cargo build --release
./dev cargo test                                   # whole workspace
./dev cargo test -p asciiwall-core                 # one crate (package names: asciiwall-core, -config, -convert, -term, -daemon, -tui, -gui, and `asciiwall` for the CLI)
./dev cargo test -p asciiwall-daemon shader_compiles   # one test by name
./dev cargo clippy --workspace --all-targets
./dev cargo fmt
./dev                                              # interactive shell in the container
```

Manual checks without a display: `target/release/asciiwall snapshot file.asc -o out.ppm` renders off-screen through the real GPU pipeline; `--at SECONDS` and `--pointer X,Y` freeze the effects clock and fake the mouse, and the style flags (`--ripple 1`, ...) override the config. The dev machine runs GNOME, which has no layer-shell: test the layer backend in a throwaway container running headless Sway (`apt-get install sway grim mesa-vulkan-drivers`; `WLR_BACKENDS=headless WLR_RENDERER=pixman sway`, then `asciiwall daemon` and `grim`). Docker Desktop only mounts paths under `$HOME`, so put test output under `target/`, not `/tmp`. `convert` needs `ffmpeg`/`ffprobe` (present in the container). Sample inputs live in `samples/` (gitignored).

CI (`.github/workflows/ci.yml`) runs `fmt --check`, `clippy -- -D warnings` and the tests through `./dev`, so keep clippy warning-free. `release.yml` builds on pushes to `beta` (rolling pre-release tagged `latest-beta`; never name a tag like a branch) and `stable` (release `v<workspace version>`, refuses an existing version) inside `ubuntu:22.04` for glibc compatibility — keep build dependencies in sync with `docker/Dockerfile`.

## Architecture

Cargo workspace (edition 2024, resolver 3); shared dependency versions go in the root `[workspace.dependencies]`.

- **`asciiwall-core`** — the `.asc` format (layout documented at the top of `lib.rs`). A frame is `cols*rows` cells of 4 bytes `(glyph index, r, g, b)`, XORed with the previous frame, all in one zstd stream. `frame_count` is patched into the header by `Writer::finish`. `Reader` only goes forward; looping = `rewind()` (re-seeks to payload start). Bump `VERSION` on any layout change — readers reject other versions.
- **`asciiwall-convert`** — shells out to the `ffmpeg`/`ffprobe` CLIs (no video library linked); ffmpeg scales to one pixel per cell, then each pixel maps to a glyph by brightness via a LUT.
- **`asciiwall-term`** — crossterm truecolor player, redraws only changed cells.
- **`asciiwall-config`** — `config.toml` (`wallpaper`, `fps`, a `[style]` table whose unset fields fall back to `Style::default()`; written atomically via temp file + rename), the XDG data dir where converted files go, and `Style` itself. Separate crate so the TUI can use it without linking wgpu.
- **`asciiwall-daemon`** — wgpu renderer with two windowing backends sharing `Gpu` and `player::Player` (the video clock + effects clock; decides when the next redraw is due): `windowed.rs` (winit; preview window and the GNOME per-monitor windows) and `layer.rs` (Linux only; smithay-client-toolkit, one `Layer::Background` surface per output, wgpu surfaces created from raw Wayland handles — field order in `Surf`/`State` keeps wgpu surfaces dropping before their `wl_surface` and the connection). `Mode` picks the backend: `daemon` with `--monitor` flags → windowed, without → layer. In layer mode the daemon polls the config mtime every 2 s and re-`exec`s itself (via argv[0]) on change. One shared `Gpu` (device, one cells texture with one texel per cell) and one `View` per window/monitor. `shader.wgsl` draws a fullscreen triangle; each pixel looks up its cell, then the glyph's pixel in a font atlas (`atlas.rs`, bundled DejaVu Sans Mono regular + bold) rasterized at the *exact* integer cell size — rebuilt when cell size changes, sampled 1:1 with no filtering. The atlas holds the charset once per font (slot `font * charset_len + glyph`). `Style` (background tint, fade, bold threshold, and the effects flicker/ripple/glitch/reveal/mouse) is applied in the shader from each cell's color, the clock and the pointer — nothing about it is stored in `.asc` files. The uniform layout (`grid`, `place`, `style`, `fx`, `live` vec4s; `live` = time + mouse, rewritten by `Gpu::draw` at `LIVE_OFFSET`) is built by hand in `View::new` and must match `Params` in the shader. Flicker/ripple/glitch make even still images redraw at 30 fps (`Style::animates`). `Layout::cover` scales/crops like a "cover" wallpaper. Backend fallback order (`Attempt`): Vulkan with NVIDIA/lavapipe drivers hidden via `VK_LOADER_DRIVERS_DISABLE` (stay on the iGPU) → any native backend → OpenGL. Still images draw once and then wait; animations use a wall-clock timeline that skips frames when late.
- **`asciiwall` (crates/asciiwall-cli)** — clap CLI tying it together; `StyleArgs` is shared by `style`, `preview` and `snapshot`. `gnome.rs` installs the extension. In GNOME mode (`daemon --monitor ...`) a background thread (`lockscreen.rs`) renders one still to `<data dir>/lockscreen-<hash>.png` and sets it as `org.gnome.desktop.background` via `gsettings`, because GNOME's lock screen draws that picture, never our windows; the hash covers file, mtime, style and size, so a new name forces GNOME to reload and old files are deleted.
- **`asciiwall-tui`** — separate ratatui binary (crossterm 0.29 backend only). It only edits the config and converts into the data dir, like the CLI; style edits are saved 400 ms after the last key. Its preview reproduces tint/fade/bold with terminal colors but not the animated effects.
- **`asciiwall-gui`** — separate eframe/egui binary, same role as the TUI (edits the config, converts into the data dir, 400 ms save debounce). The UI uses eframe's **glow** backend on purpose: egui-wgpu is on a different wgpu major than the renderer, and two wgpus would double the binary. Its preview is `asciiwall_daemon::offscreen::Offscreen` — the real renderer and `Player` drawing into a texture that is read back each frame and uploaded to egui, so effects and the mouse glow match the desktop. egui's bundled fonts lack most symbols (●, ↺, ⟳ render as boxes): use plain text in labels.
- **`gnome-extension/`** — GNOME Shell extension (GNOME 47–50), embedded into the binary with `include_str!` and written out by `asciiwall gnome install` (which also injects the binary's absolute path into `metadata.json` as `asciiwall-binary`).

### Cross-component contracts (easy to break)

- The extension launches `asciiwall daemon --monitor INDEX:WxH ...` as a privileged Wayland client, identifies its windows by title `asciiwall@<monitor index>` (`TITLE_PREFIX` is duplicated in `daemon/src/lib.rs` and `extension.js`), then pins them as `DESKTOP`-type windows below everything and sizes them to the monitor. The daemon never positions windows itself.
- Every front-end (CLI, TUI) only writes `config.toml`; whatever runs the daemon restarts it on change — the GNOME extension watches the file (and monitor changes), the layer-mode daemon re-execs itself. That is how `set`/`unset`/`style` take effect.
- Auto-pause: the daemon installs `SIGUSR1` (covered) / `SIGUSR2` (visible) handlers in `pause::watch` before opening any window, and the extension only signals once the daemon's windows exist — an unhandled `SIGUSR1` would kill it. The extension sends the raw "covered" state; the daemon applies the `[pause]` config. In layer mode the daemon detects "covered" itself: each present requests a `wl_surface.frame`, a surface is not drawn again until it fires, and when every surface has waited `COVERED_AFTER` it calls `pause::Handle::set_covered`. Layer surfaces use `wp_fractional_scale_v1` + `wp_viewporter` when both exist (buffer at physical size, viewport = logical size, `Surf::scale120`), else integer `set_buffer_scale`. Paused = `Player::set_paused`, which freezes both clocks so resuming continues from the same frame.
- GNOME mode: daemon exit code 0 means "nothing to show" (no wallpaper set); the extension does not restart it. Layer mode has no supervisor, so with no wallpaper it waits for one instead of exiting. Non-zero exits are restarted, giving up after 5 crashes within 60 s.
- Changes to `extension.js` only reach the desktop after rebuilding and re-running `asciiwall gnome install` (and, for a first install, logging out/in).
- Cells are assumed twice as tall as wide: the converter's default `--cell-aspect 0.5` and `Layout::cover` (`cell_h = 2 * cell_w`) must agree.
- Colors in `.asc` are already sRGB-encoded; the daemon picks a non-sRGB surface format so they are written unchanged.
