use std::io::Write;
use std::path::PathBuf;
use std::time::Instant;

use anyhow::Result;
use asciiwall_convert::Options;
use asciiwall_core::{DEFAULT_CHARSET, Reader};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "asciiwall",
    version,
    about = "Ultra-light animated ASCII wallpapers"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Convert an image or video into an .asc file
    Convert {
        input: PathBuf,
        /// Output file [default: <input>.asc]
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Width in characters
        #[arg(short, long, default_value_t = 160)]
        cols: u16,
        /// Height in characters [default: from the source aspect ratio]
        #[arg(short, long)]
        rows: Option<u16>,
        /// Frame rate [default: the source's, at most --max-fps]
        #[arg(long)]
        fps: Option<f64>,
        #[arg(long, default_value_t = 30.0)]
        max_fps: f64,
        /// Glyphs from darkest to brightest
        #[arg(long, default_value = DEFAULT_CHARSET)]
        charset: String,
        /// Bright glyphs for dark pixels (light backgrounds)
        #[arg(long)]
        invert: bool,
        /// Bits per color channel, 1-8 (fewer = smaller file)
        #[arg(long, default_value_t = 6)]
        color_bits: u8,
        /// Width/height of one character cell
        #[arg(long, default_value_t = 0.5)]
        cell_aspect: f64,
        /// Only convert the first N seconds
        #[arg(short = 't', long)]
        max_seconds: Option<f64>,
        /// zstd compression level, 1-22
        #[arg(long, default_value_t = 12)]
        level: i32,
    },
    /// Play an .asc file in the terminal (q or Esc to quit)
    Play {
        file: PathBuf,
        /// Stop at the end instead of looping
        #[arg(long)]
        once: bool,
        /// Override the frame rate
        #[arg(long)]
        fps: Option<f64>,
    },
    /// Show information about an .asc file
    Info { file: PathBuf },
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Convert {
            input,
            output,
            cols,
            rows,
            fps,
            max_fps,
            charset,
            invert,
            color_bits,
            cell_aspect,
            max_seconds,
            level,
        } => {
            let output = output.unwrap_or_else(|| {
                PathBuf::from(input.file_name().unwrap_or_default()).with_extension("asc")
            });
            let opts = Options {
                cols,
                rows,
                fps,
                max_fps,
                charset,
                cell_aspect,
                color_bits,
                invert,
                max_seconds,
                level,
            };
            let started = Instant::now();
            let header = asciiwall_convert::convert(&input, &output, &opts, |n| {
                if n % 10 == 0 {
                    eprint!("\rconverting… {n} frames");
                    let _ = std::io::stderr().flush();
                }
            })?;
            let size = std::fs::metadata(&output)?.len();
            eprintln!(
                "\r{} → {}  {}x{}, {} frame(s) @ {:.2} fps, {} in {:.1}s",
                input.display(),
                output.display(),
                header.cols,
                header.rows,
                header.frame_count,
                header.fps(),
                human_size(size),
                started.elapsed().as_secs_f64(),
            );
        }
        Command::Play { file, once, fps } => {
            let opts = asciiwall_term::PlayOptions {
                looping: !once,
                fps,
            };
            asciiwall_term::play(&file, &opts)?;
        }
        Command::Info { file } => {
            let reader = Reader::open(&file)?;
            let h = reader.header();
            let size = std::fs::metadata(&file)?.len();
            println!("file:     {}", file.display());
            println!("grid:     {} x {} cells", h.cols, h.rows);
            println!("frames:   {}", h.frame_count);
            println!("fps:      {:.3}", h.fps());
            println!("duration: {:.2}s", h.frame_count as f64 / h.fps());
            println!("charset:  {:?}", h.charset);
            println!(
                "size:     {} ({} per frame)",
                human_size(size),
                human_size(size / h.frame_count.max(1) as u64)
            );
        }
    }
    Ok(())
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut v = bytes as f64;
    let mut unit = 0;
    while v >= 1024.0 && unit < UNITS.len() - 1 {
        v /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[unit])
    }
}
