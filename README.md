# asciiwall

Ultra-light animated ASCII wallpapers. Feed it an image or a video; it turns
every frame into colored characters once, then plays them back for almost no
CPU.

> Status: early. The converter and terminal player work; desktop wallpaper
> backends are next (see the roadmap).

## Usage

```sh
asciiwall convert clip.mp4 -c 200 -t 30   # → clip.asc (200 columns, first 30 s)
asciiwall convert photo.jpg                # stills work too
asciiwall play clip.asc                    # preview in a truecolor terminal (q to quit)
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
- **Play cheaply.** Playback only decompresses and draws. The wallpaper
  renderer will draw glyphs on the GPU from a font atlas, and shaders add the
  effects.

## Layout

| Crate | Purpose |
|---|---|
| `asciiwall-core` | `.asc` reader/writer |
| `asciiwall-convert` | image/video → `.asc` via the ffmpeg CLI |
| `asciiwall-term` | terminal player |
| `asciiwall` | the command-line tool |

## Roadmap

1. ~~Converter + terminal player~~
2. Wallpaper on Linux: GNOME (via a small Shell extension) and wlroots/KDE (layer-shell)
3. GPU renderer + effects (flicker, ripple, typing reveal, glitch, mouse interaction)
4. Auto-pause (fullscreen apps, battery), multi-monitor, audio
5. Windows, then macOS
6. Optional TUI and GUI front-ends, shipped as separate builds

## Development

Everything builds inside Docker; you do not need Rust installed.

```sh
./dev cargo build --release     # builds the image on first run
./dev cargo test
./dev                           # shell inside the container
```

The image uses the same Ubuntu release as the main dev machine, so
`target/release/asciiwall` runs directly on the host.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or
[MIT](LICENSE-MIT), at your option. Contributions are dual-licensed the same
way unless stated otherwise.
