//! `--stdin`: the text of a command (`remember`, `recall`, `search`, `ask`,
//! `research`, `neighbors`, `dispatch`, `inbox send`, `orchestrate run`) from
//! standard input instead of the argument list.
//!
//! An argument list is readable by every account on the host for as long as
//! the process runs, and a store that takes seconds to load keeps it there for
//! seconds. The argument form is unchanged; `--stdin` is for a caller whose
//! text must not be shown.
//!
//! The flag may also come first: `kannaka --stdin research --limit 5`. A program
//! from before this existed refuses that form without running anything, for every
//! command. With the flag behind it, `research`, `neighbors`, `dispatch` and
//! `orchestrate run` of such a program take `--stdin` for the text, or drop it.
//!
//! No message here carries any part of the text: a caller may log what a
//! failed command printed.

use std::io::Read;

/// The flag, the same for every command that takes text this way.
pub const FLAG: &str = "--stdin";

/// `ask` only: a JSON object `{"text": …, "recall_query": …}`, for a caller that
/// searches memory with other words than it asks with.
pub const JSON_FLAG: &str = "--stdin-json";

/// Whether this command line (`args[0]` is the command) can take its text on
/// standard input.
pub fn takes_text(args: &[String]) -> bool {
    let sub = args.get(1).map(String::as_str);
    match args.first().map(String::as_str) {
        Some("remember" | "recall") => sub != Some("--batch"),
        Some("search" | "ask" | "research" | "neighbors" | "dispatch") => true,
        Some("inbox") => sub == Some("send"),
        Some("orchestrate") => sub == Some("run"),
        _ => false,
    }
}

/// `kannaka --stdin <command> …` as `kannaka <command> … --stdin`. `args[0]` is
/// the program. `Err` names a command that takes no text this way.
pub fn flag_first(mut args: Vec<String>) -> Result<Vec<String>, String> {
    if args.len() < 3 || args[1] != FLAG {
        return Ok(args);
    }
    args.remove(1);
    if !takes_text(&args[1..]) {
        return Err(format!("{}: takes no text on standard input", args[1]));
    }
    if !args.iter().any(|a| a == FLAG) {
        args.push(FLAG.to_string());
    }
    Ok(args)
}

/// `{"text": …, "recall_query": …}` of `ask --stdin-json`.
pub fn ask_fields(json: &str) -> Result<(String, Option<String>), String> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|_| "standard input is not a JSON object".to_string())?;
    let o = v.as_object().ok_or("standard input is not a JSON object")?;
    let text = o.get("text").and_then(|t| t.as_str()).filter(|t| !t.trim().is_empty()).ok_or("\"text\" is missing or empty")?;
    let query = match o.get("recall_query") {
        None | Some(serde_json::Value::Null) => None,
        Some(q) => Some(q.as_str().ok_or("\"recall_query\" is not a string")?.to_string()),
    };
    Ok((text.to_string(), query))
}

/// The arguments of `inbox send --stdin`: a JSON object. As with `--arg`, every
/// value is sent as a string.
pub fn inbox_args(json: &str) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    match serde_json::from_str(json) {
        Ok(serde_json::Value::Object(o)) => Ok(o
            .into_iter()
            .map(|(k, v)| (k, if v.is_string() { v } else { v.to_string().into() }))
            .collect()),
        _ => Err("standard input is not a JSON object".to_string()),
    }
}

/// Start `command` with `input` on its standard input, and return the child.
/// A child that stops before it has read everything is not an error here: its
/// exit code says why.
pub fn spawn_with_input(command: &mut std::process::Command, input: &str) -> std::io::Result<std::process::Child> {
    use std::io::Write;
    let mut child = command.stdin(std::process::Stdio::piped()).spawn()?;
    let (pipe, input) = (child.stdin.take(), input.to_string());
    // Its own thread: a child that fills its output before it reads must not wait on us.
    std::thread::spawn(move || {
        if let Some(mut pipe) = pipe {
            let _ = pipe.write_all(input.as_bytes());
        }
    });
    Ok(child)
}

