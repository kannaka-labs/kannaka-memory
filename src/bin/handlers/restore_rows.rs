//! `kannaka restore-rows`: copy whole rows from one store file into this
//! store, exactly. What is copied, what is refused and how the result is
//! checked is written down in `kannaka_memory::restore_rows`.
//!
//! This file holds what belongs to the command and not to the copy: the
//! arguments, the locks, and the record on the bus.
//!
//! Locks. The command adds rows, so it stands in the same queue as
//! `remember` and `hear`: the one-shot lock, taken before the store is read
//! and held until the process ends. `swarm join` takes that lock before each
//! of its saves and reloads the store when the file changed, so it does not
//! write an old copy over the restore. Unlike the other one-shot writers this
//! command never goes ahead without the lock: when the wait runs out it
//! refuses. It also refuses while a nightly dream run holds
//! `.dream-cron.lock`, when the lock is switched off, and when the process is
//! read-only. The store itself is never opened as a memory system here, so
//! nothing is re-derived, capped or auto-saved.

use super::{hrm_path_for, oneshot_lock_timeout_secs, readonly_env_active, try_acquire_oneshot_lock, KannakaConfig, WriteLock};
use kannaka_memory::restore_rows::{self, Options, Outcome, Selection, EXIT_ERROR, EXIT_OK, EXIT_REFUSED};
use std::path::{Path, PathBuf};

pub(crate) const RESTORE_ROWS_USAGE: &str = "Usage: kannaka restore-rows --from <store file> (--ids <file|id,id,...> | --prefix <text> --missing-only) [--missing-only] [--source-encoder <stamp>] [--dry-run] [--nats-url URL]";

#[derive(Debug)]
pub(crate) struct RestoreArgs {
    pub from: PathBuf,
    pub selection: Selection,
    pub dry_run: bool,
    pub source_encoder: Option<String>,
}

/// `args[0]` is the command.
pub(crate) fn parse_restore_args(args: &[String]) -> Result<RestoreArgs, String> {
    let mut from = None;
    let mut selection = Selection::default();
    let mut dry_run = false;
    let mut source_encoder = None;
    let mut i = 1;
    let value = |i: usize, flag: &str| -> Result<String, String> {
        args.get(i + 1).cloned().ok_or_else(|| format!("{flag} needs a value"))
    };
    while i < args.len() {
        match args[i].as_str() {
            "--from" => {
                from = Some(PathBuf::from(value(i, "--from")?));
                i += 1;
            }
            "--ids" => {
                selection.ids.extend(restore_rows::parse_ids(&value(i, "--ids")?)?);
                i += 1;
            }
            "--prefix" => {
                let p = value(i, "--prefix")?;
                if p.trim().is_empty() {
                    return Err("--prefix is empty".into());
                }
                selection.prefix = Some(p);
                i += 1;
            }
            "--source-encoder" => {
                source_encoder = Some(value(i, "--source-encoder")?);
                i += 1;
            }
            // Read where the record is published; nothing to do here.
            "--nats-url" => {
                value(i, "--nats-url")?;
                i += 1;
            }
            "--missing-only" => selection.missing_only = true,
            "--dry-run" => dry_run = true,
            other => return Err(format!("unknown argument '{other}'")),
        }
        i += 1;
    }
    let from = from.ok_or("--from <store file> is required")?;
    if selection.ids.is_empty() && selection.prefix.is_none() {
        return Err("name the memories with --ids, or with --prefix and --missing-only".into());
    }
    if selection.prefix.is_some() && !selection.missing_only {
        return Err("--prefix selects by absence and needs --missing-only".into());
    }
    Ok(RestoreArgs { from, selection, dry_run, source_encoder })
}

/// Whether a nightly dream run holds `<dir>/.dream-cron.lock` (the lock the
/// dream script takes for its whole run, service stop and start included).
fn dream_run_in_progress(dir: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let Ok(file) = std::fs::File::open(dir.join(".dream-cron.lock")) else {
            return false;
        };
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        // Taken: nobody held it. Dropping the file releases it again.
        rc != 0
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        false
    }
}

