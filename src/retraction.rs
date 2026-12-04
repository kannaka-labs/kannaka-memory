//! Retractions: a memory is corrected by a separate record, never by an edit.
//!
//! A retraction is one line in an append-only file beside the store
//! (`<store>.retractions.jsonl`). The memory it names is not rewritten: its
//! content, vector, phase and amplitude stay exactly as they were. A
//! retraction is taken back by a later line of kind `withdraw`, never by
//! deleting a line.
//!
//! What the flag means is MUTED. A retracted memory stops feeding its
//! neighbours and stops being fed by them in every stage that moves
//! amplitude or phase by interference or coupling. It stays readable at the
//! amplitude it had. It is never lowered, ghosted, merged away, absorbed,
//! chosen as a merge carrier, or evicted because of the flag. Withdrawing
//! the retraction returns it to normal behaviour.
//!
//! Each line carries the blake3 hash of the line before it, so a removed or
//! altered line is found by [`verify`]. The chain has no signature and no
//! outside anchor: cutting lines off the END of the file, or rewriting the
//! whole file with fresh hashes, is not detected by it.
//! Future work, not built: an outside anchor for the chain head (or a
//! signature on each line), so that a truncated tail or a full rewrite is
//! found as well.
//!
//! Authority: [`append`] is the only writer and it needs a
//! [`LocalAuthority`], which only the local `kannaka retract` command
//! constructs. No swarm, sync, NATS or import path writes this file, and the
//! file is never replicated or exported.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;

/// Extension of the sidecar, replacing the store's own (`kannaka.hrm` ->
/// `kannaka.retractions.jsonl`), like `.links.json` and `.reactivation.json`.
pub const SIDECAR_EXT: &str = "retractions.jsonl";

/// `prev` of the first line.
pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// The rows a store currently treats as muted: every retracted memory, its
/// facet rows, and the left-hemisphere twins of those. Shared (one `Arc`) by
/// the store, the flat view and both hemispheres. Empty when nothing is
/// retracted, and every gate that reads it is then a no-op.
pub type MutedRows = Arc<HashSet<Uuid>>;

/// A per-index mask for one pass over `ids`, or `None` when nothing in the
/// set is muted, so the no-retraction path does no extra work.
pub fn mask<'a>(muted: &HashSet<Uuid>, ids: impl Iterator<Item = &'a Uuid>) -> Option<Vec<bool>> {
    if muted.is_empty() {
        return None;
    }
    let m: Vec<bool> = ids.map(|id| muted.contains(id)).collect();
    m.iter().any(|&b| b).then_some(m)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Retract,
    Withdraw,
}

/// One line of the sidecar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub kind: Kind,
    /// The retracted memory.
    pub id: Uuid,
    /// blake3 (hex) of that memory's content when this line was written.
    pub content_hash: String,
    /// The memory that corrects it, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corrected_by: Option<Uuid>,
    /// Who retracted (or withdrew) it.
    pub by: String,
    /// When, RFC 3339.
    pub at: String,
    pub why: String,
    /// blake3 (hex) of the previous line's bytes (no newline); [`GENESIS`]
    /// for the first line.
    pub prev: String,
}

/// A retraction in force.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Active {
    pub at: String,
    pub by: String,
    pub why: String,
    pub corrected_by: Option<Uuid>,
    pub content_hash: String,
}

/// Retractions in force, by retracted memory id.
pub type ActiveSet = BTreeMap<Uuid, Active>;

/// Proof that a write comes from an explicit local command. Constructed only
/// by `kannaka retract`; a test scans the source tree to keep it that way.
pub struct LocalAuthority(());

impl LocalAuthority {
    pub fn explicit_local_command() -> Self {
        LocalAuthority(())
    }
}

#[derive(Debug)]
pub enum RetractionError {
    Io(std::io::Error),
    /// The file does not verify; nothing is appended to a broken chain.
    BrokenChain(VerifyReport),
    /// `withdraw` for an id with no retraction in force, or `retract` for
    /// one already retracted.
    State(String),
}

impl std::fmt::Display for RetractionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RetractionError::Io(e) => write!(f, "retractions file: {e}"),
            RetractionError::BrokenChain(r) => write!(f, "retractions chain is broken: {}", r.summary()),
            RetractionError::State(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for RetractionError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    pub lines: usize,
    /// 1-based number of the first line that fails, with the reason.
    pub first_bad: Option<(usize, String)>,
    /// Hash of the last good line (the chain head), [`GENESIS`] when empty.
    pub head: String,
}

