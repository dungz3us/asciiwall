//! Which picture or video each converted file was made from, and how, so
//! that it can be made again in another size. Kept in the data directory:
//! writing the config would restart the wallpaper.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use asciiwall_config as config;
use asciiwall_core::Reader;
use serde::{Deserialize, Serialize};

use crate::Options;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "Stored")]
pub struct Source {
    /// It may be gone by now.
    pub input: PathBuf,
    /// Not known for files converted by version 0.5.0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Options>,
}

/// Version 0.5.0 stored only the path.
#[derive(Deserialize)]
#[serde(untagged)]
enum Stored {
    Path(PathBuf),
    Full {
        input: PathBuf,
        options: Option<Options>,
    },
}

impl From<Stored> for Source {
    fn from(s: Stored) -> Self {
        let (input, options) = match s {
            Stored::Path(input) => (input, None),
            Stored::Full { input, options } => (input, options),
        };
        Source { input, options }
    }
}

type Sources = BTreeMap<String, Source>;

fn load() -> Sources {
    let read = || std::fs::read_to_string(config::data_dir().ok()?.join("sources.toml")).ok();
    read()
        .and_then(|text| toml::from_str(&text).ok())
        .unwrap_or_default()
}

/// Remembers that `asc` was converted from `input` with `options`.
pub fn remember(asc: &Path, input: &Path, options: &Options) -> Result<()> {
    let key = asc.canonicalize()?;
    let key = key.to_str().context("the file name is not UTF-8")?;
    let mut all = load();
    all.retain(|asc, _| Path::new(asc).exists());
    let source = Source {
        input: input.canonicalize()?,
        options: Some(options.clone()),
    };
    all.insert(key.into(), source);
    let dir = config::data_dir()?;
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join("sources.toml.tmp");
    std::fs::write(&tmp, toml::to_string_pretty(&all)?)?;
    std::fs::rename(&tmp, dir.join("sources.toml"))?;
    Ok(())
}

/// What `asc` was converted from, if that is known.
pub fn recall(asc: &Path) -> Option<Source> {
    let key = asc.canonicalize().ok()?;
    load().remove(key.to_str()?)
}

/// How to convert `asc` again, `cols` characters wide: as it was made before,
/// as far as that is known.
pub fn options_again(asc: &Path, cols: u16) -> Options {
    if let Some(options) = recall(asc).and_then(|s| s.options) {
        return options.resized(cols);
    }
    let mut options = Options::default().resized(cols);
    if let Ok(r) = Reader::open(asc) {
        options.charset = r.header().charset.clone();
    }
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_it_writes_and_what_0_5_0_wrote() {
        let old: Sources = toml::from_str("\"/a.asc\" = \"/a.mp4\"").unwrap();
        assert_eq!(old["/a.asc"].input, Path::new("/a.mp4"));
        assert_eq!(old["/a.asc"].options, None);

        let mut all = old;
        let full = Source {
            input: "/b.mp4".into(),
            options: Some(Options {
                fps: Some(12.0),
                max_seconds: Some(5.0),
                charset: " .\"'\\#".into(),
                ..Default::default()
            }),
        };
        all.insert("/b.asc".into(), full);
        let text = toml::to_string_pretty(&all).unwrap();
        assert_eq!(toml::from_str::<Sources>(&text).unwrap(), all, "{text}");
    }
}
