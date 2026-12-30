//! `--stdin`: the text of a `remember`, `recall` or `search` from standard
//! input instead of the argument list.
//!
//! An argument list is readable by every account on the host for as long as
//! the process runs, and a store that takes seconds to load keeps it there for
//! seconds. The argument form is unchanged; `--stdin` is for a caller whose
//! text must not be shown.
//!
//! No message here carries any part of the text: a caller may log what a
//! failed command printed.

use std::io::Read;

/// The flag, the same for every command that takes text this way.
pub const FLAG: &str = "--stdin";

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