/// Take what a restore must hold, or say why it may not run. Never returns
/// without the lock.
pub(crate) fn take_restore_locks(dir: &Path, wait_secs: u64, readonly: bool) -> Result<WriteLock, String> {
    if readonly {
        return Err("KANNAKA_READONLY is set, so this process must not write the store".into());
    }
    if wait_secs == 0 {
        return Err(
            "the one-shot lock is switched off (KANNAKA_ONESHOT_LOCK_SECS=0), and a restore does not write without it".into(),
        );
    }
    if dream_run_in_progress(dir) {
        return Err("a dream run holds .dream-cron.lock".into());
    }
    let mut lock = None;
    for attempt in 0..wait_secs * 4 {
        lock = try_acquire_oneshot_lock(dir);
        if lock.is_some() {
            break;
        }
        if attempt == 0 {
            eprintln!("[restore-rows] another writer is working on the store; waiting up to {wait_secs}s");
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    let Some(lock) = lock else {
        return Err(format!(
            "another writer (a dream, or a remember/hear) held the store's one-shot lock for {wait_secs}s"
        ));
    };
    // A dream run may have started while this one waited.
    if dream_run_in_progress(dir) {
        return Err("a dream run holds .dream-cron.lock".into());
    }
    Ok(lock)
}

/// Put the restore on the record: one `remember` event per restored memory,
/// `via = "restore"`, at the `ids` level at most. A restore is not her saying
/// something again, so the text is never sent, whatever level is configured;
/// `off` stays off. Best effort, like every other memory event.
fn publish_record(cfg: &KannakaConfig, args: &[String], outcome: &Outcome) {
    #[cfg(feature = "nats")]
    {
        use kannaka_memory::remember_events::{
            build_remember_event, NatsRememberSink, RememberEventSink, RememberLevel, VIA_RESTORE,
        };
        let env_url = std::env::var("KANNAKA_NATS_URL").ok();
        if !cfg.swarm_publish_enabled(super::explicit_nats_bus(args, 0, env_url.as_deref())) {
            println!("[restore-rows] this node does not publish to a bus; no remember event sent");
            return;
        }
        let configured = RememberLevel::parse(&cfg.events.remember).ok().flatten();
        if RememberLevel::resolve(configured, VIA_RESTORE) == RememberLevel::Off {
            println!("[restore-rows] remember events are off; no event sent");
            return;
        }
        let agent_id = cfg.agent.id.clone();
        if agent_id.is_empty() {
            println!("[restore-rows] no agent id; no remember event sent");
            return;
        }
        let mut sink = NatsRememberSink::new(super::resolve_nats_url(args, 0, &cfg.swarm.nats_url));
        let (mut sent, mut failed, mut total) = (0usize, 0usize, 0usize);
        for m in &outcome.memories {
            if !kannaka_memory::digest::is_committed_memory(&m.content, false) {
                continue;
            }
            total += 1;
            let Some((subject, payload)) = build_remember_event(
                RememberLevel::Ids,
                &agent_id,
                &m.id,
                &m.content,
                m.energy,
                &m.modality,
                VIA_RESTORE,
            ) else {
                continue;
            };
            match sink.publish(&subject, &payload) {
                Ok(()) => sent += 1,
                Err(_) => failed += 1,
            }
        }
        println!(
            "[restore-rows] remember events (via=restore, ids only, no text): {sent} of {total} sent{}",
            if failed > 0 { format!(", {failed} not sent (bus unreachable or refused)") } else { String::new() }
        );
    }
    #[cfg(not(feature = "nats"))]
    {
        let _ = (cfg, args, outcome);
        println!("[restore-rows] this build has no bus support; no remember event sent");
    }
}

/// Run the command. `args[0]` is `restore-rows`. Returns the exit code.
pub(crate) fn handle_restore_rows(cfg: &KannakaConfig, dir: &Path, args: &[String]) -> i32 {
    let parsed = match parse_restore_args(args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("restore-rows: {e}");
            eprintln!("{RESTORE_ROWS_USAGE}");
            return EXIT_ERROR;
        }
    };
    let opts = Options {
        source: parsed.from,
        target: hrm_path_for(dir, cfg),
        selection: parsed.selection,
        dry_run: parsed.dry_run,
        source_encoder: parsed.source_encoder,
    };
    let _lock = if opts.dry_run {
        None
    } else {
        match take_restore_locks(dir, oneshot_lock_timeout_secs(), readonly_env_active()) {
            Ok(lock) => {
                #[cfg(not(unix))]
                eprintln!(
                    "[restore-rows] NOTE: the store's locks are advisory-only on this platform; confirm no other kannaka writer is running."
                );
                Some(lock)
            }
            Err(why) => {
                eprintln!("[restore-rows] REFUSED: {why}. Nothing was written.");
                return EXIT_REFUSED;
            }
        }
    };
    println!("[restore-rows] target {}", opts.target.display());
    let mut out = std::io::stdout();
    match restore_rows::run(&opts, &mut out) {
        Ok(outcome) => {
            if outcome.wrote {
                publish_record(cfg, args, &outcome);
            }
            EXIT_OK
        }
        Err(e) => {
            eprintln!("[restore-rows] {e}");
            e.exit_code()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn arguments_parse_and_bad_ones_are_named() {
        let id = uuid::Uuid::new_v4().to_string();
        let p = parse_restore_args(&argv(&["restore-rows", "--from", "/k/keep.hrm", "--ids", &id, "--dry-run"])).unwrap();
        assert_eq!(p.from, PathBuf::from("/k/keep.hrm"));
        assert_eq!(p.selection.ids.len(), 1);
        assert!(p.dry_run && !p.selection.missing_only);

        let p = parse_restore_args(&argv(&[
            "restore-rows", "--from", "x", "--prefix", "audio:heard", "--missing-only", "--source-encoder", "hash:384:42",
        ]))
        .unwrap();
        assert_eq!(p.selection.prefix.as_deref(), Some("audio:heard"));
        assert!(p.selection.missing_only && !p.dry_run);
        assert_eq!(p.source_encoder.as_deref(), Some("hash:384:42"));

        for (bad, why) in [
            (vec!["restore-rows", "--ids", id.as_str()], "--from"),
            (vec!["restore-rows", "--from", "x"], "--ids"),
            (vec!["restore-rows", "--from", "x", "--prefix", "audio:heard"], "--missing-only"),
            (vec!["restore-rows", "--from", "x", "--prefix", " ", "--missing-only"], "empty"),
            (vec!["restore-rows", "--from", "x", "--ids", "nope"], "not a memory id"),
            (vec!["restore-rows", "--from", "x", "--ids", id.as_str(), "--force"], "unknown argument"),
            (vec!["restore-rows", "--from"], "needs a value"),
        ] {
            let e = parse_restore_args(&argv(&bad)).unwrap_err();
            assert!(e.contains(why), "{bad:?}: {e}");
        }
    }

    /// The lock guards: each refuses, and none hands back a lock.
    #[cfg(unix)]
    #[test]
    fn a_held_lock_a_running_dream_and_a_disabled_lock_each_refuse() {
        let dir = tempfile::tempdir().unwrap();

        // A read-only process: refused at once, whatever else is free.
        let err = take_restore_locks(dir.path(), 2, true).err().expect("must refuse");
        assert!(err.contains("KANNAKA_READONLY"), "{err}");
        assert!(try_acquire_oneshot_lock(dir.path()).is_some());

        // Free store: the lock is handed over, and it is the one-shot lock.
        let lock = take_restore_locks(dir.path(), 2, false).expect("a free store must be lockable");
        assert!(try_acquire_oneshot_lock(dir.path()).is_none(), "the restore must hold the one-shot lock");

        // Held by another writer: refused after the wait, never proceeding.
        let started = std::time::Instant::now();
        let err = take_restore_locks(dir.path(), 1, false).err().expect("must refuse");
        assert!(err.contains("one-shot lock"), "{err}");
        assert!(started.elapsed() >= std::time::Duration::from_millis(900), "it must wait before refusing");
        drop(lock);

        // Lock switched off: refused at once.
        let err = take_restore_locks(dir.path(), 0, false).err().expect("must refuse");
        assert!(err.contains("switched off"), "{err}");

        // A dream run holds its lock: refused at once.
        let dream_path = dir.path().join(".dream-cron.lock");
        let dream = std::fs::OpenOptions::new().create(true).write(true).open(&dream_path).unwrap();
        {
            use std::os::unix::io::AsRawFd;
            assert_eq!(unsafe { libc::flock(dream.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
        }
        let err = take_restore_locks(dir.path(), 2, false).err().expect("must refuse");
        assert!(err.contains("dream"), "{err}");
        assert!(try_acquire_oneshot_lock(dir.path()).is_some(), "a refusal must not leave the one-shot lock held");
        drop(dream);

        // The dream is over: the probe did not keep its lock, and the restore may run.
        assert!(take_restore_locks(dir.path(), 2, false).is_ok());
        let again = std::fs::File::open(&dream_path).unwrap();
        {
            use std::os::unix::io::AsRawFd;
            assert_eq!(
                unsafe { libc::flock(again.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
                0,
                "the probe must not keep the dream lock, or the next dream would be skipped"
            );
        }
    }
}
