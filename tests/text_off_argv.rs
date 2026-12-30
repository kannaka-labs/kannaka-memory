//! `remember|recall|search --stdin`: the text is on no argument list, in no
//! environment, in no message and in no temporary file.
//!
//! Each check starts the real binary on a store of its own (its own data dir,
//! HOME and temp dir, the built-in hash encoder) with the bus pointed at a
//! closed port. All text is made up.
#![cfg(target_os = "linux")]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

/// Made up for this test. Every word is looked for on its own.
const TEXT: &str = "quillwort ferry leaves the plumkettle quay at noon";
const WORDS: &[&str] = &["quillwort", "plumkettle"];

struct Home(PathBuf);
impl Home {
    fn new(tag: &str) -> Self {
        let d = std::env::temp_dir().join(format!("km-argv-{tag}-{}", uuid::Uuid::new_v4().simple()));
        for sub in ["data", "home", "tmp"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        Home(d)
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_kannaka"));
        c.args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.0.join("home"))
            .env("TMPDIR", self.0.join("tmp"))
            .env("KANNAKA_DATA_DIR", self.0.join("data"))
            .env("KANNAKA_ENCODER", "hash")
            .env("KANNAKA_NATS_URL", "nats://127.0.0.1:1")
            // Every optional line that a recall can print about its query.
            .env("KANNAKA_NOVELTY", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }
    /// Run to the end with `input`, watching the process while it runs.
    fn run(&self, args: &[&str], input: &[u8]) -> (Output, Seen) {
        let mut child = self.command(args).spawn().unwrap();
        let mut seen = Seen::default();
        // Before the text is sent (`--stdin` waits for it here) and after.
        for _ in 0..20 {
            seen.look(&child);
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut pipe = child.stdin.take().unwrap();
        let _ = pipe.write_all(input);
        drop(pipe);
        while child.try_wait().unwrap().is_none() {
            seen.look(&child);
            std::thread::sleep(Duration::from_millis(2));
        }
        (child.wait_with_output().unwrap(), seen)
    }
    fn files_with_the_text(&self, sub: &str) -> Vec<String> {
        let mut found = Vec::new();
        walk(&self.0.join(sub), &mut |p| {
            let body = std::fs::read(p).unwrap_or_default();
            if has_text(&body) {
                found.push(p.file_name().unwrap().to_string_lossy().to_string());
            }
        });
        found.sort();
        found
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn walk(dir: &Path, f: &mut impl FnMut(&Path)) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() { walk(&p, f) } else { f(&p) }
    }
}

fn has_text(bytes: &[u8]) -> bool {
    let s = String::from_utf8_lossy(bytes);
    WORDS.iter().any(|w| s.contains(w))
}

/// What this process's own child showed in /proc while it ran.
#[derive(Default)]
struct Seen {
    looks: usize,
    on_argv: bool,
    in_environ: bool,
}
impl Seen {
    fn look(&mut self, child: &Child) {
        let read = |what: &str| std::fs::read(format!("/proc/{}/{what}", child.id())).unwrap_or_default();
        let argv = read("cmdline");
        if argv.is_empty() {
            return;
        }
        self.looks += 1;
        self.on_argv |= has_text(&argv);
        self.in_environ |= has_text(&read("environ"));
    }
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).to_string()
}

#[test]
fn remember_and_recall_from_stdin_leave_no_copy_of_the_text_anywhere_else() {
    let home = Home::new("stdin");
    let line = format!("{TEXT}\n");

    let (stored, seen) = home.run(&["remember", "--stdin", "--importance", "0.7"], line.as_bytes());
    assert!(stored.status.success(), "{}", stderr(&stored));
    assert!(seen.looks > 5, "the child was not watched");
    assert!(!seen.on_argv && !seen.in_environ, "remember --stdin showed the text");
    assert!(!has_text(&stored.stdout) && !has_text(&stored.stderr), "remember printed the text: {}", stderr(&stored));
    let id = String::from_utf8(stored.stdout).unwrap().trim().to_string();
    uuid::Uuid::parse_str(&id).expect("remember prints the id");

    let (found, seen) = home.run(&["recall", "--stdin", "--top-k", "3"], line.as_bytes());
    assert!(found.status.success(), "{}", stderr(&found));
    assert!(seen.looks > 5 && !seen.on_argv && !seen.in_environ, "recall --stdin showed the text");
    assert!(stderr(&found).contains("[novelty]"), "the line that used to carry the query was not reached");
    assert!(!has_text(&found.stderr), "recall logged the query: {}", stderr(&found));
    // The answer is the one place the words belong, and it is the whole text.
    let out = String::from_utf8(found.stdout).unwrap();
    let rows: serde_json::Value = serde_json::from_str(out.lines().last().unwrap()).unwrap();
    assert_eq!(rows[0]["id"], id.as_str());
    assert_eq!(rows[0]["content"], TEXT);

    let (hits, seen) = home.run(&["search", "--stdin", "--json"], b"plumkettle");
    assert!(!seen.on_argv && !seen.in_environ && !has_text(&hits.stderr));
    assert!(String::from_utf8_lossy(&hits.stdout).contains(&id));

    assert_eq!(home.files_with_the_text("tmp"), Vec::<String>::new(), "a temporary file holds the text");
    assert_eq!(home.files_with_the_text("home"), Vec::<String>::new());

    // The argument form still works, stores the same thing in the same files,
    // and is what the watching above would have caught.
    let old = Home::new("argv");
    let (stored, seen) = old.run(&["remember", TEXT, "--importance", "0.7"], b"");
    assert!(stored.status.success(), "{}", stderr(&stored));
    assert!(seen.on_argv, "the check cannot see an argument list");
    assert_eq!(home.files_with_the_text("data"), old.files_with_the_text("data"));
    let (found, _) = old.run(&["recall", TEXT, "--top-k", "3"], b"");
    assert!(String::from_utf8_lossy(&found.stdout).contains(TEXT));
}

#[test]
fn unusable_input_is_refused_plainly_and_never_repeated() {
    let home = Home::new("bad");
    let bad_utf8 = [TEXT.as_bytes(), b" \xff\xfe"].concat();
    for command in ["remember", "recall", "search"] {
        for (args, input, says) in [
            (vec![command, "--stdin"], &b""[..], "held no text"),
            (vec![command, "--stdin"], &b" \r\n\n"[..], "held no text"),
            (vec![command, "--stdin"], &bad_utf8[..], "not valid UTF-8"),
            (vec![command, "--stdin", TEXT], TEXT.as_bytes(), "one way"),
            (vec![command, "--stdin", "--no-such-flag"], TEXT.as_bytes(), "unknown flag: --no-such-flag"),
        ] {
            let (o, _) = home.run(&args, input);
            assert_eq!(o.status.code(), Some(2), "{command} {says}: {}", stderr(&o));
            assert!(stderr(&o).contains(says), "{command}: {}", stderr(&o));
            assert!(!has_text(&o.stderr) && !has_text(&o.stdout), "{command} repeated the text: {}", stderr(&o));
        }
    }
    // Asking a bus that is not there says so, and not what was asked.
    let (o, seen) = home.run(&["recall", "--remote", "--stdin", "--timeout", "1"], TEXT.as_bytes());
    assert!(!o.status.success() && !seen.on_argv && !seen.in_environ && !has_text(&o.stderr), "{}", stderr(&o));
    assert_eq!(home.files_with_the_text("data"), Vec::<String>::new(), "something was stored");
}

/// A caller that is slow to send its text holds up nobody else's write.
#[test]
fn waiting_for_the_text_takes_no_lock() {
    let home = Home::new("lock");
    let mut slow = home.command(&["remember", "--stdin"]).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let (o, _) = home.run(&["remember", "--stdin"], b"another line, made up");
    assert!(o.status.success() && slow.try_wait().unwrap().is_none(), "{}", stderr(&o));
    assert!(!stderr(&o).contains("one-shot"), "{}", stderr(&o));
    drop(slow.stdin.take());
    assert_eq!(slow.wait().unwrap().code(), Some(2));
}
