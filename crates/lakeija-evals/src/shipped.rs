//! The adapters that ship inside the program. Each is a directory of
//! `agent.json`, `locate`, `run` and `usage` under `agents/`, embedded here
//! and written to a temporary directory at the start of a run that selects
//! it, so the program works from any directory.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crate::agent::Adapter;

/// A file of a shipped adapter: its name, its text, and whether it runs.
type File = (&'static str, &'static str, bool);

/// A shipped adapter: its name (as `--arm` says it) and its files.
pub struct Shipped {
    pub name: &'static str,
    files: &'static [File],
}

/// Every shipped adapter.
pub const ALL: &[Shipped] = &[Shipped {
    name: "pi",
    files: &[
        ("agent.json", include_str!("../agents/pi/agent.json"), false),
        ("locate", include_str!("../agents/pi/locate"), true),
        ("run", include_str!("../agents/pi/run"), true),
        ("usage", include_str!("../agents/pi/usage"), true),
    ],
}];

/// The shipped adapter called `name`.
pub fn find(name: &str) -> Option<&'static Shipped> {
    ALL.iter().find(|shipped| shipped.name == name)
}

impl Shipped {
    /// Write the adapter into `dir`, which must exist and be empty, and load
    /// it from there.
    pub fn write(&self, dir: &Path) -> Result<Adapter, String> {
        let bad = |error: std::io::Error| {
            format!(
                "cannot write the shipped `{}` adapter into {}: {error}",
                self.name,
                dir.display()
            )
        };
        for (name, text, executable) in self.files {
            // Created with its mode and written in one call, then closed, so
            // that a spawn of it does not meet ETXTBSY.
            let mode = if *executable { 0o755 } else { 0o644 };
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(mode)
                .open(dir.join(name))
                .map_err(bad)?;
            file.write_all(text.as_bytes()).map_err(bad)?;
        }
        Adapter::load(dir)
    }
}
