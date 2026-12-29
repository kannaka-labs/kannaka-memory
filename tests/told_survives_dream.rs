//! A whole dream, with the merge on, over near-identical notes. What she was
//! told comes through word for word; the same notes without the label merge.
//! Its own process, because the merge is switched on by environment.

use kannaka_memory::openclaw::KannakaMemorySystem;

const TOLD: &str = "[Provenance: told to me at 2026-12-29T05:49:00.000Z by an AI assistant] ";

/// Store twelve notes that differ by one word, dream three times, reload, and
/// return how many are still there word for word.
fn survivors(label: &str) -> usize {
    let dir = std::env::temp_dir().join(format!("told-dream-{}", uuid::Uuid::new_v4()));
    let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
    let notes: Vec<String> = (0..12)
        .map(|n| format!("{label}kannaka-memory was released; the notes say what changed and why it changed for her, part {n}"))
        .collect();
    for note in &notes {
        sys.remember(note).unwrap();
    }
    for _ in 0..3 {
        sys.dream().unwrap();
    }
    sys.save().unwrap();
    drop(sys);
    let sys = KannakaMemorySystem::init(dir.clone()).unwrap();
    let kept = sys.all_memories().unwrap();
    let n = notes.iter().filter(|t| kept.iter().any(|m| &m.content == *t && m.amplitude > 0.0)).count();
    let _ = std::fs::remove_dir_all(&dir);
    n
}

#[test]
fn what_she_was_told_survives_three_dreams_word_for_word() {
    std::env::set_var("KANNAKA_CONSOLIDATE", "on");
    std::env::set_var("KANNAKA_MERGE_UNDER_BELIEF", "1");
    std::env::set_var("KANNAKA_NATS_URL", "nats://127.0.0.1:1"); // announces nowhere
    let labelled = std::thread::spawn(|| survivors(TOLD)); // two stores, side by side
    let plain = survivors("");
    assert!(plain < 12, "control: without the label some must merge, or this proves nothing ({plain}/12 left)");
    assert_eq!(labelled.join().unwrap(), 12);
}