impl VerifyReport {
    pub fn ok(&self) -> bool {
        self.first_bad.is_none()
    }
    pub fn summary(&self) -> String {
        match &self.first_bad {
            None => format!("OK: {} line(s), head {}", self.lines, self.head),
            Some((n, why)) => format!("FAILED at line {n} of {}: {why}", self.lines),
        }
    }
}

pub fn sidecar_path(hrm_path: &Path) -> PathBuf {
    hrm_path.with_extension(SIDECAR_EXT)
}

pub fn content_hash(content: &str) -> String {
    blake3::hash(content.as_bytes()).to_hex().to_string()
}

fn line_hash(line: &str) -> String {
    blake3::hash(line.as_bytes()).to_hex().to_string()
}

/// Read every line and check the chain. A missing file is an empty, valid
/// chain. Returns the records that parsed (all of them when the report is
/// OK) and the report.
pub fn read(path: &Path) -> std::io::Result<(Vec<Record>, VerifyReport)> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let mut records = Vec::new();
    let mut prev = GENESIS.to_string();
    let mut first_bad: Option<(usize, String)> = None;
    let mut lines = 0usize;
    fn bad(n: usize, why: String, first_bad: &mut Option<(usize, String)>) {
        if first_bad.is_none() {
            *first_bad = Some((n, why));
        }
    }
    let pieces = text.split('\n').count();
    let mut active: HashSet<Uuid> = HashSet::new();
    for (i, line) in text.split('\n').enumerate() {
        if line.is_empty() {
            // Only the empty piece after the final newline is allowed.
            if i + 1 != pieces {
                lines += 1;
                bad(i + 1, "empty line inside the file".into(), &mut first_bad);
            }
            continue;
        }
        lines += 1;
        match serde_json::from_str::<Record>(line) {
            Ok(rec) => {
                if rec.prev != prev {
                    bad(
                        i + 1,
                        format!("prev is {} but the line before hashes to {}", rec.prev, prev),
                        &mut first_bad,
                    );
                }
                // A line must also be in canonical form, so an edit that
                // keeps the JSON valid but reorders or pads it is caught by
                // the NEXT line's prev; this catches it on the last line too
                // when the edit changes the form.
                match serde_json::to_string(&rec) {
                    Ok(canon) if canon == line => {}
                    _ => bad(i + 1, "line is not in the form it was written in".into(), &mut first_bad),
                }
                match rec.kind {
                    Kind::Retract => {
                        if !active.insert(rec.id) {
                            bad(i + 1, format!("{} retracted twice without a withdraw", rec.id), &mut first_bad);
                        }
                    }
                    Kind::Withdraw => {
                        if !active.remove(&rec.id) {
                            bad(i + 1, format!("withdraw of {} which is not retracted", rec.id), &mut first_bad);
                        }
                    }
                }
                records.push(rec);
            }
            Err(e) => bad(i + 1, format!("not a retraction record: {e}"), &mut first_bad),
        }
        prev = line_hash(line);
    }
    let head = if first_bad.is_none() { prev } else { String::new() };
    Ok((records, VerifyReport { lines, first_bad, head }))
}

/// Check the chain of the file at `path`.
pub fn verify(path: &Path) -> std::io::Result<VerifyReport> {
    read(path).map(|(_, r)| r)
}

/// Fold records into the retractions in force: `retract` adds, a later
/// `withdraw` of the same id removes.
pub fn active(records: &[Record]) -> ActiveSet {
    let mut set = ActiveSet::new();
    for r in records {
        match r.kind {
            Kind::Retract => {
                set.insert(
                    r.id,
                    Active {
                        at: r.at.clone(),
                        by: r.by.clone(),
                        why: r.why.clone(),
                        corrected_by: r.corrected_by,
                        content_hash: r.content_hash.clone(),
                    },
                );
            }
            Kind::Withdraw => {
                set.remove(&r.id);
            }
        }
    }
    set
}

/// What one append needs.
pub struct Entry<'a> {
    pub kind: Kind,
    pub id: Uuid,
    /// Content of the memory `id` now; hashed into the record.
    pub content: &'a str,
    pub corrected_by: Option<Uuid>,
    pub by: &'a str,
    pub why: &'a str,
    pub at: chrono::DateTime<chrono::Utc>,
}

