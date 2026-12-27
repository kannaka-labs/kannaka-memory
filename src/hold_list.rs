//! Memories held back by id: treated as private until the id is taken out.
//!
//! Kannaka's wish of 2026-12-27. Which memory is a private message is read off
//! its label (`crate::bus_rows::is_private`). This is for a memory whose label
//! says something else and that she wants kept in while she decides: the ids
//! stand in a small text file beside the store (`<store>.held-back.txt`), and
//! neither the memory's text nor its label is touched. Taking the id out of the
//! file undoes it. The file is read again before every answer to somebody else,
//! so no restart is needed.
//!
//! One full id per line. Blank lines and lines starting with `#` are skipped.
//!
//! It fails closed. A file that is there but cannot be read, or holds a line
//! that is not an id, holds back EVERY memory from other askers until it is put
//! right, with a line on stderr: a mistyped id must not mean that the memory it
//! was meant for goes out. No file means nothing is held, unless
//! `KANNAKA_HOLD_LIST_REQUIRED=1` is set: then a missing file holds everything.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use uuid::Uuid;

/// Extension of the list beside the store file.
pub const SIDECAR_EXT: &str = "held-back.txt";

/// Set to `1` where a list must be there: a missing one then holds everything.
pub const REQUIRED_ENV: &str = "KANNAKA_HOLD_LIST_REQUIRED";

/// `<store>.held-back.txt` for a store file.
pub fn sidecar_path(hrm_path: &Path) -> PathBuf {
    hrm_path.with_extension(SIDECAR_EXT)
}

/// What is held back right now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HoldList {
    ids: HashSet<Uuid>,
    /// Why everything is held, when the list cannot be trusted.
    broken: Option<String>,
}

impl HoldList {
    /// Read the list. Never fails: a list that cannot be trusted holds all.
    pub fn read(path: &Path) -> Self {
        Self::read_with(path, std::env::var(REQUIRED_ENV).is_ok_and(|v| v.trim() == "1"))
    }

    fn read_with(path: &Path, required: bool) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !required => Self::default(),
            Err(e) => Self { ids: HashSet::new(), broken: Some(format!("cannot be read: {e}")) },
        }
    }

    fn parse(text: &str) -> Self {
        let mut out = Self::default();
        for (n, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            match Uuid::parse_str(line) {
                Ok(id) => {
                    out.ids.insert(id);
                }
                // The line itself is not repeated: it may be anything.
                Err(_) => out.broken = Some(format!("line {} is not a memory id", n + 1)),
            }
        }
        out
    }

    /// Whether the memory `id` is held back.
    pub fn holds(&self, id: &Uuid) -> bool {
        self.broken.is_some() || self.ids.contains(id)
    }

    /// Why everything is held, if it is.
    pub fn broken(&self) -> Option<&str> {
        self.broken.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "11111111-2222-4333-8444-555555555555";
    const B: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

    #[test]
    fn a_list_holds_its_ids_and_no_others() {
        let l = HoldList::parse(&format!("\u{feff}# asked 27 Dec\r\n\r\n  {A}  \r\n"));
        assert!(l.holds(&A.parse().unwrap()));
        assert!(!l.holds(&B.parse().unwrap()));
        assert_eq!(l.broken(), None);
    }

    #[test]
    fn a_line_that_is_no_id_holds_everything_and_is_not_repeated() {
        let l = HoldList::parse(&format!("{A}\n11111111 secretword\n"));
        assert!(l.holds(&A.parse().unwrap()) && l.holds(&B.parse().unwrap()));
        assert_eq!(l.broken(), Some("line 2 is not a memory id"));
    }

    #[test]
    fn no_file_holds_nothing_and_an_unreadable_one_holds_everything() {
        let dir = std::env::temp_dir().join(format!("kannaka_holdlist_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let id: Uuid = A.parse().unwrap();
        assert!(!HoldList::read_with(&dir.join("none.txt"), false).holds(&id));
        assert!(HoldList::read_with(&dir.join("none.txt"), true).holds(&id), "a required list is missing");
        // A directory in the file's place is there and cannot be read as text.
        assert!(HoldList::read(&dir).holds(&id));
        let bad = dir.join("bytes.txt");
        std::fs::write(&bad, [0xff, 0xfe, 0x00]).unwrap();
        assert!(HoldList::read(&bad).holds(&id));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
