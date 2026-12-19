//! Plays `.asc` files in a truecolor terminal.
//!
//! The grid is fitted into the terminal keeping its aspect ratio, and only
//! cells that changed since the last frame are redrawn.

use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::Result;
use asciiwall_core::{CELL_BYTES, Cell, Header, Reader};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use crossterm::{cursor, execute, terminal};

#[derive(Clone, Debug)]
pub struct PlayOptions {
    /// Start over at the end instead of stopping.
    pub looping: bool,
    /// Play at this frame rate instead of the file's.
    pub fps: Option<f64>,
}

impl Default for PlayOptions {
    fn default() -> Self {
        PlayOptions {
            looping: true,
            fps: None,
        }
    }
}

/// Restores the terminal even if playback fails.
struct TermGuard;

impl TermGuard {
    fn enter() -> Result<Self> {
        terminal::enable_raw_mode()?;
        execute!(io::stdout(), terminal::EnterAlternateScreen, cursor::Hide)?;
        Ok(TermGuard)
    }
}

impl Drop for TermGuard {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), cursor::Show, terminal::LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

/// What the terminal currently shows; used to redraw only changed cells.
struct Screen {
    width: u16,
    height: u16,
    shown: Vec<Option<(char, u8, u8, u8)>>,
    out: String,
}

impl Screen {
    fn new() -> Result<Self> {
        let (width, height) = terminal::size()?;
        Ok(Screen {
            width,
            height,
            shown: Vec::new(),
            out: String::new(),
        })
    }

    /// Picks up a new terminal size; the next draw repaints everything.
    fn resize(&mut self) -> Result<()> {
        (self.width, self.height) = terminal::size()?;
        self.shown.clear();
        Ok(())
    }

    fn draw(&mut self, header: &Header, glyphs: &[char], frame: &[u8]) -> Result<()> {
        let (tw, th) = (self.width as usize, self.height as usize);
        let (cols, rows) = (header.cols as usize, header.rows as usize);
        if tw == 0 || th == 0 {
            return Ok(());
        }

        self.out.clear();
        if self.shown.len() != tw * th {
            self.shown = vec![None; tw * th];
            self.out.push_str("\x1b[0m\x1b[2J");
        }

        // Fit the grid inside the terminal, centered, keeping its shape.
        let scale = (tw as f64 / cols as f64).min(th as f64 / rows as f64);
        let ow = ((cols as f64 * scale).round() as usize).clamp(1, tw);
        let oh = ((rows as f64 * scale).round() as usize).clamp(1, th);
        let (ox, oy) = ((tw - ow) / 2, (th - oh) / 2);

        let mut cursor_at: Option<(usize, usize)> = None;
        let mut color: Option<(u8, u8, u8)> = None;
        for y in 0..oh {
            let sy = y * rows / oh;
            for x in 0..ow {
                let sx = x * cols / ow;
                let at = (sy * cols + sx) * CELL_BYTES;
                let cell = Cell::from_bytes(&frame[at..at + CELL_BYTES]);
                let ch = glyphs.get(cell.glyph as usize).copied().unwrap_or(' ');
                let want = (ch, cell.r, cell.g, cell.b);

                let (px, py) = (ox + x, oy + y);
                let slot = &mut self.shown[py * tw + px];
                if *slot == Some(want) {
                    continue;
                }
                *slot = Some(want);

                if cursor_at != Some((px, py)) {
                    let _ = write!(self.out, "\x1b[{};{}H", py + 1, px + 1);
                }
                if ch != ' ' && color != Some((cell.r, cell.g, cell.b)) {
                    let _ = write!(self.out, "\x1b[38;2;{};{};{}m", cell.r, cell.g, cell.b);
                    color = Some((cell.r, cell.g, cell.b));
                }
                self.out.push(ch);
                cursor_at = Some((px + 1, py));
            }
        }

        if !self.out.is_empty() {
            let mut stdout = io::stdout().lock();
            stdout.write_all(self.out.as_bytes())?;
            stdout.flush()?;
        }
        Ok(())
    }
}

enum Input {
    Quit,
    Resize,
    None,
}

fn wait_input(timeout: Duration) -> Result<Input> {
    if !event::poll(timeout)? {
        return Ok(Input::None);
    }
    Ok(match event::read()? {
        Event::Key(KeyEvent {
            code: KeyCode::Char('q') | KeyCode::Esc,
            ..
        }) => Input::Quit,
        Event::Key(KeyEvent {
            code: KeyCode::Char('c'),
            modifiers,
            ..
        }) if modifiers.contains(KeyModifiers::CONTROL) => Input::Quit,
        Event::Resize(..) => Input::Resize,
        _ => Input::None,
    })
}

/// Plays `path` until it ends (without looping) or the user presses q / Esc.
pub fn play(path: &Path, opts: &PlayOptions) -> Result<()> {
    let mut reader = Reader::open(path)?;
    let header = reader.header().clone();
    let glyphs = header.glyphs();
    let fps = opts.fps.unwrap_or_else(|| header.fps()).max(0.1);
    let frame_time = Duration::from_secs_f64(1.0 / fps);

    let _guard = TermGuard::enter()?;
    let mut screen = Screen::new()?;

    // A still image: draw once, redraw on resize, wait for quit.
    if header.frame_count <= 1 {
        let frame = reader.next_frame()?.map(<[u8]>::to_vec).unwrap_or_default();
        if frame.is_empty() {
            return Ok(());
        }
        screen.draw(&header, &glyphs, &frame)?;
        loop {
            match wait_input(Duration::from_secs(3600))? {
                Input::Quit => return Ok(()),
                Input::Resize => {
                    screen.resize()?;
                    screen.draw(&header, &glyphs, &frame)?;
                }
                Input::None => {}
            }
        }
    }

    let mut start = Instant::now();
    loop {
        let index = reader.position();
        let Some(frame) = reader.next_frame()? else {
            if !opts.looping {
                return Ok(());
            }
            reader.rewind()?;
            start = Instant::now();
            continue;
        };

        // Drop frames when we fall behind, rather than playing slow.
        let due = start + frame_time * (index + 1);
        if Instant::now() <= due || index + 1 == header.frame_count {
            screen.draw(&header, &glyphs, frame)?;
        }

        loop {
            let left = due.saturating_duration_since(Instant::now());
            match wait_input(left)? {
                Input::Quit => return Ok(()),
                Input::Resize => {
                    screen.resize()?;
                    // `frame` was borrowed from the reader above; the next
                    // frame repaints the whole screen anyway.
                }
                Input::None => {}
            }
            if left.is_zero() || Instant::now() >= due {
                break;
            }
        }
    }
}