/// Append one record. The only writer of the sidecar. Refuses a broken
/// chain, a second `retract` of a retracted id, and a `withdraw` of an id
/// that is not retracted. The line is written with one `write` call to a file
/// opened for append and synced before returning.
/// Tests elsewhere in the crate write a sidecar through this, so that the
/// authority has exactly one construction site outside this file.
#[cfg(test)]
pub(crate) fn test_write(path: &Path, kind: Kind, id: Uuid, content: &str, corrected_by: Option<Uuid>) -> Record {
    let at = chrono::DateTime::parse_from_rfc3339("2026-12-04T12:00:00Z").unwrap().with_timezone(&chrono::Utc);
    append(&LocalAuthority(()), path, Entry { kind, id, content, corrected_by, by: "test", why: "a test", at }).unwrap()
}

pub fn append(_authority: &LocalAuthority, path: &Path, e: Entry<'_>) -> Result<Record, RetractionError> {
    let (records, report) = read(path).map_err(RetractionError::Io)?;
    if !report.ok() {
        return Err(RetractionError::BrokenChain(report));
    }
    let in_force = active(&records);
    match e.kind {
        Kind::Retract if in_force.contains_key(&e.id) => {
            return Err(RetractionError::State(format!("{} is already retracted", e.id)));
        }
        Kind::Withdraw if !in_force.contains_key(&e.id) => {
            return Err(RetractionError::State(format!("{} is not retracted", e.id)));
        }
        _ => {}
    }
    let rec = Record {
        kind: e.kind,
        id: e.id,
        content_hash: content_hash(e.content),
        corrected_by: e.corrected_by,
        by: e.by.to_string(),
        at: e.at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        why: e.why.to_string(),
        prev: report.head,
    };
    let mut line = serde_json::to_string(&rec).map_err(|e| RetractionError::Io(std::io::Error::other(e)))?;
    line.push('\n');
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(RetractionError::Io)?;
    f.write_all(line.as_bytes()).map_err(RetractionError::Io)?;
    f.sync_all().map_err(RetractionError::Io)?;
    Ok(rec)
}

/// How a recalled memory is marked when it is retracted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub at: String,
    pub by: String,
    pub why: String,
    pub corrected_by: Option<Uuid>,
    /// False when the memory's content no longer hashes to what the
    /// retraction recorded.
    pub content_unchanged: bool,
}