/// The text on `input`, less the one final line ending (`\n` or `\r\n`) a
/// shell or an editor adds. Everything else is kept as it came.
pub fn read_text(mut input: impl Read) -> Result<String, String> {
    let mut bytes = Vec::new();
    input
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read the text from standard input: {}", e.kind()))?;
    // The error is dropped, not shown: it owns the bytes.
    let mut text =
        String::from_utf8(bytes).map_err(|_| "the text on standard input is not valid UTF-8".to_string())?;
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    if text.trim().is_empty() {
        return Err("standard input held no text".to_string());
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("PLUM KETTLE"))
        }
    }

    #[test]
    fn the_text_is_kept_as_it_came_less_one_final_line_ending() {
        let read = |s: &str| read_text(s.as_bytes()).unwrap();
        assert_eq!(read("  first\n\nlast  \n"), "  first\n\nlast  ");
        assert_eq!(read("one\r\ntwo\r\n"), "one\r\ntwo");
        assert_eq!(read("a blank line after\n\n"), "a blank line after\n");
        assert_eq!(read("no newline"), "no newline");
        assert_eq!(read("--stdin and --top-k 3 are words here"), "--stdin and --top-k 3 are words here");
    }

    fn argv(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_flag_may_come_first_for_the_commands_that_take_text() {
        let first = |a: &[&str]| flag_first(argv(a));
        assert_eq!(first(&["k", "--stdin", "research", "--limit", "5"]).unwrap(), argv(&["k", "research", "--limit", "5", "--stdin"]));
        assert_eq!(first(&["k", "--stdin", "inbox", "send", "a", "say"]).unwrap(), argv(&["k", "inbox", "send", "a", "say", "--stdin"]));
        assert_eq!(first(&["k", "--stdin", "ask", "--stdin"]).unwrap(), argv(&["k", "ask", "--stdin"]));
        assert_eq!(first(&["k", "recall", "x"]).unwrap(), argv(&["k", "recall", "x"]));
        for no in [&["k", "--stdin", "forget"][..], &["k", "--stdin", "inbox", "serve"], &["k", "--stdin", "remember", "--batch"]] {
            assert!(first(no).unwrap_err().contains("no text"), "{no:?}");
        }
    }

    #[test]
    fn fields_are_read_and_a_bad_object_is_not_repeated() {
        assert_eq!(ask_fields(r#"{"text":"hi","recall_query":"boats"}"#).unwrap(), ("hi".into(), Some("boats".into())));
        assert_eq!(ask_fields(r#"{"text":"hi"}"#).unwrap(), ("hi".into(), None));
        let m = inbox_args(r#"{"text":"a = b","n":3}"#).unwrap();
        assert_eq!((m["text"].as_str(), m["n"].as_str()), (Some("a = b"), Some("3")));
        for bad in ["PLUM", "[\"PLUM\"]", r#"{"text":"PLUM""#, r#"{"text":7,"x":"PLUM"}"#, r#"{"text":" ","recall_query":"PLUM"}"#, r#"{"text":"PLUM","recall_query":7}"#] {
            assert!(!ask_fields(bad).unwrap_err().contains("PLUM"), "{bad}");
        }
        assert!(!inbox_args("[\"PLUM\"]").unwrap_err().contains("PLUM"));
    }

    #[test]
    fn nothing_usable_is_an_error_that_does_not_repeat_what_came() {
        assert!(read_text(&b""[..]).unwrap_err().contains("no text"));
        assert!(read_text(&b" \r\n\t\n"[..]).unwrap_err().contains("no text"));
        let e = read_text(&b"PLUM KETTLE \xff\xfe"[..]).unwrap_err();
        assert!(e.contains("not valid UTF-8") && !e.contains("PLUM"), "{e}");
        let e = read_text(Broken).unwrap_err();
        assert!(e.contains("cannot read") && !e.contains("PLUM"), "{e}");
    }
}
