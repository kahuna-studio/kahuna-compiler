//! Applies the patch file whenever it is saved, for editing a patch in a text editor while it plays.

use std::fs;
use std::path::{Path, PathBuf};

use kahuna_core::io_nodes::IoNodeFactory;
use kahuna_runtime::RunningInstrument;

use crate::session::Session;

/// Plays until the user quits, with the keys of the standalone instrument, and applies every saved
/// version of `patch_file`.
pub(crate) fn follow<F: IoNodeFactory>(patch_file: &Path, instrument: &RunningInstrument, session: &mut Session<F>) {
    eprintln!("[Live] Watching {}", patch_file.display());
    let mut file = WatchedFile::new(patch_file);
    let first = file.read().map(|patch| report(session.apply_text(&patch)));
    if let Some(message) = first {
        eprintln!("{message}");
    }
    kahuna_runtime::run_until_quit(instrument, || file.changed().map(|patch| report(session.apply_text(&patch))));
}

fn report(result: eyre::Result<()>) -> String {
    match result {
        Ok(()) => "[Live] Patch applied".to_string(),
        Err(error) => format!("[Live] Patch rejected, the last one keeps playing: {error:#}"),
    }
}

/// A file that is looked at from time to time.
struct WatchedFile {
    path: PathBuf,
    /// The contents handed out last.
    delivered: Option<String>,
    /// The contents seen at the last look.
    seen: Option<String>,
}

impl WatchedFile {
    fn new(path: &Path) -> Self {
        Self { path: path.to_path_buf(), delivered: None, seen: None }
    }

    /// The contents now, which count as delivered.
    fn read(&mut self) -> Option<String> {
        self.seen = fs::read_to_string(&self.path).ok();
        self.delivered = self.seen.clone();
        self.delivered.clone()
    }

    /// New contents that have stayed the same for two looks, so that a file that is just being written is
    /// not taken for the patch. A file that is missing for a moment, as editors that replace it cause,
    /// is no change.
    fn changed(&mut self) -> Option<String> {
        let current = fs::read_to_string(&self.path).ok()?;
        let settled = self.seen.as_ref() == Some(&current);
        self.seen = Some(current);
        if !settled || self.seen == self.delivered {
            return None;
        }
        self.delivered = self.seen.clone();
        self.delivered.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_file(name: &str, contents: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("kahuna-live-{name}-{}", std::process::id()));
        fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn a_change_is_delivered_once_after_it_has_settled() {
        let path = scratch_file("settled", "one");
        let mut file = WatchedFile::new(&path);
        assert_eq!(file.read().as_deref(), Some("one"));

        fs::write(&path, "two").unwrap();

        assert_eq!(file.changed(), None);
        assert_eq!(file.changed().as_deref(), Some("two"));
        assert_eq!(file.changed(), None);
    }

    #[test]
    fn a_missing_file_is_no_change() {
        let path = scratch_file("missing", "one");
        let mut file = WatchedFile::new(&path);
        file.read();

        fs::remove_file(&path).unwrap();
        assert_eq!(file.changed(), None);

        fs::write(&path, "one").unwrap();
        assert_eq!(file.changed(), None);
    }
}