impl Mark {
    pub fn of(a: &Active, content_now: &str) -> Self {
        Mark {
            at: a.at.clone(),
            by: a.by.clone(),
            why: a.why.clone(),
            corrected_by: a.corrected_by,
            content_unchanged: content_hash(content_now) == a.content_hash,
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "at": self.at,
            "by": self.by,
            "why": self.why,
            "corrected_by": self.corrected_by.map(|c| c.to_string()),
            "content_unchanged": self.content_unchanged,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kannaka_retraction_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("kannaka.retractions.jsonl")
    }

    fn at(s: &str) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&chrono::Utc)
    }

    fn entry<'a>(kind: Kind, id: Uuid, content: &'a str) -> Entry<'a> {
        Entry { kind, id, content, corrected_by: None, by: "test", why: "because", at: at("2026-12-04T12:00:00Z") }
    }

    #[test]
    fn a_missing_file_is_an_empty_valid_chain() {
        let p = tmp("missing");
        let r = verify(&p).unwrap();
        assert!(r.ok());
        assert_eq!(r.lines, 0);
        assert_eq!(r.head, GENESIS);
        assert!(!p.exists(), "verify must not create the file");
    }

    #[test]
    fn chain_verifies_and_each_line_names_the_one_before() {
        let p = tmp("chain");
        let auth = LocalAuthority::explicit_local_command();
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let r1 = append(&auth, &p, entry(Kind::Retract, a, "one")).unwrap();
        let r2 = append(&auth, &p, Entry { corrected_by: Some(a), ..entry(Kind::Retract, b, "two") }).unwrap();
        assert_eq!(r1.prev, GENESIS);
        let text = std::fs::read_to_string(&p).unwrap();
        let first_line = text.lines().next().unwrap();
        assert_eq!(r2.prev, line_hash(first_line));
        let rep = verify(&p).unwrap();
        assert!(rep.ok(), "{}", rep.summary());
        assert_eq!(rep.lines, 2);
        assert_eq!(r1.content_hash, content_hash("one"));
    }

    #[test]
    fn an_altered_line_fails_verify() {
        let p = tmp("altered");
        let auth = LocalAuthority::explicit_local_command();
        for i in 1..=3u128 {
            append(&auth, &p, entry(Kind::Retract, Uuid::from_u128(i), "c")).unwrap();
        }
        let text = std::fs::read_to_string(&p).unwrap();
        // Change the reason on the middle line.
        let altered: Vec<String> = text
            .lines()
            .enumerate()
            .map(|(i, l)| if i == 1 { l.replace("because", "no reason") } else { l.to_string() })
            .collect();
        std::fs::write(&p, altered.join("\n") + "\n").unwrap();
        let rep = verify(&p).unwrap();
        assert!(!rep.ok());
        assert_eq!(rep.first_bad.as_ref().unwrap().0, 3, "the line after the altered one no longer chains");
        // And nothing is appended to a broken chain.
        let err = append(&auth, &p, entry(Kind::Retract, Uuid::from_u128(9), "c")).unwrap_err();
        assert!(matches!(err, RetractionError::BrokenChain(_)));
    }

    #[test]
    fn a_removed_line_fails_verify() {
        let p = tmp("removed");
        let auth = LocalAuthority::explicit_local_command();
        for i in 1..=3u128 {
            append(&auth, &p, entry(Kind::Retract, Uuid::from_u128(i), "c")).unwrap();
        }
        let text = std::fs::read_to_string(&p).unwrap();
        let kept: Vec<&str> = text.lines().enumerate().filter(|(i, _)| *i != 1).map(|(_, l)| l).collect();
        std::fs::write(&p, kept.join("\n") + "\n").unwrap();
        let rep = verify(&p).unwrap();
        assert!(!rep.ok());
        assert_eq!(rep.first_bad.unwrap().0, 2);
    }

    #[test]
    fn an_altered_last_line_fails_verify() {
        let p = tmp("altered_last");
        let auth = LocalAuthority::explicit_local_command();
        append(&auth, &p, entry(Kind::Retract, Uuid::from_u128(1), "c")).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        // Pad the JSON: still parses, same fields, different bytes.
        std::fs::write(&p, text.replacen("{", "{ ", 1)).unwrap();
        assert!(!verify(&p).unwrap().ok());
    }

    #[test]
    fn withdraw_is_a_later_record_and_ends_the_retraction() {
        let p = tmp("withdraw");
        let auth = LocalAuthority::explicit_local_command();
        let a = Uuid::from_u128(7);
        append(&auth, &p, entry(Kind::Retract, a, "c")).unwrap();
        assert!(active(&read(&p).unwrap().0).contains_key(&a));
        let before = std::fs::read_to_string(&p).unwrap();
        append(&auth, &p, entry(Kind::Withdraw, a, "c")).unwrap();
        let after = std::fs::read_to_string(&p).unwrap();
        assert!(after.starts_with(&before), "withdraw appends; it never rewrites a line");
        assert_eq!(after.lines().count(), 2);
        let (records, rep) = read(&p).unwrap();
        assert!(rep.ok());
        assert!(active(&records).is_empty());
        // It can be retracted again afterwards, and withdrawn only when in force.
        append(&auth, &p, entry(Kind::Retract, a, "c")).unwrap();
        assert!(matches!(
            append(&auth, &p, entry(Kind::Retract, a, "c")),
            Err(RetractionError::State(_))
        ));
        assert!(matches!(
            append(&auth, &p, entry(Kind::Withdraw, Uuid::from_u128(8), "c")),
            Err(RetractionError::State(_))
        ));
    }

    /// Point 5: only the local command may write. The authority token is
    /// constructed in exactly one place outside this module.
    #[test]
    fn only_the_local_retract_command_constructs_the_authority() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let needle = ["LocalAuthority", "::explicit_local_command"].concat();
        let writer = ["retraction", "::append"].concat();
        let mut users: Vec<String> = Vec::new();
        let mut stack = vec![src.clone()];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(&dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().and_then(|x| x.to_str()) == Some("rs") {
                    let text = std::fs::read_to_string(&p).unwrap_or_default();
                    if text.contains(&needle) || text.contains(&writer) {
                        users.push(p.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/"));
                    }
                }
            }
        }
        users.sort();
        assert_eq!(
            users,
            vec!["bin/kannaka.rs".to_string(), "retraction.rs".to_string()],
            "a new file writes retractions; wire, sync and import paths must never do so"
        );
        // The CLI constructs it in the retract arm only.
        let cli = std::fs::read_to_string(src.join("bin/kannaka.rs")).unwrap();
        assert_eq!(cli.matches(&needle).count(), 1, "one construction site: the retract command");
        for wire in ["nats.rs", "absorb_gate.rs", "queen.rs", "bridge.rs", "openclaw.rs", "store.rs", "consolidation.rs"] {
            let text = std::fs::read_to_string(src.join(wire)).unwrap_or_default();
            assert!(!text.contains(&needle) && !text.contains(&writer), "{wire} must not write retractions");
        }
    }
}
