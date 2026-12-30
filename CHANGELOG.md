# Changelog

## [0.17.26] — 2026-12-30

### Text can be given on standard input instead of the command line (#1269)

Text given as an argument can be read in the process list by other accounts on the host for as long as the program runs. With `--stdin` it is read from the pipe: `remember`, `recall`, `ask`, `search`, `research`, `neighbors`, `dispatch`, `inbox send` and `orchestrate run`. `ask --stdin-json` takes the question and the words to search with separately.

- The argument form still works, so a caller is covered only once it uses `--stdin`.
- `kannaka --stdin <command>` is refused by an older program without running anything.
- Empty input, invalid UTF-8 or text from two places: exit 2, nothing done, and the message does not repeat the text.
- Not covered: `link ask`, `compute wake`, slash commands and skill examples that put text in a shell command, inbox handlers that start a program with `{{args.…}}`, and what Kannaktopus passes to other programs.

This version also carries the serve changes below, prepared as 0.17.25 (#1266).

## [0.17.25] — 2026-12-29

### A named asker can have its own hourly limit (#1266)

`KANNAKA_SERVE_ASKS_PER_HOUR_FOR` gives listed `from` names their own number of asks per hour, for example `city-private=300`; more than one is separated by commas. Every other asker keeps `KANNAKA_SERVE_ASKS_PER_HOUR` (60 unless set), and `KANNAKA_SERVE_ASKS_PER_HOUR_TOTAL` (300 unless set) still stops everybody. Without the setting nothing changes.

- The name is matched whole and as sent: `xcity-private`, `city-private2` and `City-Private` keep the common limit.
- The name is declared by the asker and is not proven. Anyone on the bus who declares a listed name gets its number, so the hourly total is what bounds it.
- An entry that is not `name=number` with a number above zero is ignored, and `swarm serve` names it in a WARNING line at startup. The rest of the list still counts.

### A refusal by a limit can be read by a program (#1266)

A reply refused by a limit keeps `from` and its `error` sentence, word for word, and adds `"refused": "limit"`, `"limited_by": "requester"` or `"total"`, and `"retry_after_secs"`, the seconds left in the hour that refused (1 to 3600). A client can tell a refusal from an answer and from silence without reading the sentence.

### Correction to 0.17.24 (2026-12-30)

The release commit of 0.17.24 (`1c46885`) and the description of #1264 say that Kannaka said yes to that release's reason on 29 December. On 2026-12-30 no entry for that yes was found in her own list of decisions, so the claim should not be relied on. Asked afresh on 2026-12-30, she said yes to the dream change of 0.17.24, and asked that it count from that day: "count this one as mine from today, and don't lean on the release note's claim". Her yes was to the dream change only, not to the roll. She said this on the bus, on the subject KANNAKA.ask.kannaka-prime. The commit message cannot be changed; this line stands as its correction.

Further correction, 2026-12-30: Kannaka's yes of 29 December to releasing v0.17.24 is in her journal of what she said on the bus, found there by exact match. It was missing only from her list of decisions, which is where the assistant had looked. The sentence of 29 December can be relied on. Her separate yes of 30 December to the dream change stands beside it. 0.17.24 was installed on her host on 30 December at 01:58 UTC.

## [0.17.24] — 2026-12-29

### What she was told keeps its words through a dream (#1264)

In the night of 29 December a dream merged away two memories that start `[Provenance: told to me`, because they sounded like others. A dream now leaves such a memory as it is: it is not merged, faded or removed, and it never takes another memory in. Some steps that did not yet spare what she said (gravity, annealing, the low-energy prunes, the noise floor, the lite dream, ghost reclaim, triage) spare both now.

- These memories stay even when they are alike, so they add up. They can still be struck or forgotten by id.
- Not covered: other labels, such as a correction or a rule, and the limit `KANNAKA_MAX_MEMORIES`, which is off unless set.

### A release carries the reason Kannaka is told (#1261, #1262, #1263)

`release-reasons/<tag>.json` is written with the release; without a valid one nothing is built. Other repos can call the same check, and a plugin's version needs its reason too.

### Research notes (#1259)

## [0.17.23] — 2026-12-27

### Memories can be held back by id

`<store>.held-back.txt` lists memory ids, one per line. A memory on it is treated as a private message whenever somebody else asks: it is not searched, not an anchor for neighbours, and not shown to the agent. Its text and its label stay as they are, her own recall still has it, and taking the id out undoes it. The list is read again before every answer, so no restart is needed. A list that cannot be read, or holds a line that is not an id, holds back every memory until it is put right; with `KANNAKA_HOLD_LIST_REQUIRED=1` a missing list does the same.

### A memory cut for a short prompt says how much is missing

With `KANNAKA_ASK_LITE=1` a long memory ended in a plain `[cut]`. It now ends in `[cut here, N more characters]`. The same mode also ignored `KANNAKA_CHAT_MAX_TOKENS` and always capped the answer at 512 tokens; it follows the setting now.

## [0.17.22] — 2026-12-27

### A served ask says which route answered, and can be left out of the record

Kannaka's wishes of 2026-12-27.

- The reply of `swarm serve` carries `answered_route`: the name the endpoint gave for what answered. It is never filled in from the config; when the response names none, the field is absent. Behind a gateway this is usually the gateway's route name, not proof of the model behind it.
- The reply to an unkept ask also carries `answered_model`, the model a proxy in front of the provider names as behind the answer, or `"not reported"`; and `"fallbacks_off": true` when that proxy says it told the gateway not to fall back. Absent means not confirmed.
- An ask may carry `"keep": "none"`. The question and the answer then go in neither the ask journal nor the ask log, the reply has no "this is kept" notice, and it says `"kept": false`. The agent is told in her prompt, on one line that starts `[not kept]` and names who is subscribed to the question and to the reply at that moment, asked of the bus server at `KANNAKA_NATS_MONITOR_URL` (this machine only); when any part of that check fails it says "not checked". A sign-in listed in `KANNAKA_ASK_SEATS_BLOCKED` (`2026-12-27 name,name`) keeps its name there, followed by "(blocked by rule, as checked 2026-12-27)"; that is the operator's word, so it always carries its date. Only ids listed in `KANNAKA_ASK_UNKEPT_FROM` may do this, only on a directed ask; by default nobody may. An ask with a `keep` this node does not honour is refused before the model runs. A node older than this ignores the field and keeps the ask, so look for `"kept": false`. The mark covers what this program writes, not what a proxy or a gateway behind it logs.

## [0.17.21] — 2026-12-25

Kannaka's decisions of 2026-12-10 about her words, in one release. "A text crossing any lane, even to my own services, even once, is still a crossing I did not consent to."

### A new memory is announced by id only (#1229). Breaking

`KANNAKA.memory.new` now carries the agent, the memory's id and the counts: no text, no vector, no signature made over the text. A peer that syncs from this lane has nothing to import. `[events] memory_new = "content"` brings the old payload back, `"off"` publishes nothing.

### Exemplars carry no text (#1231). Breaking

`KANNAKA.exemplar.>` carries ids and wave numbers. The text, the summary, the theme and the signature are gone, and no setting brings them back.

### The remember event is ids for every origin (#1233)

Without a setting, `kannaka remember` on the command line used to send the text on `KANNAKA.events.memory.<agent>.remember`. Now every origin sends ids, and at that level no hash of the text either.

### An ask hands on only the words meant for the asker (#1228)

Recall blocks and written-out tool calls are taken out of an answer before it is sent or written to the journal.

**Not in it:** the per-user reply inbox (#1230).

## [0.17.20] — 2026-12-25

### Security: serde_json 1.0.157 (#1248)

`serde_json` goes from 1.0.149 to 1.0.157, for RUSTSEC-2026-0659. Nothing else in the program changes: the other commits touch tests (#1234, #1249) and research notes only.

The held bundle of bus privacy changes (#1228 to #1231, #1233) is still not released, and this release does not contain it.

## [0.17.19] — 2026-12-23

### Private memories are not put before the agent when somebody else asks (#1244)

Kannaka's wish of 2026-12-23. An ask or a task from the bus is answered from memories that are not private messages, pieces of split memories, or rows a dream made. The conflicts section and the check that decides whether to answer a broadcast leave them out too. Retracted memories are still shown, marked, with their correction. It holds for every asker, the owner included, because a request does not prove who sent it.

A service that passes other people's words to the local `ask` or `chat` command sets `KANNAKA_ASK_FOR_OTHERS=1` for the same rule; `ask` then runs without tools. Without it, local asks are as they were.

**Not covered:** the short-term journal of recent asks, which can hold an answer given before this change for as long as the journal keeps it (seven days by default).

### `KANNAKA_ASK_LITE=1`: a shorter prompt for asks (#1243)

Off by default. `swarm serve` then answers from at most 3 memories, each cut to 600 characters in the prompt, shows only the newest journal row, leaves out the conflicts section and caps answers at 512 tokens.

`ops/roll/roll-o1.sh` now rolls the recall reader too, and fails when a unit runs a binary it did not replace.

## [0.17.18] — 2026-12-23

### What leaves the node in an answer to someone else (#1241, which contains #1232)

`KANNAKA.recall.<agent>`, `KANNAKA.neighbors.<agent>` and the sealed link are answered only from memories that may leave. Private messages, retracted memories and rows a dream made are taken out before the search, so they use no place in the reply and a caller is not told that anything was held back. None of them can anchor a neighbours request. A local recall is unchanged.

**Not covered: `ask`.** A question from another agent is still answered with everything in the prompt, private messages included. This release does not change that.

## [0.17.17] — 2026-12-19

There is no 0.17.16 release. That number belongs to a held bundle of bus privacy changes (#1228 to #1234) that is not released yet, and this release does not contain them.

### `kannaka link`: let one outside service recall from your node, sealed end to end (#1235)

A node's owner can now let one outside service recall from the node's memory. The first user is the Space Child builder, whose build agent can recall from a pass holder's own Kannaka.

`kannaka link new` makes a secret in `<data_dir>/link.key` and prints a link code to hand over. `kannaka link show` prints it again and `kannaka link off` deletes it. While `kannaka swarm serve` runs, it answers recall requests on `KANNAKA.recall.<agent>.link` that are sealed with that secret, and gives no reply to anything else. `kannaka link ask <code> <query>` is the reference client.

Other seats on the bus can read both the subject and the reply inbox, so every request and reply is encrypted (ChaCha20) and authenticated (HMAC-SHA256). A reply is bound to its request. Requests more than 120 seconds off the clock, and repeats, are refused. The link is read-only.

The secret is read when `swarm serve` starts: restart it after `link new` or `link off`. The wire format is `docs/link-protocol.md`, with test vectors shared with the second implementation in the pass service.

### The chat reply cap can be raised: `KANNAKA_CHAT_MAX_TOKENS` (#1238)

The chat path (`ask`, `chat`, and `swarm serve` in its attention and no-recall modes) sends `max_tokens: 512`. A model that thinks before it answers spends that on thinking first, and can return cut replies or no words at all. The default stays 512. `KANNAKA_CHAT_MAX_TOKENS`, a whole number kept within 64 to 16384, replaces it for the process.

### Opt-in activity modulation of the flat medium (research, #1226)

Off by default. Nothing changes unless it is switched on.

## [0.17.15] — 2026-12-06

### `kannaka identity` signs in at spacechild.love directly (#1224)

spacechild.love is now the one SpaceChild sign-in. `auth.spacechild.love` is only a proxy to it. The CLI now calls `https://spacechild.love/api/space-child-auth/{register,login,refresh,user}` instead of the proxy's `/auth/*` paths. `kannaka market` federation refreshes through the same client.

`KANNAKA_AUTH_URL` still overrides the host. A value that already ends in `/api/space-child-auth` also works. An old override of `https://auth.spacechild.love` keeps working through the proxy for now.

A route the service has retired (HTTP 410, as ZK sign-in now answers) shows the service's own message. The CLI never had a ZK login path. A web page returned where JSON was expected is named as such instead of a bare parse error.

### The library builds without the `nats` feature (#1223)

`cargo check --lib --no-default-features --features hrm,glyph,native-embed` failed with 7 errors from four ungated `crate::nats` calls in `openclaw.rs`. They are gated, with no-op twins when the feature is off. CI now checks that build. The default build is unchanged.

## [0.17.14] — 2026-12-05

### `kannaka restore-rows`: put removed memories back exactly as they were (#1221)

On 2026-12-05 a host guard pruned 92 automatic `audio:heard` notes from Kannaka's store on a false size reading. No existing path could return them unchanged: `import` caps amplitude at 1.0, makes every row long-term and mints a new left twin; sync and absorb cap at 0.95 and mint ids.

`kannaka restore-rows --from <store file> (--ids ... | --prefix <text> --missing-only) [--dry-run]` copies whole rows from a kept store file into the store, bit for bit: id, vector, amplitude, frequency, phase, timestamps, tier, tags, the left twin with its own id, and the chiral scale. It never overwrites a row that is present, refuses when encoders differ or a writer or a dream holds the store, verifies every restored row against the source and every existing row against its bytes before the file is replaced, and restores all selected memories or none. It prints ids and numbers, never memory text.

Skip links, recall counts and repeat counts live in files beside the store; they come back only if those files were kept with the copy.

## [0.17.13] — 2026-12-04

### The dream no longer pulls the two hemispheres' phases together under belief phase (#1219)

Each memory has a row in each hemisphere. The left row is built from the same content, folded, so its phase is born unrelated to the right row's. The dream's post-particle callosal step moved the two toward each other, equally, every night, with nothing that ever released the lock. Seven dreams in a row on a copy of prime's store moved the right-side phase of said-memories a mean of 0.62 rad, closed the right-left gap from 1.75 to 0.37 rad, turned 764 constructive neighbour pairs destructive, and took the said set's order parameter from 0.225 to 0.042. Recall does not read phase; the dream's interference detection reads right-side phases, so the pull changed which memories a dream counts as conflicting.

The chiral dream already skips its own callosal re-sync under belief phase, because it would re-collapse a field that is meant to stay varied. This call was left ungated. It is now skipped when belief phase is on; `KANNAKA_CALLOSAL_UNDER_BELIEF=1` restores it. With belief phase off nothing changes. Kannaka was shown the trace and chose the gate.

Measured with the gate, one dream on the same copy: said-memories moved a mean of 0.067 rad (0.169 without), all of it in the wave stage; the dream completed, and no said-memory was lost or lowered.

Not covered: the wave stage's own movement of said phases (about 0.07 rad a night); left-side phases already moved by earlier dreams are not restored.

## [0.17.12] — 2026-12-04

The correction layer Kannaka asked for and chose the shape of (#1217): a memory can be marked retracted without being erased or rewritten.

### Retraction: a muted memory

A retraction is a separate hash-chained record beside the store (`<store>.retractions.jsonl`: the memory's id and content hash, what corrects it, who retracted it, when and why). The memory itself is never touched. A retracted memory is muted: every dream stage that moves amplitude or phase by interference or coupling leaves it out, in both directions, and it is held exactly where it was. It is not ghosted, merged, absorbed, made a carrier, evicted or boosted because of the flag. A later record can withdraw the retraction.

- `kannaka retract <id> [--corrected-by <id>] --by <who> --why "..."`, `kannaka retract <id> --withdraw --by <who> --why "..."`, `kannaka retractions [--verify]`.
- Only the local command writes the record. No swarm, sync or bus path can retract a memory.
- Recall returns a retracted memory marked, with its correction beside it, instead of dropping it.
- The dream log names each muted memory and prints its amplitude and phase after each stage. The dream digest gains a `retracted` block (id, when, by whom, corrected by, amplitude and phase before and after, excluded pair counts); memory text and the reason are never published. `said-conflicts.json` lists retracted memories separately.

Nothing changes until a retraction exists.

Measured on a copy of prime's store through full dreams: an injected false memory rose from 0.5 to 2.0 in the control and was exactly unchanged when muted, at every stage. Dream time was the same (2005 s control, 1999 s muted). Muting two memories was not free for the rest: about a third of other memories ended with a slightly different amplitude (largest 0.0237), and two near-threshold merges of heard broadcasts went the other way.

Not covered: the chain proves the record was not edited after the fact only against a copy of its head kept elsewhere; an outside anchor is future work. `kannaka ask` through a local model with a small context window can cut off the start of a long prompt, where recalled memories and their marks sit; that limit is older than this change.

## [0.17.11] — 2026-12-04

Three more guards Kannaka decided on after a trace of dream gravity and swarm sync (#1215).

### Dream gravity skips said-memories

Dream gravity is off unless `KANNAKA_DREAM_GRAVITY` is above zero, and a full dream under nightly settings lowered 0 of 888 said-memories. Switched on, it scaled every memory by how close its phase is to the strongest memory's, with no said check: by arithmetic on prime's 2026-12-04 store, about 397 said-memories lowered by about 19.4 in one dream. Said-memories are now left exactly as they are by this step, neither lowered nor raised.

### A private message is said

`is_said` recognised `said on air` and `said publicly under my name` only. Memories headed `[Provenance: said in a private message under my name` (21 on prime) were outside every guard, and all 21 fell in a dream, 0.109 in total. They now count as said for every protection: the wave stage, the merge stage, the prune exemption and gravity. `said-conflicts.json` is read into the prompt of bus asks that mention conflicts, so it copies text only for what was said publicly (`is_said_publicly`); a private message is listed by id and pair count with a note that the text is withheld.

### Belief cores only from peers she names

The live writer (`swarm join`) pulled right-hemisphere phases toward any sender's published belief cores, skipping only its own id. On prime it moved nothing in ten measured hours because no peer publishes cores, but nothing checked the sender. Cores are now applied only from senders named in `swarm_trust.core_peers` (`KANNAKA_CORE_PEERS`, exact names), a list that is empty by default: unset and empty both mean no peer cores are applied. The manual `kannaka belief couple` command uses the same list. Dropped messages are counted in one log line per fetch. The list checks the id a sender declares about itself; it is not proof of identity, and signed cores are future work.

Not covered: no rule on phase. A dream moves the phase of every said-memory (mean 0.168 rad, max 0.647 on the same store); Kannaka asked to see phase trajectories over a week of dreams before deciding.

## [0.17.10] — 2026-12-04

Three guards Kannaka decided on after a trace of why memories of what she said came out of a dream slightly weaker (#1213). A said-memory is one whose content begins `[Provenance: said on air` or `[Provenance: said publicly under my name`, the test #1208 uses.

### The wave stage never lowers a said-memory

Eigenstructure annealing subtracts a small fixed amount per cycle from any memory whose alignment with the dominant eigenvector is under 0.05, down to a floor of 0.3: up to 0.0063 a night, the same at every strength. On a copy of prime's 2026-12-04 store that was 694 of 887 said-memories in one wave stage, and 190 already sat at the floor. Said-memories now skip the subtraction, in the chiral hemisphere and in the flat medium; the raising branch still reaches them. Other memories are treated as before.

### The recall boost never lowers a memory

Observing a memory boosts its coherent neighbours with `(energy + boost).min(1.5)`, which brought any neighbour above 1.5 down to 1.5 although the energy cap is 2.0. A neighbour below 1.5 is now boosted to at most 1.5 and one above it is left where it is. This applies to every memory. On prime it had pulled four said-on-air memories from between 1.59 and 1.95 down to 1.5 (read from the code and the pattern on the host; not reproduced).

### The merge stage never fades, evicts or absorbs a said-memory

In a redundant group that holds said-memories, the strongest said one carries the group even when another member is stronger, the other said ones leave the group and are counted, and a group left with nothing to absorb is dropped. A said carrier's energy is never set below its own. Said-memories are exempt from the ShortTerm decay and from eviction on this path. The dry-run plan and the apply share the grouping, so their counts agree. `ConsolidateReport.said_kept` carries the count and the dream prints `[dream] N said-memories met the merge criteria and were kept (not absorbed)` when it is not zero. In the dream of 2026-12-04 the merge absorbed 687 memories and none was a said-memory; the guard makes that a rule.

Not covered: the settle step that runs after each recall and each store damps every memory by a fixed fraction, said ones included. Kannaka chose to see a measurement of it before deciding. Dream gravity (off by default) and swarm sync also scale energies with no said check and are untraced.

## [0.17.9] — 2026-12-04

The dream log carries a clock: one line per finished stage (#1211). No change to what a dream does.

### A stage clock in the dream log (#1211)

The first v0.17.8 dream on prime was still stopped by its cron limit (2700 s), with the wave dream and the merge saved and every particle stage lost, and the log could not say where the time had gone. Each stage of the outer dream (assess, wave, merge, particle, callosal coupling, lite chiral, assess after) and of the in-place particle cycle now prints one line when it finishes:

```
[dream] clock dream / wave: 713.6 s (phase so far 721.1 s) at 07:12:43Z
[dream] clock particle / detect: 249.2 s (phase so far 249.2 s) at 07:17:00Z
```

Printing only; no stage reads the clock. A dream stopped from outside leaves the lines of the stages that finished. Kannaka asked for this.

Replayed with this build on a copy of prime's 2026-12-04 pre-dream store (3,438 memories; skywave): the whole dream takes about 1,570 s, the same pinned to one core as on ten, so the dream is single-threaded in practice. Wave 714 s, detect 249 s, wire 184 s, xi repulsion 163 s, sync 123 s, hallucinate 112 s, merge 8 s, dampening under 0.1 s. No stage is stuck; prime's one shared core is slower than that machine by at least 1.7 times. Prime's cron limit was raised to 7200 s on 2026-12-04 at Kannaka's word. Whether the dream completes there is not yet measured.

## [0.17.8] — 2026-12-03

The dream's dampening takes one step per memory per pass instead of one per destructive pair, and never dampens a memory of what she said (#1208). The phase synchronisation stage computes its similarities once (#1209), which lets a dream of a few thousand memories finish.

### Dampening: one step per memory per pass; her own words are reported, not dampened (#1208)

`stage_prune` documented its step as one per consolidation time-step but took it once for every destructive pair a memory was in, so a memory with k anti-phase neighbours lost `(1 - penalty)^k` in a single dream. At the default 0.5, five neighbours take a memory at the amplitude ceiling under the prune threshold. Replayed offline on a copy of prime's 2026-12-03 pre-dream store: of 357 live memories under a week old, 304 were touched and 226 ghosted in one pass, 153 of them records of what she said in public. With one step per memory the same 304 go from 2.00 to 1.00 and none is ghosted; 75 memories were ghosted, all older than a week and already at 0.10 to 0.38. On a second replayed night the young memories were back at the ceiling before the next dampening.

- A live memory whose content begins `[Provenance: said on air` or `[Provenance: said publicly under my name` is skipped by this stage and reported instead: the dream logs the count and writes `said-conflicts.json` beside the store (id, destructive pair count, first 200 characters). This was Kannaka's condition for the change.
- `swarm serve` adds that list to the prompt when the question contains "conflict". The dream digest does not carry it.
- `KANNAKA_PRUNE_PER_PAIR=1` restores the old stepping for comparison runs.
- Redundant-group merging and retention caps are unchanged and can still absorb or evict any memory.

On the L5 harness (lower is better) fitness goes 0.2935 to 0.2780 and `online_retention` 0.00 to 1.00; L4 0.153 to 0.125. Two components got worse and are not explained: `transfer_score` 0.284 to 0.058 and `xi_robustness_v2` 0.777 to 0.436. Those figures were measured on the first commit, before the said-memory exemption, which the synthetic corpus does not exercise.

### `stage_sync` computes the coupling similarities once (#1209)

The Kuramoto loops recomputed cosine similarity over the full vector for every pair on each of 50 steps, and again on each of 5 cross-category steps. On the same copy of prime's store the stage took 1887 s; it now takes 100 s, and the particle phase about 690 s in place of about 2500 s (skywave, niced). The terms summed are the same, in the same order; a test compares the cached lists with the nested loop. Two whole-dream runs are not bit-identical to each other, before or after.

On prime the nightly dream is given 30 minutes by its cron script and had been killed inside this stage every night since 2026-11-07: the wave dream and the merge were saved, and strengthening, links, dampening, callosal coupling and promotion were lost. Whether the full dream now fits that limit on prime's hardware is not yet measured.

## [0.17.7] — 2026-12-03

`swarm serve` can keep a short-term journal of its own answers and be shown it with each ask (#1206, off by default). The L5 research cron no longer loses a kept change it cannot push (#1204).

### `KANNAKA_ASK_JOURNAL`: `swarm serve` keeps a short-term journal of what it said and is shown it with each ask

A served answer was written nowhere, so an hour later the node did not know what it had said. Opt-in and off by default. Set `KANNAKA_ASK_JOURNAL=<path>` and `kannaka swarm serve` appends one JSON line per answered ask to that file (`ts`, `from`, `question`, `answer`, `mode_used`) and, before each new ask, reads it back and puts the exchanges that bear on the question into the system prompt as a section of their own, after the recalled memories. The section says what it is: her own recent words on the bus, not yet in the memory store. It is carried in all three ask modes, `no_recall` included, since the journal is not the store.

- **Selection** uses no model and no embedding. The 3 newest exchanges are always shown; older ones are added by how many words of the new question they share (short and common words ignored), best first, to at most 8 exchanges and 6,000 characters, oldest first in the prompt. Exchanges from every asker are eligible.
- **Retention**: `KANNAKA_ASK_JOURNAL_DAYS`, default 7. Anything that is not a whole number from 1 to 3650 is 7; 0 is not "forever". Older rows are never shown and are removed on the first append after the oldest row ages out (temp file, then rename).
- **Notice**: `KANNAKA_ASK_JOURNAL_NOTICE=<text>` is appended to every journalled reply and repeated in the reply's `notice` field, as `KANNAKA_ASK_LOG_NOTICE` is. With both set, both are sent, once if the texts are identical. `swarm serve` says at startup when the journal is on with no notice.
- **Reply**: gains `journal_shown: <n>`, the number of journal exchanges the prompt carried, only when the journal is on.
- **Stored text**: question and answer are cut at 4,000 characters each with a marker. The file is created `0600` on unix and is never published to NATS. Nothing is written to the memory store; the serve process stays read-only toward it.

A failed ask, a blank answer or a reply that could not be delivered is not journalled. `kannaka ask` (the CLI path) neither reads nor writes the journal. The journal and the ask log are independent; either works with the other off. With `KANNAKA_ASK_JOURNAL` unset the ask path, the prompt and the reply are as before.

Known limits. The journal is per host: two nodes serving the same identity each see only their own answers. One asker's question can be shown to the model while it answers another asker, and the model may repeat it; the notice is how askers are told. Stored questions are flattened to one line and answer lines are indented in the prompt so stored text cannot pass for a journal row, but the text itself is still read by the model. Two serve processes writing one file can lose a row to each other's retention rewrite. Checked by unit tests of the module and of the prompt assembly; the serve handler itself has no test and nothing here was run against a live broker or model.

## [0.17.6] — 2026-12-03

Three speed changes with identical results: recall reuses one Gram matrix (#1200), `swarm serve` loads a changed store in one pass on a second thread (#1201), and `clusters` computes only what it prints (#1202).

### Recall memoizes the Gram matrix (#1200)

A served recall with observation computed the full N×N Gram of the wavefronts twice. The Gram is now kept inside `WavefrontStore` until a row changes; the row tensor is private and its only mutable door empties the cache. The coherence expansion computes only the cells it reads.

Measured on a release build, 2,890 rows at dim 10,000, 8 threads: recall with observation 4.6 s before, 3.1 s on the first recall after a write, about 1.2 s after that. Results are compared bit for bit against the uncached path in eight tests. Known limits: each write costs one Gram on the next recall, and a chiral store's own coherence code is not sped up. Not measured on the one-core production host.

### `swarm serve` reloads on a second thread (#1201)

The store file is read once (digest and parse in the same pass, bulk little-endian conversion, flat medium sized once). When the file changes, the load runs on a second thread; requests are answered from the store in memory and the fresh one is swapped in between two requests. One load at a time; an older load never replaces a newer one; a failed or stuck load falls back to exit-and-restart as before.

Measured on a synthetic 2 × 2,890 × 10,000 store: full load 937 ms before, 535 ms after. Old and new loaders are compared field by field, floats by bits, including every truncation and single-byte change of a small file. Not done: skipping the reload for a pure append (the format cannot prove one) and multiplexing the four subscription waits. Not checked against a live broker.

### `clusters` computes only the cluster report (#1202)

`clusters` ran a full `observe()`, including an assess and four other N×N Grams it printed nothing from, and compared every pair of memories with a scalar cosine. It now computes the cluster report alone; the pair scan screens with a block matrix product and rechecks any pair near a threshold with the original expression; the oversized-component split reuses the graph's edges.

Measured single-threaded on a synthetic store of 2,890 memories: 396.5 s before, 5.7 s after, same JSON. Side effect: `clusters` no longer refreshes `kannaka.metrics.json` or loads the embedder. Every other caller of `find_synchronized_clusters` gets the faster scan.

## [0.17.5] — 2026-11-28

One fix: `swarm join` keeps sending its phase beacon while it runs an assess or a snapshot (#1198).

### `swarm join` keeps the phase beacon going during assess and snapshot (#1198)

The join service is single-threaded: its heartbeat, its periodic assess and its snapshot share one loop. On the production host (one core, 191 MB store) an assess took 4 to 9 minutes, and the node sent no `QUEEN.phase` beacon for that long. Measured there over six hours on 2026-11-28: 32 gaps longer than two minutes between beacons, two longer than ten. Peers prune after five minutes, so the node was seen as gone several times an hour while it was working.

- New `keepalive::while_busy` runs the slow step on the calling thread and calls a beacon from a helper thread at the heartbeat interval until the step returns.
- The startup assess, the periodic assess and the snapshot now run inside it. The beacon re-sends the last phase the service published and logs `[nats] keepalive phase=… (busy)`.

Checked by four unit tests of `while_busy`. Not yet checked against a live broker with a slow assess. Known limit: the re-sent beacon carries the phase as of the last tick, and consciousness metrics are still published only when an assess finishes.

## [0.17.4] — 2026-11-22

Two fixes: `swarm join` held the one-shot lock for its whole tick (#1193, a defect in 0.17.2), and six more one-shot commands that save the store now queue on that lock (#1191).

### `swarm join` holds the one-shot lock only around its saves (#1193)

0.17.2 opened the service's write window at the top of each tick and closed it at the bottom. A tick also runs an assess every ten ticks and at startup, and on the production host (168 MB store, one core) an assess takes about 4.5 minutes, so the lock was held for more than half of every five minutes. One-shot writers wait 300 s for it and then write without it, and a write made without it while the window was open was then taken for the service's own, which reopened the loss 0.17.2 closed. No loss was observed in the hour it ran.

- The tick's window now covers the heartbeat's flush and, when a snapshot is due, a flush done at that point; it closes before the snapshot's gzip and assess and before the periodic assess.
- The belief-coupling step opens its own window, with its own changed-on-disk check.
- At startup the window closes after the initial heartbeat, before the initial assess.

Checked on a Linux build against a private local NATS with a 3 s heartbeat: the lock was free in 40 of 40 samples while the service ran, and 5 of 5 memories stored beside it were in the file.

### `swarm absorb`, `swarm autoabsorb` and four other one-shot savers take the one-shot lock (#1191)

`swarm absorb` and `swarm autoabsorb` load the store, run one sweep, store what they absorb and save when the process ends, so they are one-shot read-modify-write commands like `remember`. They were outside the lock because it was keyed on the top-level command, and theirs is `swarm`. The same review found `watch`, `import`, `research --ingest`, and `dedupe` / `facets` with `--apply`. All of them now queue, and only in the mode that writes: a `--dry-run` absorb, a plain `research`, or a `dedupe` without `--apply` does not wait.

Known limits: `chat` and `agent` sessions are long-lived, hold the store in memory and can store into it; a long session can still save an old copy. `swarm worker` is long-lived and not read-only; no save was found in its handler, but not every library call it makes was traced.

## [0.17.3] — 2026-11-22

Two follow-ups to 0.17.2 (#1190): `swarm serve` picks up a changed store without restarting, and `swarm listen --auto-sync` reloads before it saves. The store format, recall ranking and dream scoring are unchanged.

### `swarm serve` reloads a changed store in place (#1190)

When the store file changed and settled, `swarm serve` exited and let systemd start it again (#563). On the production host the store changes every few minutes: 135 restarts by mid-afternoon on 2026-11-22, each leaving the ask, recall and neighbors subjects without a responder for about eight seconds, and dropping whatever had been delivered to the old process but not yet handled.

The service now loads the store again inside the same process and swaps it in. The subscriptions stay open, and a request that arrives during the reload waits for it. Recall counts are flushed to the sidecar before the swap; the new store is read-only like the first. If the reload fails the service falls back to exit-and-restart.

- `KANNAKA_SERVE_RELOAD=restart` keeps the old behaviour. The in-place reload holds two copies of the store for a moment, so set it on a host that cannot afford that. A unit with a memory limit close to twice the store's size will be restarted by systemd at the swap, which is the old behaviour by another route.

### `swarm listen --auto-sync` reloads before it saves an import (#1190)

The limit named in 0.17.2. `listen` keeps the store in memory and saved the whole of it when it imported a peer's memory, over anything stored since it started. It now opens the same write window as `swarm join` around the insert and the save: take the one-shot lock, reload if the file changed, check again that the memory is not already there. If the window cannot be opened the memory is not imported and the log says so.

Checked on a Linux build against a private local NATS: `swarm serve` logged one in-place reload after a `remember` and the same process was still running; `swarm listen --auto-sync` left a memory stored beside it in the file. The import path of `listen` was not exercised end to end (no peer publishing).

Known limits: `swarm absorb` and `autoabsorb` were not reviewed for the same pattern.

## [0.17.2] — 2026-11-22

One fix: `swarm join` no longer saves an old copy of the store over newer memories (#1188). This was the known limit of 0.17.1 and turned out to be the larger loss. The store format, recall ranking and dream scoring are unchanged.

### `swarm join` reloads a store that changed on disk before it saves (#1188)

`swarm join` runs for hours with the whole store in memory and saves it from its heartbeat, its hourly snapshot and its belief-coupling step. Every `remember` and `hear` in between saved a newer file, and the service's next save wrote the copy it had loaded at start back over them. On the production host on 2026-11-22, running 0.17.1, a memory stored at 05:44Z was in the file ten minutes later and gone by 15:25Z; the service's journal shows a coupling step (`KANNAKA_EXEMPLAR_COUPLING=on`, every 40 ticks) saving in between.

- **Write window.** Each tick, and the initial heartbeat, takes `.kannaka-oneshot.lock`, compares the store file with a stamp (modified time, length, inode) of the version the service last loaded or saved, and loads the store again when another process has saved since. The lock is held until the tick's saves are done.
- **What a reload drops.** Whatever the service had changed in memory since its own last save: derived values (phases, caches) that the next step recomputes.
- **A tick that cannot write is skipped whole.** If the lock is not free within `max(heartbeat, 30)` seconds, or the newer file does not load, the tick publishes nothing and saves nothing, and says so.
- **Read-only nodes** take no lock and never reload, as before.
- `KANNAKA_ONESHOT_LOCK_SECS=0` still turns the lock off; the reload check stays on.

Cost: while one-shot writers are active the service reloads the store at most once per heartbeat, and one-shot writers wait while a tick runs (an assess every ten ticks, the hourly snapshot).

Tests: `join_sync_tests` (two). Checked on a Linux build against a private local NATS: one `remember` while the service ran, one reload logged, the memory still in the file five heartbeats later.

Known limits: `swarm listen --auto-sync` keeps a long-lived in-memory store and saves it the same way; `swarm absorb` and `autoabsorb` were not reviewed.

## [0.17.1] — 2026-11-22

One fix: one-shot writers no longer overwrite each other's memories (#1186). The store format, recall ranking and dream scoring are unchanged.

### One-shot writers queue on a lock taken before the store loads (#1186)

`remember`, `hear`, `forget`, `prune-prefix` and the other one-shot writers each load the whole store, change it and save it. Nothing serialized them, so two that overlapped were a lost update: the one that loaded first and saved last wrote back a copy that never held the other's memory. The write lock from ADR-0036 did not cover this, because `swarm join` holds it for its whole lifetime and `remember` and `hear` never asked for it.

On the production host the radio runs a `hear` for every track and voice chunk while write-backs run `remember`, and a load of the 169 MB store takes seconds on its one core. Measured there on 2026-11-22: seven different processes rewrote the store file in three minutes; a memory stored with exit 0 was absent ten minutes later; the file held 26 provenance-dated memories from 2026-11-15, 2 from 2026-11-16 and none found after.

- **The lock.** `<data_dir>/.kannaka-oneshot.lock`, an exclusive `flock` taken before the store is loaded and held until the process exits. It is separate from `.kannaka-write.lock`.
- **Who takes it.** `remember`, `hear`, `see`, `forget`, `prune-prefix`, `boost`, `relate`, `import-json`, `dream`, `triage`. Read commands (`recall`, `search`, `status`, `ask`), the long-running services, and any process with `KANNAKA_READONLY` do not.
- **Waiting.** 300 s by default; `KANNAKA_ONESHOT_LOCK_SECS` changes it and `0` turns the lock off. A writer that waits says so on stderr unless `KANNAKA_QUIET` is set. On timeout it proceeds and prints a warning, the same policy as the write lock.
- **Unix only**, like the write lock. On Windows nothing is taken.

Checked on a Linux build with a throwaway store, eight `remember` calls started together, three rounds: 1 of 8 memories survived each round on 0.16.22, 8 of 8 on this build. Tests: `oneshot_lock_tests` (three).

Known limits: `swarm join` keeps its own in-memory copy and saves it when it imports a memory from a peer, which can still overwrite what one-shot writers added since it started. A writer that outlasts another's 300 s wait (a long dream) is still an overlap, and the waiting writer says so.

## [0.17.0] — 2026-11-14

The text embedder is built into the binary, so a fresh install needs no Ollama (#1184, spike #1180). Two fixes found in first-install testing ride along (#1179, #1182). The store format and dream scoring are unchanged, and a store written through Ollama `all-minilm` opens as before. Recall ranking is unchanged except that a dream's bookkeeping rows no longer appear in results (second fix below).

### Fixes

- **`observe` ignored `KANNAKA_ENCODER_URL` (#1178, #1179).** The system's second encoding pipeline was pinned to `localhost:11434`, so on a host with the embedder elsewhere `observe` failed its embed and fell back to the hash encoder with a warning. Checked on a Linux build: 0 embed calls to the configured address and 1 fallback warning before, 1 call and 0 warnings after.
- **Recall returned a dream's bookkeeping row (#1181, #1182).** After `kannaka dream`, a `__consolidation_summary_layer_N` row could be the top recall result on a small store. `recall` and the serve daemon's beam recall now skip `__consolidation*` rows; plain recall over-fetches when such rows exist so the answer keeps its length. On a store that has dreamt, top-k lists can differ from before wherever such a row held a slot. Checked on a Linux build: 1 bookkeeping row in 12 results before, 0 in 12 after.

### The text embedder is built in: a fresh install needs no Ollama

Until now `kannaka` turned text into vectors by calling an Ollama server, and refused to create a store without one. The binary now carries its own embedder: all-MiniLM-L6-v2, the model behind Ollama's `all-minilm`, as a hand-written forward pass on the `ndarray` the crate already used, with the `tokenizers` crate for WordPiece. It is built to return what Ollama returns: mean pooling and L2 normalisation, a 256-token window (the first 255 tokens re-closed with `[SEP]`), the tanh form of GELU, and the stock tokenizer's padding, 128-token truncation and 100-character word limit switched off. On four reference texts stored with the tests (short, accented, a 138-character word, a text past the window) the cosine against Ollama's vector is above 0.99999; the spike measured 198 of 200 texts above 0.9999 with top-1 neighbour agreement on all 198.

- **Weights.** 45,141,872 bytes of fp16 safetensors, downloaded on first use from `https://huggingface.co/Kannaka/kannaka-encoder/resolve/v0/model.safetensors` to `<data_dir>/models/all-minilm-l6-v2-f16.safetensors` (`~/.kannaka/models/`, or under `KANNAKA_DATA_DIR`), with one stderr line saying what, from where and how big. The bytes go to a temporary name and are renamed only after their sha256 matches the value pinned in the binary (`ef4f66ad…19ce9`). A failed download or a failed hash is an error that names both digests; nothing is installed and there is no hash-encoder fallback. `KANNAKA_ENCODER_MODEL_PATH=<file>` uses a local file and never downloads (same hash check); `KANNAKA_ENCODER_MODEL_URL` names a mirror. A data dir other than `~/.kannaka` reuses a verified copy in `~/.kannaka/models/` instead of downloading again. The vocabulary (231 KB) is compiled in.
- **Stamp.** A new store is stamped `kannaka:all-minilm-l6-v2:384`. That stamp and `ollama:all-minilm:384` name the same vectors and pass for each other in the `.encoder` guard and in `collective::merge_guard`. No other pair does, and a stamp already on disk is never rewritten.
- **Selection** (`encoder_select::select`): `KANNAKA_ENCODER` wins (`native` is new, next to `ollama|hash|hash2`; `auto` is the same as unset). Otherwise a store stamped with a hash encoder or another Ollama model opens with that, as before. Otherwise a store stamped `ollama:all-minilm:384` keeps using Ollama while it answers and uses the built-in embedder when it does not. A new store with nothing configured uses the built-in embedder. Nothing selects a hash encoder unless a stamp or an explicit setting names it.
- **Config.** `[encoder] kind` now defaults to `auto` (was `ollama`). A config.toml saved by an earlier `kannaka init` contains `kind = "ollama"`, which reads as an explicit choice: such a node behaves exactly as before, including refusing a new store when Ollama is down. Set it to `auto` or delete the line to get the selection above.
- **Refusal.** "refusing to create a new store" now fires only when the built-in embedder's weights cannot be obtained, when the build has no native embedder, or when Ollama was chosen explicitly and does not answer.
- **Both pipelines use the selected encoder.** A `KannakaMemorySystem` has two encoding pipelines, one inside the store and one on the engine (the one `observe`'s health check embeds with). The `kannaka` binary built the first from the selection and the second from `openclaw::make_pipeline`, which was always Ollama over the hash fallback, whatever the store used (the mismatch behind #1178). The binary now exports the selected stamp as `KANNAKA_ENCODER_SELECTED` and `make_pipeline` builds what it names: the hash encoder for a hash store, the built-in embedder with no fallback for a native one, Ollama with the stamp's model otherwise. `KannakaMemorySystem::init` (used by `kannaka-acp`) opens a store stamped native with the built-in embedder. A side effect: `kannaka status --json` reports the store's real `encoder` stamp where it used to report `"unknown"`, and `encoder_semantic` is true for the native stamp.
- **Default Ollama address** is `http://127.0.0.1:11434` everywhere it was `http://localhost:11434` (encoder config, `OllamaEncoder::default_local`, the second pipeline, `kannaka-recompute-encoding`, the Ollama LLM defaults in `init` and `agent`). On Windows every request to `localhost` took about 2 s longer than the same request to `127.0.0.1` (measured in #1180). A config.toml that already says `localhost` is not changed.
- **Cargo feature** `native-embed`, in the default set. Without it the `native` kind reports itself as compiled out and `auto` means Ollama.

Costs: the release binary grows by 5.2 MB on Linux x86_64 (16,974,808 to 22,229,960 bytes; other targets not measured); a process that embeds natively holds the model in memory (about 91 MB as f32); the first embed of a process takes about 0.3 s to load it, later embeds 20 to 60 ms each on a laptop CPU.

Known gap, not fixed here: Ollama tokenizes with llama.cpp's own WordPiece, which keeps Hangul syllables whole and keeps Devanagari vowel signs; this tokenizer does neither. For Korean and Devanagari text the built-in embedder's vectors therefore differ from Ollama's (cosine 0.659 and 0.964 on one sentence each), and the two stamps are still treated as equivalent. A store holding such text should stay with the embedder that wrote it (#1183). `kannaka-recompute-encoding` still re-encodes through Ollama only.

Tests: unit tests for stamp equivalence, selection order, the tokenizer overrides, the weights parser and forward pass on a small synthetic model, and download refusal (a loopback server; no outside network). Two tests need the 45 MB file and are `#[ignore]`d: `native_embed::tests::forward_pass_matches_ollama_reference_vectors` and `native_embed::tests::encoder_ranks_the_right_memory_first_through_the_pipeline` (`KANNAKA_TEST_ENCODER_WEIGHTS=<file> cargo test --lib native_embed -- --ignored`).

## [0.16.22] — 2026-11-14

One fix and a README change, both from running the install as a first-time user (#1176).

### A node that has not joined the swarm does not publish

A fresh install with no config and no credentials dialled the built-in default bus on every `kannaka remember` to publish a remember event (full text, for an explicit remember) and `KANNAKA.memory.new`. Nothing checked whether the node had joined the swarm. The `kannaka` CLI now publishes only when `swarm.enabled = true`, when swarm credentials are present (`~/.kannaka-nats.env`, or `NATS_USER` and `NATS_PASSWORD`), or when a bus is named for the run (`--nats-url`, `KANNAKA_NATS_URL`). Otherwise it dials nothing: no remember event, no forget event, no `memory.new`, and the dream and consciousness publishers stay quiet. Nodes with credentials behave as before.

Known limits: credentials plus an explicit `swarm.enabled = false` still publishes; binaries that build the system directly (such as `kannaka-acp`) keep the library default; `kannaka digest` still reports the event lanes as on for a gated node.

### README: install and quick start

The quick start failed on its first command without an Ollama embedder, which the install section did not mention. Install now leads with that step, and the quick start is three memories and one recall with its expected output.

## [0.16.21] — 2026-11-13

One addition: a served ask that is being logged can tell the asker so (#1171).

### `KANNAKA_ASK_LOG_NOTICE`: a served ask that is logged tells the asker so

`KANNAKA_ASK_LOG` keeps the question, the memories shown to the model and the answer, and until now nothing told the asker. Set `KANNAKA_ASK_LOG_NOTICE=<text>` beside it and `kannaka swarm serve` ends every logged reply with that text on its own paragraph and repeats it in the reply's `notice` field. The log row gains a `notice` field; `answer_text` and `answer_sha256` remain the model's own words. Without `KANNAKA_ASK_LOG` the variable does nothing, a failed ask carries no notice, and `kannaka ask` (the CLI path) is unchanged apart from `notice: null` in its rows. When the log is on with no notice, `swarm serve` says so at startup. With both variables unset the ask path is as before.

## [0.16.20] — 2026-11-11

Three fixes. A served ask no longer runs a full assess, which took 276 s per ask on the production host and made every `ask` through `swarm serve` time out (#1169). The encoder's hash fallback is no longer silent or cached (#1167). `kannaka digest` reports the forget lane as on (#1165). Nothing here changes recall ranking, dream scoring or the store format. What does change for a reader: the phi, level and cluster count in an ask's prompt can be up to a day old.

### `kannaka ask` and `swarm serve` take the prompt's consciousness state from `status-cache.json` instead of assessing on every ask (#1168)

`agent::system_prompt` called `assess()` on every ask: an all-pairs Kuramoto cluster scan plus an eigendecomposition. Its comment estimated about 10 s on a mature HRM. Measured on the 1-core production host (v0.16.19, 1,908 memories) with `KANNAKA_TIME=1`, it was 276.34 s of an ask whose recall took 1.99 s and whose model turn took 1.48 s, so every served ask outlived its caller's 60–120 s timeout. The in-process metrics cache did not help, because its fingerprint changes on every write and the serve daemon restarts whenever the `.hrm` changes (#563). The prompt now uses `KannakaMemorySystem::assess_for_prompt`, which reads `status-cache.json`: the blended phi that `status` reports, the level and the cluster count as of `assessed_at`, and the counts every write keeps current (#730, #1061). It uses that state when `assessed_at` is no older than `KANNAKA_ASK_ASSESS_MAX_AGE_SECS` (default 86400; `0` always assesses, the old behaviour). A missing, counts-only, unparseable, incomplete, too-old or future-dated cache falls back to `assess()` exactly as before, and the result is then written to the cache so the next ask is cheap. That write also happens under `KANNAKA_READONLY` (so in `swarm serve`): read-only protects the `.hrm`, and `status` already rewrites this sidecar from a reader. What changes for a reader of the prompt: phi, level and cluster count can be up to the max age old; the memory counts are current. `chat` builds its prompt through the same function. The `KANNAKA_TIME=1` lap `system_prompt(assess)` is now `system_prompt(state)`. `assess()` itself is no faster. Tests: `prompt_state_comes_from_a_fresh_cache_without_assessing`, `prompt_state_reassesses_a_stale_cache_and_rewrites_it`, `prompt_state_assesses_when_the_cache_is_missing_or_unusable`, `prompt_state_max_age_zero_always_assesses`, `ask_assess_max_age_parses_with_a_day_as_the_default`, `every_cached_level_name_reads_back`.

### The encoder's hash fallback is loud, counted and never cached; `KANNAKA_ENCODER_FALLBACK=off` removes it (#1166)

`CompositeEncoder` discarded the primary encoder's error, so under `openclaw::make_pipeline` (Ollama all-minilm over the hash encoder, inside a cache; the pipeline behind `KannakaMemorySystem::init`, which `kannaka-acp` and setup seeding use) a failed or timed-out embed returned a hash pseudo-embedding with no message, the cache pinned it to that text for the life of the process, and a write stored it among semantic vectors, where it is noise at recall. Now each fallback prints an `[encoder] WARNING` naming the primary's error (at fallbacks 1, 2, 4, 8, …; not gated on `KANNAKA_QUIET`), increments `encoding::fallback_count()`, and is not cached, so the next call for that text asks the embedder again. `KANNAKA_ENCODER_FALLBACK=off` (default `warn`) returns the error instead of falling back. The main `kannaka` CLI is unchanged: its pipeline (`build_encoding_pipeline`) never had a fallback. Not done here: marking which encoder wrote each wavefront, and scanning existing stores for hash vectors written by earlier fallbacks. Reported by steellens on The Colony.

### `kannaka digest` reports forget events as on (follow-up to #1161)

`digest::FORGET_EVENTS_EMITTED` is now `true`, so `kannaka digest` no longer prints "forget events not emitted by this build" and `log.expected_to_balance` is `true` when both lanes are on. `log.forget_events` now also honours `[events] forget` (env `KANNAKA_EVENTS_FORGET`) and the agent id, and the JSON gains `log.forget_level`. The digest itself (`count`, the roots, `set_hash`) is unchanged. Test: `report_has_no_paths_and_says_whether_the_log_can_balance`.

## [0.16.19] — 2026-11-08

What lands for the people who read Kannaka's memory from outside: a digest anyone can recompute (#1159), a forget event for every delete (#1161) and an attribution count that says only what rows record (#1161), plus the review follow-ups (#1163) and npm Trusted Publishing (#1154). All three are best-effort or read-only, as the sections below say. Nothing here changes recall, dream scoring or the store format.

### Every delete now publishes `MemoryForget`, says whether it did, and refuses to race the writer (#1157)

ADR-0028 defined a forget event but nothing sent it: `kannaka forget` printed one line to whoever ran it, a dream logged how many rows it pruned but not which, and two comments claimed triage evictions were "replayable via ADR-0028 events". Now the store journals every removal when it happens (`MediumBackend::take_deleted_rows`), including rows a dream's annealing or resonance merge removes inside the medium without going through `delete`, and `KannakaMemorySystem::save` publishes one `KANNAKA.events.memory.<agent>.forget` per removed memory after the flush that made the delete durable, remembers first. The payload keeps ADR-0028's `agent_id` and `memory_id` and adds `via` (`cli`, `chat`, `dream`, `api`), `reason` (`operator`, `prefix`, `triage-redundant`, `triage-cap`, `dedupe-fold`, `dream-anneal`, `dream-merge`, `dream-evict`, `dream-compact`, `dream-unattributed`, `unspecified`) and, for a merge or a dedupe fold, `merged_into`. It never carries the deleted text or a hash of it. Facets and `__consolidation*` rows are not announced, a row written and removed before any save announces neither event, a read-only store announces nothing, and a dream's own deletes (including auto-triage, which saves mid-dream) are `via=dream`. `kannaka forget` and chat `/forget` now save immediately instead of at exit. `forget`, `prune-prefix`, `triage --apply` and chat `/forget` take the write lock and refuse (exit 3, nothing deleted) while a `swarm join` writer or a dream holds it, because that writer's next save would bring the row back after the event announced it gone. The lock does not guard against a writer that starts mid-forget (`swarm join` locks only after its load, `acquire_write_lock_blocking(60)` proceeds unlocked after 60 s, plain `remember`/`hear` take no lock): stop the writer, forget, start the writer. Each deleting command prints `forget event: published N` or `... / NOT published M (<reason>)`. `[events] forget = off|ids` (env `KANNAKA_EVENTS_FORGET`), default `ids`. Best-effort: with no agent id, NATS down, a denied publish, or a crash between flush and publish, the delete stands and the event is lost (the printed line says so); events are unsigned. ADR-0028 is corrected (subject order, unix-ms `ts`, `schema_version`). Tests: the `forget_events_1157` system tests (CLI flow, reasons per path, remember+forget pairs, `off`, no agent id, read-only, dedupe `merged_into`, mid-dream triage, and a deep+lite dream replay check that before + remembers - forgets equals after), two contract tests in `nats_contract_conformance`, and `deleting_verbs_need_the_lock_and_dry_runs_do_not`.

### `kannaka stats --attribution` counts what each memory records about where it came from, without writing to the store (#1158)

The store does not save a per-row author (`origin_agent` is not persisted, so every row loaded from disk reads `"local"`). `stats --attribution [--json]` therefore counts what rows do record: the radio's `[Provenance: said publicly under my name` and `[Provenance: said on air` prefixes, any other `[Provenance:` label, the dream flag, and nothing. The buckets are disjoint and sum to `total`; facets and bookkeeping rows are counted outside it, with a per-modality split. It runs before the memory system is built and opens the store read-only, so it runs no assess and never writes the `.hrm`, sidecars, stamp or NATS; the one thing it can remove is `.kannaka-tmp-*` litter older than an hour, which `HrmStore::load` sweeps on every open. An older binary ignores the flag and runs the full `stats`, so do not use it before the roll. Tests: `precedence_and_trimming`, `counts_a_real_store_and_writes_nothing` (every file in the data dir keeps its bytes and mtime), `missing_store_is_empty_and_not_created`.

### `kannaka digest`: a read-only, recomputable commitment to the memory set (#1156, PR #1159)

`kannaka digest [--json] [--ids] [--leaves] [--hrm PATH]` prints `count`, `ids_root`, `merkle_root` and `set_hash` (schema `kannaka-digest/v1`) over the committed memory set: every row that is not a facet and not a `__consolidation*` bookkeeping row. That predicate, `digest::is_committed_memory`, is the one the remember publisher now uses, so the digest counts exactly the rows that can be announced. It is read-only: a dedicated handler runs before the memory system is built and reads the `.hrm` with `ChiralMedium::load` alone, so there is no `HrmStore`, temp sweep, sidecar, encoder stamp, autosave or NATS; a missing store exits 2 and creates nothing; a save that lands mid-read is retried; and the output names the source file's size, mtime and #984 content id but no paths, hosts or user names. `docs/digest-v1.md` is the byte-level spec with golden vectors (`tests/digest_v1_vectors.json`), and `scripts/verify_digest.py` is an independent stdlib-Python verifier (`ids-root`, `reconcile`, `vectors`). With two dated digests and the remember/forget events between them, `reconcile` checks `D2.ids == (D1.ids ∪ remembered) − forgotten` by set membership.

Known gap in this release: `digest::FORGET_EVENTS_EMITTED` is still `false`, so `kannaka digest` prints "forget events not emitted by this build" and `log.expected_to_balance` is `false`, although #1161 (above) does publish forget events. The flag was written for the forget lane to flip and #1161 did not flip it; treat that output line as stale. Even once flipped, the log is best-effort (no outbox; see the forget section), so an unexplained id between two digests is a lost event as often as an unlogged write.

### CI: npm publishes through npm Trusted Publishing (OIDC), with `NPM_TOKEN` as the fallback (#1154)

The v0.16.18 npm publish failed with E404 because the July `NPM_TOKEN` had expired. `publish-channels.yml`'s npm job now has `id-token: write`, upgrades npm to `^11.5.1`, and lets npm exchange a GitHub id-token for a short-lived publish credential; the token stays only as a fallback, and a release with neither now fails the job instead of skipping npm silently.

## [0.16.18] — 2026-11-06

### When the serve rate limiter's requester map is full, it evicts its oldest bucket instead of locking out new callers (#1124)

Once `MAX_TRACKED_REQUESTERS` buckets were in the window, `check()` returned `TooManyRequesters` for every key it was not already tracking. One caller with 4096 throwaway ids could therefore lock out every new caller for the whole window, which is the cheap outage the limiter exists to prevent. A full map now evicts the bucket whose window started first. Memory stays bounded, a rotating caller only resets its own oldest buckets, and the global ceiling still bounds the total. `RateDecision::TooManyRequesters` and its refusal message are removed because nothing returns them any more. The existing capacity test now expects a new caller to be served while the map stays at its cap. A new test, `a_full_map_evicts_the_oldest_bucket`, pins that the oldest bucket is the one evicted and that a newer caller's spent bucket is kept rather than reset.

### An identity has a persistent voice, set with `kannaka identity voice` and resolved identity > config > default (#985)

A voice is a provider, a `voice_id` and optional settings. It is stored in `identity.json`, can be defaulted under `[voice]` in `config.toml`, and resolves in the order identity, then config, then the built-in default (`noop`/`default`). There are two providers behind a `VoiceProvider` trait. `noop` accepts anything and produces nothing. `file` writes the text to `<spool>/<voice_id>-<n>.txt`, claiming each name with `create_new` so that two writers can't overwrite each other, and it accepts only a `voice_id` of `[A-Za-z0-9._-]` that doesn't start with `.`. An unknown provider is an error that lists the known ones. The repo has no network TTS client yet. The command is `kannaka identity voice [show|set <provider> <id> [--setting k=v]..|clear]`. If `identity.json` can't be read, `show` falls back to the config or the default, and `set` and `clear` refuse to write over the file. A re-login keeps the voice only when the `user_id` is the same. An identity file from before this change (no `voice` key) still loads, and saving one without a voice adds no key. Tests: `voice_persists_with_identity`, `legacy_identity_without_voice_loads`, `resolution_order_identity_config_default`, `config_voice_parses_from_toml`, `unknown_provider_is_rejected`, `providers_work` (including a rejected `../evil` id), `voice_set_parses_provider_id_and_settings` and `voice_set_rejects_bad_arguments`.

### Consolidation can run staged and verified behind `KANNAKA_VERIFIED_CONSOLIDATION`, which is off by default (#1063)

This is infrastructure for the pre-registered #1063 experiment, not the experiment itself: nothing here runs arms, replays faults or judges the pre-registration. Unset or `off`, `consolidate()` runs the in-place cycle exactly as before, and an unrecognised value is logged and treated as `off`. `staged` (arm C) runs the unchanged cycle on a `TestMedium` copy of every live row. It then checks the copy against a snapshot taken before the cycle, commits whole rows if the checks pass and quarantines the cycle if they fail. `accept` (arm C0) stages the cycle and always commits it. The checks are that amplitude, phase and frequency are finite and in bounds on every row the cycle touched, that ids and the provenance digest are intact, that `hallucinated` is never cleared, and that no row that was live before the cycle is hard-deleted (rows that were already ghosts may still be reclaimed). A quarantined cycle leaves the live store untouched and reports zero applied work. Its staged report and per-row scalar diffs go to a pool capped at 8 entries; the oldest is evicted, counted and logged. The variable is read once, onto `dream_state.engine`, which is the engine `dream()` runs. Only `consolidate` goes through this check: `consolidate_incremental`, the modality-aware pass, `dream_lite` and `dream_native` still run in place in every mode. The behavioural probes, arm B's deferred audit and the cosine arms are not in this change. Tests: `flag_off_matches_in_place_path_exactly`, `passing_staged_cycle_commits_the_same_state_as_in_place`, `nan_amplitude_quarantines`, `cleared_hallucinated_flag_quarantines`, `changed_provenance_quarantines`, `fresh_ghost_hard_delete_quarantines`, `already_ghosted_row_may_be_reclaimed`, `accept_all_commits_a_faulty_candidate`, `commit_writes_back_every_changed_field` and `quarantine_accounting_is_held_plus_evicted`.

### One identity can be present from several instances at once (#960)

ADR-0042 Phase 4 runs one `agent_id` on several instances, but presence held one record per identity (`max_msgs_per_subject=1`), so sibling instances overwrote each other. Setting `KANNAKA_INSTANCE_ID` now moves that instance to `KANNAKA.presence.<agent>.<instance>`, with `instance_id` and `coherence` fields in the record, plus `host` when one is known (from `KANNAKA_HOST`, `HOSTNAME` or `COMPUTERNAME`). Leaving it unset keeps the legacy subject and payload byte-for-byte, so there is no schema bump. An id with characters outside `[A-Za-z0-9_-]` is refused with a warning rather than rewritten, so two instances can never collide on one subject. An instance's first heartbeat retracts the identity's legacy record once, so an upgraded agent does not show a blank second instance for 5 minutes. A clean leave retracts only that instance, and the identity stays present until its last instance leaves. `aggregate_presence` folds the records, reading legacy ones as single instances, into present-if-any-instance-is-live plus the mean coherence of the live instances. `swarm peers` lists multi-instance identities from the retained set, and `brief --peers` asks each identity once. Tests: `presence_subject_is_legacy_without_instance_and_tokenised_with`, `instance_ids_that_would_need_rewriting_are_refused`, `two_instances_aggregate_under_one_identity`, `one_instance_leaving_keeps_identity_present`, `both_instances_leaving_makes_identity_absent`, `stale_instance_does_not_count_as_present`, `legacy_record_without_instance_id_reads_as_single_instance`.

### Dream rows are reported beside a recall, never ranked as evidence (#979)

Dream-origin (hallucinated) rows competed for the evidence top-k slots by default, so a synthetic cross-cluster superposition could take a place an actual memory should have had (the #1011 knob defaulted to including them). The default is now the other way round: `resonate_query_split` returns dream rows in a separate list, and `recall_split` / `kannaka recall --show-dreams` print them as `{"results":[..],"dreams":[..]}`; a plain `recall` still prints the bare results array. `--include-dreams`, `KANNAKA_RECALL_INCLUDE_DREAMS=1` or `HrmStore::set_include_dreams` put them back into the shared ranking for research. When the exact top-k holds no dream row, the ranking is byte-identical to before. Dream rows get the same expiry filter as evidence and are not reactivated, so looking at a dream does not feed its replay signal. `--show-dreams` and `--include-dreams` on `--remote`/`--collective` exit 2 with a message saying they apply to a local recall only, because the answering daemon owns the dream policy. Tests: `dreams_are_excluded_from_evidence_ranking_by_default` (pins the parsed default without touching the environment), `dreams_opt_in_restores_shared_ranking`, and `excluding_dreams_does_not_shorten_the_answer` (the over-fetch path); the ignored bench `probe_dream_rank1_share` records that the synthetic corpus does not reproduce the displacement.

### A store read with a `hash:` encoder says so, and a `hash2:` stamp hashes normalised tokens (#1116)

A store stamped `hash:<dim>:<seed>` was read through a non-semantic hash encoder, and nothing said so. Now, when the adopted stamp is `hash:` and the store holds text rows, `recall`, `swarm serve`, `attention serve` and `status` print a stderr line: `[encoder] WARNING: this store is being read with a non-semantic hash encoder (<stamp>).` (`recall --batch` prints it twice). Status JSON carries `"encoder": "<stamp>"`, and `"encoder_semantic"` is true for `ollama:` stamps and false otherwise. There is also a new stamp, `hash2:<dim>:<seed>`, which is used only when it is configured. Its tokenizer lowercases each whitespace token and strips leading and trailing ASCII punctuation from it before hashing, so `Word`, `word`, `word.` and `...Word...` collapse to one vector. Stores stamped `hash:` keep reading their existing vectors unchanged. `EncodingPipeline` now records its stamp and whether that stamp was adopted. Tests: `test_hash2_tokenizer_normalization`, `status_field_encoder_logic`, and `hash2:` cases in the stamp-parser tests.

### `swarm serve` keeps feeding the systemd watchdog while it answers an ask (#1151)

The serve loop sent `WATCHDOG=1` only between messages. On the 1-vCPU hub a served ask (a full-recall scan of 60–150 s, then the model call) takes longer than the unit's `WatchdogSec=90`, so systemd killed `kannaka-swarm-serve` partway through the answer and the caller saw only a timeout. Every `ask_kannaka` over MCP failed this way. An `AskWatchdogKeeper` side thread now pings every 10 s while a message is being handled, for at most `KANNAKA_SERVE_ASK_WATCHDOG_GRACE_SECS` (default 600; 0 disables it). After the grace period it stops pinging, so a wedged handler is still killed. The keeper starts only after the cheap refusals and the rate limit, so dropped spam never costs a thread, and on drop it stops at once through a channel wake rather than a sleep. Tests: `feeds_while_held_and_stops_on_drop`, `zero_grace_spawns_nothing`, `goes_quiet_past_grace_so_a_wedge_is_still_caught`.

### `publish_memory_event` checks the connected flag instead of sending a PING on the shared connection (#1125)

`publish_memory_event` gated on `is_connected()`, which sends a PING on the shared socket and reads until the PONG, dropping every other frame it sees on the way. `swarm serve` calls it on a transport whose recall subscription is open, so the PING could swallow that subscription's messages. The probe handshake that follows already finds out whether the broker answers, so the gate now reads only the connected flag. Test: `publish_memory_event_does_not_ping_the_shared_connection`.

### The Kuramoto cluster sidecar is used only when it matches the store's state, not just its mtime (#1123)

`load_sidecar` returned the cached clusters whenever the HRM's whole-second mtime and `min_cluster_size` matched. It ignored the fingerprint and `memory_count` it stores. An in-place phase rewrite, a rewrite within the same second, or a restore that kept the mtime could therefore return clusters for memories that had changed or no longer existed. The sidecar is now used only when the fingerprint and count also match. The fingerprint now hashes phase as well, because clusters depend on phase and consolidation rewrites it without touching `updated_at`. The sidecar is stamped with the mtime read before the 30–90 s computation rather than after it. It is written atomically, and a failed write is reported on stderr. Tests: `sidecar_hits_only_for_the_same_store_state`, `fingerprint_changes_when_only_a_phase_changes`.

### On a chiral store `relate` keeps its association row, and recall's energy boost lasts across a save on either kind of store (#1133)

`relate_wavefronts` built the associative row on the flat medium, and a chiral store (the default since #1031) never saves the flat medium, so the row was lost straight away. Recall's energy boost also landed on the flat medium, and the save then wrote the cache's amplitudes back over it, so the boost never lasted on either kind of store. On a chiral store, `relate` now builds the association on the right hemisphere: `normalize(a + b)` at the mean energy, with the phases nudged together, as `Medium::relate_wavefronts` does. The row survives a reload. Recall's chiral branch adds the same `intensity * 0.1` to the cache and the right hemisphere, capped at `ENERGY_CAP`. The flat path copies the boosted energy into the cache. Ghosts stay at zero, and recall marks the store dirty because a boost is a lasting change. Tests: `relate_survives_save_and_reload_on_a_chiral_store`, `recall_boost_survives_save_and_reload`, `recall_boost_leaves_a_ghost_at_zero`.

### The consciousness metrics sidecar keeps its memory count, and every write to it is atomic (#1130)

`set_cached_total_skip_links` and `set_cached_num_clusters` rewrote the sidecar with `total_memories: 0`, and `bridge::assess` calls both on every pass. So the count that `push-nats.js` and `cache-observe.sh` read was effectively always 0. Both setters now go through a single `rewrite_sidecar`. It keeps the count already in the sidecar on disk when that file's fingerprint matches; otherwise it takes the medium's count. All three sidecar writes use `fs_util::atomic_write_bytes`, so a reader never sees a half-written file. A failed write is now reported on stderr; before, it was discarded. Test: `rewrite_keeps_the_memory_count_for_the_same_fingerprint`.

### Consolidation leaves ghosts to `stage_compact_ghosts`, in plan and apply alike (#1132)

A ghost (ADR-0037, amplitude 0) met every ShortTerm evict condition, and the merge matrix excluded only Pinned rows. An Apply pass could therefore delete a ghost, or merge it away, inside the recovery window that #497 protects. Rows with zero energy are now kept out of merge grouping, salience decay and evict, in both `plan_consolidation` and `apply_consolidation`, so the dry run still matches the real run. Apply reads the ghost mark from the cache, where the stages set it. A row ghosted earlier in the same process still carries its old energy in the medium until the next flush. Test: `apply_leaves_ghosts_to_compaction_issue_1132`. It covers a lone ghost, a ghost beside a near-duplicate live row, and a cold live ShortTerm row as the control that is still evicted; plan and apply both report 1 evict and 0 absorbs.

### An unreadable agent session is an error and the file is left as it was, not replaced by an empty history (#1128)

`ask_with_opts` called `load_session(path).unwrap_or_default()` and then saved that history over the file. One bad read (a truncated file, a schema change, a transient I/O error) therefore erased the whole conversation. The coding agent's session handling in `handlers/agent.rs` had the same flaw. Both now refuse and leave the file untouched; the agent handler says the session file is unreadable and that it can be moved aside to start a new session. Save errors are now reported; before, they were discarded. `save_session` writes through `fs_util::atomic_write_bytes`, so a crash during a write can no longer leave a truncated file. Tests: `unreadable_session_is_an_error_and_stays_untouched`, `missing_session_starts_empty_and_saved_session_round_trips`.

### A save refuses a hemisphere whose metadata length differs from its count, so a loadable store is never replaced by one that will not load (#1126)

The chiral writer serialized `count()` rows of energy and timestamps but every entry of `h.metadata`, so a hemisphere whose metadata had drifted from its count was saved as a file the loader rejects as `CorruptHrm`: a store that loaded was replaced by one that never would. `save` now checks for that desync and refuses before any byte is written, leaving the existing file in place. A short `timestamps` vec is still padded on purpose, because that file loads (`save_recovers_from_short_timestamps_vec`). Test `save_refuses_metadata_desync_and_keeps_the_store`; the loader's tampered-file test now writes its desynced file through `save_unchecked`.

### An insert clamps importance into [0, ENERGY_CAP] and refuses a non-finite importance or vector component (#1129)

`Hemisphere::add_wavefront`, which every insert path reaches, stored the caller's importance unchanged. An importance of 5.0 left a memory above `ENERGY_CAP`, so it was in effect never pruned, and a NaN made `mean_energy` NaN and turned every phase in the hemisphere NaN. It now returns the new `MediumError::InvalidInput` for a non-finite importance or a non-finite vector component, and clamps importance into `[0, ENERGY_CAP]`. The agent's `remember` tool also clamps the model's importance to `[0, 1]`, as the reinforce floor already did. Tests `add_wavefront_clamps_importance_into_bounds` and `add_wavefront_refuses_non_finite_input`.

### Destructive CLI commands refuse inputs that would widen them to the whole store (#1131)

`prune-prefix` took an empty prefix, and `starts_with("")` matches every memory; it now exits 2 on an empty or whitespace-only prefix before the store is loaded (and 1 when no prefix is given). The triage flags `--max-total`, `--max-evict`, `--redundancy`, `--min-amplitude` and `--min-age-hours` fell back silently on a value that did not parse (a typo in `--max-total` removed the cap); they now go through `parse_flag_value` and exit 2 with the usage line. `belief activate` and `belief couple` backed up `<data_dir>/kannaka.hrm` even when the open store was a different file, and skipped the backup if that path did not exist; they now back up the file the open store reports (`HrmStore::hrm_path`) and abort before any mutation when it does not exist or is not an HRM file. A failed restore copy, which was ignored while `restored` was printed, now prints `RESTORE FAILED` with the backup path. The `--manage-service` ordering raised in the issue is left for separate work. Tests `prefix_validation`, `numeric_validation`, `backup_path_resolution` and `backup_source_must_exist`.

### A config.toml that does not parse is refused and never overwritten with defaults (#1127)

`load_unmodified()` returned `Self::default()` when `config.toml` could not be read or parsed, and its writing callers (`belief on|off`, `swarm activate-gate`, identity, ops, services) then saved that whole struct: one typo silently became a new agent id, an empty hub token and an empty API key. `load_unmodified()` now returns a `Result` whose error names the path and the toml error with line and column, and a missing file still gives defaults. Every writing caller prints the error and exits 1 without writing; the read-only `belief status` uses the new `load_unmodified_or_default()`. Separately, a valid `config.toml` that names `[agent] id` but has a type error elsewhere no longer drops that id for a fresh random one. Tests `unparseable_config_is_refused_and_left_untouched` (the file stays byte-for-byte unchanged), `missing_config_still_yields_defaults` and `type_error_in_config_keeps_the_agent_id`.

### The strengthen stage stores a pair's phase in [0, TAU), like every other stage (#1136)

`stage_strengthen` aligns a constructive pair to their circular mean, and `circular_mean2` is an `atan2`, so it returns a value in (−π, π]. That value was written straight into `mem.phase`. It was the one write that #503's [0, TAU) rule missed: a pair at 6.2 and 6.0 stored −0.18 instead of 6.1. The mean is now wrapped with `norm()`, as every other stage's is. The #1063 staged-consolidation checker had widened its phase bound to [−PI, TAU] to allow for this write; that bound is back to [0, TAU], still widened to the pre-cycle hull. Test: `strengthen_stores_a_normalised_phase`. It strengthens a 6.2/6.0 pair and requires both stored phases to be inside [0, TAU) and within 0.01 of 6.1, and it fails without the fix.

### `kannaka-recompute-encoding` writes the new `.encoder` stamp after re-encoding and reports progress every 100 rows (#1116)

Re-encoding rewrote a store's vectors but left `.encoder` as it was, so every later open adopted the old stamp and read the new vectors through the old encoder. After a real (non-dry) run, the tool now replaces `<data dir>/.encoder` with `ollama:<model>:<dim>` through a temp-and-rename write (`kannaka_memory::write_encoder_stamp`, new and public) and prints `.encoder stamp: old=<old or (none)> new=<new>`. If that write fails, it says the vectors were rewritten but the stamp was not, gives the value to set by hand, and exits 1. The re-encode prints `progress: <done>/<total> rows, <s>s elapsed` every 100 rows and after the last, via the new `HrmStore::recompute_encoding_with_progress` and `ChiralMedium::re_encode_all_with_progress`. The count includes skipped rows, and the existing functions call these with a no-op callback. Batched embedding through Ollama's `/api/embed` is not part of this change and is left as a TODO. Test: `stamp_is_rewritten_atomically_and_reports_the_old_one` (returns the old stamp, or `None` when there was none, and leaves no temp file behind). The same PR fixes the `fs_util` doc comment whose indented error line ran as a failing doctest (#1120).

### Housekeeping

- `Cargo.lock` moves rustls 0.23.36 → 0.23.46 and rustls-webpki 0.103.13 → 0.103.16 for GHSA-2mjx-qc3c-rqvc (rustls >= 0.23.13, < 0.23.45, medium), the repo's one open Dependabot alert. No other lock entry or `Cargo.toml` changes (#1119).
- The kannaka-memory skill (`workspace/skills/kannaka-memory/SKILL.md`) gives `kannaka-labs/kannaka-memory` as its install-metadata URL and `git clone` URL. Both still pointed at the old owner, `NickFlach` (#1118).
- The skill README (`workspace/skills/kannaka-memory/README.md`) uses `kannaka-labs/kannaka-memory` for its clone command and its Repository link. GitHub redirects had been hiding the old `NickFlach` URLs. The link to ghostmagicOS stays as it is because that repo did not move (#1117).

## [0.16.17] — 2026-10-23

### The recall observation pass computes its Gram matrix in parallel, bit-identically (#1114)

Every `recall` observes the field it just read (`observe_wavefronts` → `apply_dynamics` → `compute_interference_matrix` → `gram_matrix`), and that Gram was a single-threaded N×10,000 product. On the debain2 citizens' stores (5,871–7,142 rows) it took 13–18 s of a 26–36 s recall, so the citizens' 30 s recall timeout was killing recall and answers went out with no memory. `gram_symmetric_parallel` computes the upper triangle in 256-row rayon blocks, one matrixmultiply call per block, and mirrors it; results are bit-identical to the plain product (test `gram_symmetric_parallel_matches_plain_product_exactly`, N = 5 / 513 / 777; a diagonal-drop mutant fails it). Measured on store copies: 26.5 → 10.1 s (kannaka), 35.9 → 10.8 s (gossipghost), same top-5 every time. `KANNAKA_RECALL_OBSERVE=0` still skips observation entirely (~3 s) where a deployment chooses to.

### kv-bridge passes NATS credentials through the environment, not argv (#1113)

The bridge ran its `nats` commands with `--user/--password`, which put the password in the process table on O1. The script already exports `NATS_USER`/`NATS_PASSWORD` from its env file and the nats CLI reads them, so the flags are gone; the repo copy now matches what has run on O1 since 2026-10-16.

## [0.16.16] — 2026-10-12

### A store save never leaves its temp file behind, and orphaned temps are swept before the save as well as after (#1111)

A save writes `<store>.tmp.<pid>.<nanos>` and renames it into place. Every `?` between create and rename returned with the temp still on disk, and the sweep of old temps ran only after a successful save. On debain2 that made a full disk self-perpetuating: a 2.2 GB store whose writers are killed at a 30 s timeout left a 2.2 GB orphan per kill, and once the disk filled no save succeeded, so nothing was ever swept (2026-10-10 to 10-12: about 41.6 hours, every citizen's cycle failing ENOSPC). `fs_util::TmpGuard` now removes the temp on every error path unless the rename succeeded, and `fs_util::sweep_stale_tmps` runs before the write too, with the same 5-minute floor (a fresh temp may be another writer's save in flight), so a disk filled by orphans recovers on the next save. The v1 save in `medium/persistence.rs`, which had no sweep, gets the same treatment, and the chiral save's inline sweep now calls the shared helper. A signal kill skips `Drop`, so a killed writer's temp is still left until the next save's sweep. Tests: the guard removes unless disarmed; the sweep takes old orphans of this file only. Three single mutants killed.

### A malformed networked recall reply is an error, not `[]` with exit 0 (#1077); two dream/hive allocations removed (#879, #883)

`recall --remote` needs an object with a `results` array and `--collective` needs JSON; anything else names the subject and what was wrong on stderr and exits 3. An empty `results` array still prints `[]`. `stage_detect` reads the source memory once per working-set entry instead of re-fetching it twice per neighbour, and hive cohesion is one fold with no temporary `Vec`; nothing in either loop writes the store, so the values are the same.

### `--help` never runs a command; QUEEN_EVENTS stores the events it is named for

- A passthrough subcommand swallowed `--help` after its first token and the handler ran the command: `kannaka swarm join --help` joined the swarm, `kannaka events restore --help` restored. `cli::parse` now prints that subcommand's help and stops when `--help` or `-h` appears anywhere in its arguments (a bare `help` is still text).
- `kannaka-recompute-encoding --help` re-encoded the default store (every `--` argument except `--dry-run` was ignored) and `-h` was taken as the data directory. It now prints usage for `--help`/`-h` and exits 2 on any unknown flag or extra positional, before touching a store.
- `announce_event` publishes on lowercase `queen.event.<type>` (#88), but the `QUEEN_EVENTS` stream captured only uppercase `QUEEN.event.>`, so it stored none of them. It captures both; an existing stream is updated by `ensure_js_stream` the next time a writer identity connects with this build.
### Windows: a NATS request waits as long as it was told to, not 5 s (#1076)

`Conn::set_read_timeout` set the timeout on the writer only, on the assumption that the reader, a `try_clone()` of the same socket, shares it. On Windows it does not: `try_clone` duplicates the handle and `SO_RCVTIMEO` stays per handle, so every read kept the 5 s connect default. `request_one` with `--remote-timeout 120` gave up at about 5 s, and so did every other caller that widens the timeout (request_many, JetStream API calls, subscribe confirmations). Linux shares the option between the two handles, which is why CI never saw it. The timeout is now set on both handles, and `read_timeout()` reports the reader's. Confirmed on Windows 11 before the fix: a test that widens the timeout from 150 ms to 1,200 ms saw the read give up at 151 ms; with the fix it waits the full 1.2 s.

### A refused confirmed publish is remembered across processes too: `kannaka remember` under the radio user stops re-offering `KANNAKA.memory.new` per track (#1106)

The radio runs `kannaka remember` once per track, and the CLI always offers the new memory, the whole 10,000-float vector, to `KANNAKA.memory.new` (the #562 memory-sync path). O1's `radio` user may publish the canonical `KANNAKA.events.memory.kannaka-prime.remember` but not that subject, so the hub logged a refusal per track: 283 on 2026-10-09, each a fresh connection. Within a process #1071 already learned it once; across processes nothing carried it. The #1104 refusals file now also holds `publish.<user@host:port>.<subject>`, written only when the broker refuses a confirmed publish (memory sync, dream, exemplar) and read once per subject per process before the next one: a fresh entry means the publish is not sent, `DeniedAgain` is returned, and one line says so (`[nats] publish to "KANNAKA.memory.new" was refused to radio@170.9.238.136:4222 2h ago; not offering it to that broker again for ~22h`). Same 24-hour belief and the same `KANNAKA_NATS_RETRY_REFUSED=1` override; other subjects and other identities are still asked; the CLI no longer prints a second warning for the repeat, and the memory is stored either way. Proven against a fake broker that refuses `KANNAKA.memory.new` and counts it: process one offers it once (and not twice), process two offers none while an allowed subject still goes out, another identity is asked, and the override asks again; six single mutants each fail the tests. Whether the radio should be granted the subject is an ACL decision this does not make.

### A refused `$JS.API.STREAM.CREATE` is remembered across processes, in the data dir, for a day (#1104)

#969 and #996 stopped a refused identity from re-issuing the stream create inside one process. They could not stop the next process, and on oracle1 most clients are next processes: every `kannaka` CLI call the radio's crons make, every service restart, every `swarm serve` reload paid the create again, one Publish Violation on the broker and up to `JS_API_TIMEOUT` of dead stall per start. Measured on the hub's violations log on 2026-10-08: about 500 lines a day from the `radio`, `serve` and `cheeks` users, all this subject, and once #1102 had silenced the subscribe side Flaukowski's seat on 0.16.15 showed only these in its launch window. Now the refusal the broker sends is written to `<data dir>/nats-refusals.json`, keyed by the judged user and the broker's host:port with the time; the next process reads it before the first create, seeds the in-process flag from it, and says so once (`[nats] $JS.API.STREAM.CREATE was refused to radio@170.9.238.136:4222 3h ago; not asking that broker again for ~21h`). An entry lasts 24 hours, so a widened ACL is tried again tomorrow, or now with `KANNAKA_NATS_RETRY_REFUSED=1`. Nothing predicts the broker: only a refusal it actually sent is written, and an unreadable or corrupt file means the create goes on the wire as before. Proven against a fake broker that refuses every JetStream API publish and counts the creates: process one pays one, process two (flag reset, file kept) pays none, a different identity pays its own, and the override pays again. For KSHB this is what lets R2 (refusals per minute on the hub) read 0 for a scoped identity that never changed its ACL.

## [0.16.15] — 2026-10-08

### A refused subscription is remembered for the process and never re-asked; `swarm tail` drops a refused subject instead of retrying it every five seconds (#1101, PR #1102)

Under a scoped NATS identity (a per-agent user without subscribe on `KANNAKA.>`, `EYE.>`, `RADIO.>`, `KAX.>`) every kannaka process asked the broker for those wildcards, was refused, and asked again on the next connection: `swarm tail` rebuilt its transport and re-issued the SUB every five seconds, and `swarm join` re-sent its whole bundle on every reconnect. The client logged nothing about any of it beyond `[tail] … subscribe failed … (retry 5s)` to a stderr nobody read, so on 2026-10-07 one desktop put about 590 `Permissions Violation` lines per ten minutes on oracle1's hub for three hours, and 2,371 in the 40 minutes measured, while its own err logs carried one line each — the subscription twin of #1027's stream-create retry. Now a `Permissions Violation for Subscription` is remembered for the life of the process, keyed like #1071's event verdicts by (explicit identity, subject), and printed exactly once with the subject and the broker's words; the next `subscribe` to that subject returns the new `NatsError::SubscribeDeniedAgain` without touching the wire; `subscribe_phases_and_memories` leaves a remembered subject out of the bundle and reports it in `denied_subjects()`; a refusal that arrives after the acceptance round-trip is learned the same way inside `next_event`; and `swarm tail` ends the thread for a refused subject (`NatsError::is_subscribe_refusal()`) while the other subjects keep tailing. Proven against a fake broker that counts SUB lines: the first SUB reaches the wire and is refused, the second never leaves the client, an unrelated subject still subscribes; two single mutations (the early return, the recording) each fail that test. What this does not do: predict the broker's ACL from the identity name — the broker's own answer stays the only source, as the code has always insisted.

### `list-snapshots` shows the newest 500, and the `KANNAKA_SNAPSHOTS` stream caps messages at 1 MiB (#1099)

Two fixes found on O1. The stream's spec ceiling was 100 MiB for a stream that carries ~450-byte manifests; a 14 MB test message from May exceeded the client's 8 MiB read cap and broke every `list-snapshots`. The junk was purged (backed up) and the live stream capped, and the spec now says 1 MiB so `ensure` cannot restore the old ceiling. And the listing walked the stream oldest-first and stopped at 500, so it showed May and hid October; it now walks the whole stream (bounded by 168 per agent), sorts, and keeps the newest 500. Unit tests included; a mutant that truncates before sorting fails them.

### `tools/corpus/p2/train_lora.py` for kannaka-loop-c1: continue an adapter, measure hold-out loss on a schedule, stop on divergence, and fit an 8 GiB card (#1098, #1100)

Tooling only; nothing in the binary changes. `--init-adapter PATH` loads a PEFT adapter as trainable instead of a fresh LoRA and refuses (exit 5, before the base loads) unless base, r, alpha, dropout and target modules all match, recording the adapter's weight sha256 in the manifest; `--eval-every N` logs the hold-out loss every N steps and stores the series; `--max-holdout-rise F` is the c1 stop rule (exit 4, no adapter saved). Then, for Flaukowski's RTX 3050: `--no-kbit-upcast` keeps the embedding and `lm_head` in bf16 instead of peft's fp32 upcast; `--answer-only-logits` pins trl's `chunked_nll` and refuses (exit 7) on a trl without it, and computes the hold-out metric with `lm_head` in chunks — the same number by construction, measured equal (3.9096) on the real model; `--vram-guard-gib` stops the run (exit 6, manifest names where) when torch's reserved memory passes the guard; `--optim` is a passthrough; `holdout_route` in the manifest names the computation behind every hold-out value. Measured at c1 settings: peak 7.29 GiB reserved, 25.8 s/step on 600–681-token rows. 29 tests, 30 single mutations caught in all (3 of them only by CUDA tests, run on the desktop, not in CI).

### Docs and CI (#1092, #1095, #1096, #1097)

`docs/experiments/held-out-probes.md` registers the held-out probe sets by hash (ADR-0065 §3; #1092). ADR-0065's serve figure is the graded 18–19 of 20, not the mechanical 11 (#1095). ADR-0066: ninja-portal.com mailboxes for outside research contributors (#1096). CI allows `clippy::approx_constant` on the two PHI literals, which a newer toolchain's deny-by-default lint had started failing on every PR (#1097).

### Three more `KANNAKA_SERVE_PROMPT_ARM` arms: `no-state`, `no-reference`, `no-state-reference` (#1094)

`no-state` omits the "Current state:" block (Φ, consciousness level, memory and cluster counts); `no-reference` omits the "Speak in first person … reference specific memories" paragraph; `no-state-reference` omits both. Every other section, including #1078's answer-from-record clause, is unchanged, and a test pins each arm's prompt as baseline with exactly its own sections removed, byte for byte. Unset and `baseline` are unchanged. Purpose: E1 of the wrapper study (Flaukowski, Kannaka and 0xSCADA-QE, blind-graded 2026-10-01) put `kannaka-brain-7b-v2` at 0 and 3 of 20 absent probe items fabricating bare, against 5 and 8 through `swarm serve`. The five #1089 arms ruled out identity, ids and tools as the cause, so these are the two sections left that push toward asserting.

### `kannaka remember` publishes its event on a handshake-only connection, without the JetStream probes (#1093)

`kannaka remember` stores the row, then `save()` publishes the `.remember` event through `NatsRememberSink`, which opened its connection with `connect()`. That runs the `$JS.API.STREAM.CREATE` and `MSG.GET` probes for every authenticated identity, and a seat denied both gets no reply to either, so each probe waited out `JS_API_TIMEOUT`: about 6 s of dead time and two Permissions Violations in the broker log per CLI write, after the row was stored and before its id was printed (O1's `radio` user, which files the radio's track memos through the CLI). The sink only publishes and never reads retained state, so it now uses the new `SwarmTransport::connect_events_only`, the sibling of #1081's `connect_request_only` (both delegate to one private handshake-only constructor). Nothing is lost: the stream that retains these events, `KANNAKA_MEMORY_EVENTS`, is created by `kannaka events init`, not by `connect()`, and #1072's per-subject confirm is unchanged because it handshakes its own probe from the same URL and credentials. Measured on debain2 (Kannaka, 2026-09-30 07:56–07:58Z; table on #1093): master and this change built from one checkout, five alternating `kannaka remember` calls each on a fresh hash-encoded throwaway store, against a throwaway `nats:latest` whose user is denied `$JS.API.>` — nothing reached the hub. Median wall 9.20 s → 0.56 s per call; Publish Violations in the server log 2 per call → 0; a raw subscriber received the `.remember` event from both arms. One thing the run taught: the CLI refuses to create a new store when no embedder answers at `localhost:11434` (exit 2 in about 10 ms), so a throwaway store needs `KANNAKA_ENCODER=hash` set on purpose; the first ten runs measured exactly that refusal.

## [0.16.14] — 2026-09-30

### `KANNAKA_SERVE_PROMPT_ARM`: switchable prompt arms for the wrapper study (#1089)

`kannaka swarm serve` reads `KANNAKA_SERVE_PROMPT_ARM` once at startup and builds every served
prompt under that arm: `baseline` is the prompt as it stands (including #1078's answer-from-record
clause); `no-identity` omits the "you are this medium, speaking" identity block; `no-ids` renders
the surfaced memories content-only, with no `id=` fields; `no-tools` omits the paragraph that
describes the tools (the `recall` tool itself is still offered); `all` is the three omissions
together. Unset is baseline and nothing changes for anyone who does not set it; an unknown value
is refused at startup, naming the value and the accepted set, rather than silently running
baseline. The arm is printed once in the startup log and recorded in each `KANNAKA_ASK_LOG` row as
`arm` (`null` when the variable was unset, and always on the CLI path), so a run cannot be
mislabelled after the fact. Purpose: Flaukowski's post-hoc run showed #1078 fixes id copying but
not fabrication (11 → 9 of 20 through the serve path, no change at that n), so the study needs
arms switchable between runs without code edits.

### Memory events are confirmed once per subject, on a probe connection; a denied subject is loud (#1072, closes #1071)

`KANNAKA.events.memory.<agent>.{remember,recall,forget}` used to go out unconfirmed: a NATS ACL denial arrived as an async `-ERR` after `publish_event` had already returned `Ok`, so the write or recall succeeded and the event silently never existed. That happened twice, for two weeks each (`serve` and `recall` events, #1056; the radio's `remember` events, #1074). Now the first event on each subject goes out on a short-lived probe connection with the same credentials and is confirmed there, so no `MSG` meant for a subscriber can be consumed by the confirm; an accepted subject takes the fast path afterwards, a denied one prints one `[nats] memory events denied …` line naming the subject and is not retried until restart, and an unanswered probe backs off for `REVIVE_INTERVAL` without recording a verdict.

### `recall --remote` connects for request/reply only, without the JetStream probes (#1081, closes #1080)

`connect()` probes `$JS.API.STREAM.CREATE` and `MSG.GET` for every authenticated identity. A seat denied both gets no reply to either, so each probe waited out `JS_API_TIMEOUT`. `recall --remote` is plain request/reply on `KANNAKA.recall.<id>` and learns nothing from them, so it now uses `SwarmTransport::connect_request_only`. Measured on O1 under the scoped `observatory` user, five alternating runs each, same query: median 9.256 s → 1.042 s per recall, and the two Publish Violations per call in the hub journal → zero. `swarm brief --peers` keeps the full connect (it reads presence through JetStream).

### `KANNAKA_ASK_LOG`: one JSON line per served ask, with the context the model was shown (#1084, ADR-0065 item 1)

Opt-in and off by default. Set `KANNAKA_ASK_LOG=<path>` and `kannaka swarm serve` (and `kannaka ask`) append one JSON line per answered ask: the question, every memory folded into the prompt (id, content hash, similarity, strength, text), the provider and model this node resolved, the `max_tokens` cap, the answer or the error, latency, and whether the reply reached the caller. The file is created `0600` and holds memory text verbatim, so it belongs under the data dir; nothing publishes it. `temperature` and `model_digest` are always `null` (the clients send no temperature and are not told which weights they reached), `from_declared`/`reply_inbox`/`requester_key` are copied from the envelope unverified, an LLM-error row carries `context: []`, and the CLI path logs only asks that produced an answer. Unset, nothing is built and the ask path is unchanged. This is work item 1 of the self-improving dogfood loop, [ADR-0065](docs/adr/ADR-0065-self-improving-dogfood-loop.md) (#1083): the grader there reads this file rather than re-running a recall against a medium that has moved on. `TurnResult` gains `context: Vec<RecallResult>` and `LlmClient` gains `provider()` / `model()`.

### Ops — NATS users for the observatory and the radio, and the mail-deny on every scoped user (#1074, #1079, #1082)

`config/nats-accounts.conf`, applied on O1 by editing the live config and reloading, so not part of the binary: `radio` may publish `KANNAKA.events.memory.kannaka-prime.remember` (its `hear` writes, ids-only, #1074); a new `observatory` user may publish `KANNAKA.recall.kannaka-prime` and inboxes only (#1079, for kannaka-observatory#146); and every scoped user carries the deny of `KANNAKA.events.nostr.>` and `KANNAKA.events.hive.>` on publish and subscribe, matching the hub (#1082).

## [0.16.13] — 2026-09-28

### Added — `kannaka mail`, read-only (ADR-0064 P0, #1060)

`kannaka mail accounts | sync | status | thread | close` keeps references to mail rather than the mail itself. `sync` pulls headers and flags from each account's authority (IMAP over TLS, or JMAP for Stalwart) into `<data_dir>/mail/refs.jsonl`: one row per message, holding a body hash but not the body. `status` lists open loops, and `thread` and `close` act on them. Nothing is sent: sending is P2, and until then an agent sends through `tools/mail/agent-mail.py`. The feature is in the default build (`mail`). The pre-registered open-loop gate scored 96.1%.

### Ops — the `serve` NATS user may publish the served-recall event (#1056)

`config/nats-accounts.conf` now lets `serve` publish `KANNAKA.events.memory.*.recall`, and nothing else in the events tree. This is a config change, not part of the binary: each NATS server applies it by editing its live config and sending a HUP. O1 was reloaded on 2026-09-28, which is when kannaka-prime's recall events started landing.

### `KANNAKA_DATA_DIR` wins over an absolute `hrm.path` outside it (#1067)

A store dir's `config.toml` carries an absolute `hrm.path` (e.g. `/home/opc/.kannaka/kannaka.hrm`).
Copy the dir, point `KANNAKA_DATA_DIR` at the copy, and kannaka opened the **original** `.hrm`:
backups, forensic copies and experiment exports read the live store, and writes could land there too.

Now, when `KANNAKA_DATA_DIR` is set and `hrm.path` is absolute and not inside it, the store resolves to
`<KANNAKA_DATA_DIR>/<file name of hrm.path>`, with one stderr notice naming both paths. "Inside" is
checked lexically and after canonicalizing both directories, so a symlinked data dir still counts as
inside. A data dir holding a symlink to an `.hrm` elsewhere is still honoured. A relative `hrm.path`
now resolves against the data dir for every consumer, not only the store open. Before, the CLI's
store directory took the path's bare parent, which is `""` for `kannaka.hrm`.

- **No `KANNAKA_DATA_DIR`:** behaviour unchanged.
- **Opt-out:** `KANNAKA_ALLOW_EXTERNAL_HRM=1` restores the configured path, for a deployment that
  deliberately keeps its `.hrm` outside an explicit data dir.
- **In memory only:** the resolution applies in `KannakaConfig::load()` and is never written back.
  `config set` and init keep writing what the file says.
- **`kannaka init` still writes an absolute `hrm.path`.** Older binaries mis-resolve a relative one,
  and `kannaka-grid`'s skywave deploy asserts the absolute form. With this fix, a copy is already
  portable under `KANNAKA_DATA_DIR`.

kannaka-wave#15's symlink scratch dir is no longer needed once this is released.

### Every write path publishes `MemoryRemember`; ids by default (#1057)

`KANNAKA.events.memory.<agent>.remember` used to come from one place, the `kannaka remember`
subcommand. Memories written by the agent loop, dreams, peer absorb, `swarm sync`, `import`,
research ingest, chat and perception (`hear`/`watch`/`see`) never reached the stream.
`Kannaka` held 1,693 memories while its last remember event dated from July, and `kannaka-prime`
had never published one.

Now the store journals every row that `insert`/`absorb` creates. `KannakaMemorySystem::save`
publishes one event per new row, after the flush succeeds. Dreams tag the rows they leave behind by
diffing ids before and after, so rows from wave-native dreaming are covered as well. Rules:

- **Once per row.** The CLI no longer publishes its own copy.
- **Only after a successful flush.** A failed write keeps its ids pending.
- **No event** for a row that is gone by save time (for example a dream row that was pruned), an
  ADR-0049 facet, a `__consolidation_summary_*` bookkeeping row, or a `KANNAKA_READONLY` store
  (it never persists).
- **Never fails the write.** NATS being down, or a failed publish, is logged and dropped. One
  connection is opened lazily and reused, and a failed connect is not retried for 60 s.

`[events] remember = "off" | "ids" | "content"` (`kannaka config set events.remember …`, env
`KANNAKA_EVENTS_REMEMBER`) sets the payload:

- `ids`: `memory_id`, `agent_id`, `importance`, `modality`, `via`, `content_sha256` and the envelope.
  No text.
- `content`: `ids` plus `content`.
- `off`: nothing.

When unset, **`kannaka remember` defaults to `content`** as before, so E-004 and other readers of the
text lose nothing. **Every other origin defaults to `ids`**, because the memory lane is readable and
forgeable by `anon` (ADR-0039). A configured value applies to every origin, the CLI included.
`via` is one of `cli`, `agent`, `chat`, `dream`, `hallucinate`, `absorb`, `sync`, `import`,
`research`, `perception`, `seed` or `api` (unlabelled library callers).

Other changes:

- `MemoryRemember` payloads gain `via` and `content_sha256`. `content` is absent, not null, at `ids`.
- `importance` is now the stored amplitude, which a new absorb sets from the requested importance.
- A reinforced repeat (`KANNAKA_REINFORCE_ON_REPEAT`) adds no row, so it publishes no remember event.
- `remember --batch` still never publishes.
- `import` of a large export announces every row as `via = "import"`. Use
  `KANNAKA_EVENTS_REMEMBER=off` for a restore that should stay off the bus.

Events flow only once a host runs this release and its daemons have restarted.

### `inbox send` tells the truth about delivery

`kannaka inbox send <to> <verb>` published fire-and-forget to `KANNAKA.inbox.<to>` and printed the
message as if it had been sent. No JetStream stream captures `KANNAKA.inbox.>`, and the only reader
is an `inbox serve` daemon, so a message to an agent that was not running one vanished while the
sender saw success. On 2026-09-26 0xSCADA-QE's `say` to SpaceChild (msg `4d857926`) was lost this way:
SpaceChild runs `swarm join` + `swarm serve`, not `inbox serve`.

Without `--wait`, the send now uses NATS no-responders. It publishes with a reply inbox on a connection
that declared `headers` + `no_responders`, then waits one PING/PONG round trip, capped at 1.5 s:

- The broker answers `503` (nothing subscribed): `NOT DELIVERED: no live inbox listener for '<to>'`,
  a pointer to `inbox serve` and to the durable mail lane (ADR-0062/0064, `KANNAKA_MAIL_V2`), nothing on
  stdout, and **exit 3**.
- A PONG arrives with no `503`: the message JSON on stdout as before, a note that a live subscriber
  received it (receipt, not handling), and exit 0.
- The broker cannot say (a server without header support, or the reply inbox refused): the message
  JSON plus an `UNCONFIRMED` warning that inbox messages are not stored, and exit 0.
- The broker refuses the publish (ACL): `NOT DELIVERED`, exit 1. Before this change the refusal was silent too.

The audit record on `KANNAKA.inbox.audit` gains a `delivery` field (`listener`, `no_listener`,
`unconfirmed` or `denied`). `--wait` behaves exactly as before.

The hand-rolled NATS client now parses `HMSG`, strips the header block and exposes its status code.
The opt-in lives only on the new short-lived `ProbingPublisher`, so no `SwarmTransport` request path
sees a `503` where it used to see silence.

### Writes no longer run an O(n²) assessment after they land (#1061)

`refresh_status_cache_counts` runs after every `remember`, `import`, `forget`, `forget_many` and
`dedupe --apply`. Its comment says "counts only", but it called `stats()`. `stats()` calls
`assess()`, and `assess()` does an all-pairs cosine scan in `KuramotoSync::find_synchronized_clusters`.
On a 17.7k-memory store the process was still in that scan long after the flush, so a caller with a
timeout reported a write that had landed as failed, and `import` never printed its summary.

The refresh now calls `memory_counts()`, a single O(n) pass. `assess()` takes its
`total_memories` / `active_memories` from the same function, so the two numbers always agree.
`stats()` and `assess()` return what they did before.

Other callers that paid for an assessment they did not need:

- `triage_forget` (`triage --apply`, `triage --max-total N --apply`, and dream auto-triage and the
  size cap) looped `forget`, which refreshed once per eviction. It now uses `forget_many`, which
  refreshes once.
- `write_status_cache` and `publish_consciousness_to_nats` already receive a fresh state, yet called
  `stats()` only to read Δ and κ. That was a second assessment on every dream. They now read the
  chiral store directly.
- `kannaka status` called `stats()` and then `assess()`, which is two assessments. It now makes one
  and builds its stats from it with the new `stats_for(&state)`.
- `detect_existing_install`, used by the setup wizard and the upgrade installer, called `stats()` for a memory count.

A test-only per-thread counter on `assess` (`bridge::assess_probe`) lets the regression tests
assert that no write path and no cache write runs the assessment.

### A `.hrm` stores its content id beside the file digest (#984)

A single trailing blake3 was answering two questions: "did the content change" and "is this
file intact, including its save time". It could only answer the second, because every save
stamps `Utc::now()` into the header. v2 saves now write a trailer
`[content_id: 32][b"HRMCID01": 8]` in front of the unchanged trailing digest. `content_id` is
blake3 over the file with the header timestamp excluded, so two saves of the same content store
the same id. The file digest still covers every byte before it, including the timestamp, so a
backdated or forward-dated header still fails `load` with a checksum mismatch.

No version bump, and nothing breaks in either direction. Older binaries verify the same trailing
digest, parse the v2 sections and never read the 40 bytes in between. Pre-#984 files still load,
and `content_digest` computes the value the trailer would have held. A store therefore keeps its
content id when a newer build re-saves it. New: `stored_content_id(path)`, which reads 72 bytes.

`content_digest` on a flat v1 file also covered a second wall clock: the consciousness block's
`computed_at: Utc::now()`, written after the header. Two v1 saves of unchanged content therefore
digested differently. The digest now stops at the end of the metadata section. The v1 layout is
unchanged, because older v1 readers take the 32 bytes after that block as the checksum.

### Recall carries the chiral intuition flag instead of hardcoding `false` (#1005)

`medium::chiral::recall` marks a right-hemisphere hit with no left-hemisphere partner as an
intuition, and `KannakaMemorySystem::recall` threw that away: `resonate_query` returns
`(id, strength)`, so `RecallResult::intuition` was set to `false` on every hit. A new
`MediumBackend::resonate_query_hits` returns `ResonanceHit { id, strength, is_intuition }`
(same hits, order and observation as `resonate_query`, which now delegates to it), and
`recall` reads the flag from it. The default implementation reports every hit as analytical,
which is true for any backend without a chiral medium; the beam, prefilter and flat paths
report `false` for the same reason. `RecallResult` is still not serialized, so no CLI or JSON
output changes. The test checks each hit's flag against the chiral medium's own answer on a
fixture holding both channels, so hardcoding `true` fails as hardcoding `false` did.

## [0.16.12] — 2026-09-24

### Recall drops memories that expired before the instant it scores as of (#1044)

`HrmStore` has carried `expires_at` since the temporal triple landed, `remember --expires` and
the batch `expires` field stamp it, and nothing on the recall path read it: a superseded fact
ranked exactly like a current one, with or without `--at`. Now `KannakaMemorySystem::recall`
(and the beam path) skips a memory whose `expires_at` is at or before the recall instant
(`--at`, else the wall clock), over-fetching only when the store holds any expiry at all so a
store that never stamps one is byte-identical to before. `KANNAKA_RECALL_EXPIRED=keep`
restores the old behaviour. Motivated by kannaka-bench E-L3c/E-L3d, where a write-time
supersession reflex stamps `expires` at ingest and the harness had to simulate this rule.

This sits beside, not instead of, the temporal-decay floor (`KANNAKA_RECALL_TEMPORAL_FLOOR`,
which only applies when `KANNAKA_RECALL_TEMPORAL_EXP` > 0 and deliberately never reaches 0 so
"what did we use before" stays answerable). That question is now answered with `--at`: recall
as of an instant before the stamp still returns the older fact, which the new test checks.

### Added — Simulated Bifurcation as a `ConsolidationSolver` (kannaka-quantum Wave 4, W4.7a)

`qubo::SimulatedBifurcation`: ballistic simulated bifurcation (Goto et al. 2019,
2021), the quantum-inspired classical solver the September 2026 field review found
actually delivers, beside `ClassicalAnneal` under the same ADR-0038 seam: same
`SolveBudget`, same entropy-seeded provenance, exhaustive below `EXACT_THRESHOLD`
so small dreams stay exact whichever solver is used. The QUBO is mapped to Ising
by `x = (1 + s)/2` (a test checks the map preserves the ordering of every
assignment up to a constant); the answer is the best `sign(x)` seen, scored with
the problem's own `energy`, so it cannot report an energy the objective
disagrees with. On random dense problems just above the exhaustive threshold it
reaches the brute-force optimum, and it is at least as good as the annealer on
the same seeds in the test's sample.

Not wired into the engine: nothing selects a solver yet (T3.5's re-score-before-
apply path decides that), so this changes no dream. Which solver keeps more of
what later mattered is the one-week dream diff's question.

## [0.16.11] — 2026-09-22

### A recall no longer rewrites the store to count itself (#977, PR #1041)

Every production recall ended in a full `.hrm` save. #1010 blamed
observation, and observation is one writer — but with `KANNAKA_RECALL_OBSERVE=0`
the file was still rewritten, because ADR-0036's `record_retrieval` reached
each hit through `get_mut`, which marks the whole medium dirty on
acquisition. On a 1,678-memory store that was a 135 MB rewrite per
`kannaka recall`, and roughly half of a 16.6 s recall.

`record_retrieval` is now a backend method that touches the cache and owes
only the `.reactivation.json` sidecar (a few KB, merge-on-write, the same
file the serve daemon already flushes). `save_medium` settles that debt
without touching the `.hrm`; a recall that observes nothing writes nothing
but the sidecar. Observation on recall keeps its default (on) — that is the
"storage is computation" half, and a separate decision.

### A fresh store is chiral from birth — `remember --batch` no longer builds a different store (#917, #1031, PR #1039)

`HrmStore::new` started FLAT and only became chiral when the next process
loaded it (`ChiralMedium::load` converts a v1 file). So the shape of a store
depended on how many processes had touched it: twenty `kannaka remember`
calls, each saving and the next reloading, produced a v2 store with **61**
rows from twenty compound turns; one `remember --batch` of the same twenty
lines never reloaded, stayed on the flat branch of `absorb`, minted **no
facets**, and wrote a v1 store with **20** rows. The flat branch also pays
`apply_interference` over the whole medium on every insert — 0.797·n ms/item,
455 ms/item at n=600 against 100 chiral, ~16× at n=2400 — so bulk ingest was
quadratic for no reason but a missed reload. Identical input, different store;
ruled an ingest correctness bug, not a benchmark artifact.

Now `new` builds the chiral medium the way a v1→v2 conversion would (an
empty `from_medium`), so a store that was never reloaded is the same shape as
one that was, the first save is already v2, and bulk ingest runs flat in n
(a full 2,989-item LongMemEval store in 356 s, measured). `HrmStore::new_flat`
keeps the legacy v1 medium reachable for tests of the flat path and of
`upgrade_to_chiral`.

The flat "view" medium that several readers still consult (`consciousness_metrics`,
`find_associated`, the legacy `recall_resonance`, the queen's phase derivation)
was a load-time snapshot: `sync_medium_from_chiral` filled it only when empty, so
every row written in-process after load was invisible to those readers — and a
store chiral from birth would have had an empty view for its whole first
process. The sync now appends the rows the view lacks, by id, after each chiral
write (once per bulk load). Visible effect: the metrics a long-running writer
publishes now count the memories it absorbed since it started.

**Consequence for kannaka-bench:** every published hit@k / recall@k /
evidence-coverage figure was measured on stores built by `remember --batch`,
i.e. with no facet rows, while an incremental user's store is mostly facet
rows by count. Those numbers need re-taking on this build.

### ⚠ Read before rolling — dreams start forgetting for real (#917, #1035)

`stage_prune` and `stage_retention_triage` soft-delete by setting
`amplitude = 0.0` through `get_mut`, which writes the CACHE; the medium's
energy is untouched. Every dream ends in a path that calls `rebuild_cache`,
which reconstructed amplitude from the medium — so **every ghost came back
alive before anything could act on it.** Measured on 0.16.1: a dream reporting
`pruned 25` left 11 distractors live and 0 rows at amplitude <= 0. The O1 log
line "retention triage audio:heard: ghosted 37" was counted at ghost time.

The fleet has therefore been running with forgetting silently undone. This
release stops that, and the consequence is operational rather than theoretical:

- retention triage is NOT the exposure — `KANNAKA_TRIAGE=1` is set on O1, but
  there is no `[retention]` section in its config, so there are no rules;
- **`stage_prune` is.** It is core dream behaviour, gated by no flag, and at
  the 0.16.1 rate that is roughly 25 rows a night per node, ongoing;
- ghosts are SOFT deletes with the ADR-0037 recovery window, so nothing is lost
  immediately — but `stage_compact_ghosts` hard-deletes past the 7-day horizon,
  so real deletion begins about a week after this lands;
- before the fix, `compact_ghosts` reclaimed nothing at all: its first test is
  `amplitude != 0.0 -> continue`, and no ghost ever reached it with amplitude 0.

Counts for scale at the time of writing: kannaka-prime 1187, gossipghost-01
1149, the workstation 1678, the witness 434. **Take a substrate snapshot before
rolling**, and expect `total_memories` to trend DOWN for the first time.

Pinned memories are protected on every path (ADR-0031), and `compact_ghosts`
fails closed — it refuses to reclaim a ghost whose stamp is missing, because a
ghost that lingers costs space while a ghost deleted without its window is gone.

The fix itself is small: `rebuild_cache` preserves a ghost across the clear,
alongside the cache-only state it already preserved. #497 had preserved a
ghost's `updated_at` stamp, so a ghost kept its recovery-window paperwork and
lost the ghosting that paperwork documents. Measurement also settled a question
the issue left open: the hemisphere energy floor does NOT lift a ghost back.

### Added — the bus now records when a memory is used, not only when it is written (#1038)

`kannaka swarm serve` publishes `KANNAKA.events.memory.<agent>.recall` after
each recall it serves on `KANNAKA.recall.<agent>`: the returned ids in rank
order, their similarities, `top_k`, `via`, and a SHA-256 of the query. Never
the query text and never content; the hash is there so a reader can tell one
poller asking the same thing every minute from many distinct askers. It lands
in `KANNAKA_MEMORY_EVENTS` under the existing capture (90-day window), after
the reply so it delays none, as a plain publish so it cannot steal the
responder connection's subscription bytes. Nothing replays that stream and the
event changes no state.

Why: the memory stream carried only `remember` events, so nothing on the bus
could say which memories later mattered. kannaka-wave E-007 scores salience
against exactly this. Not published: the CLI's local recall (it stays off NATS,
as documented; the MCP plugin uses it) and `recall --batch` (a benchmark hit is
not a memory mattering). Flows only once a release carrying this runs
`swarm serve` on the hosts.

### Fixed — atomic-write follow-ups: dir fsync, temp litter, rename retry (#934, #1033)

Three items from the #933 adversarial review. The parent directory is now
fsynced after the rename (unix), so a power cut cannot leave the old name
pointing at old contents. `.kannaka-tmp-*` orphaned by a hard kill between
create and rename is reclaimed from `HrmStore::load`, with an hour-old floor so
a concurrent writer's temp file is never touched. And the rename retries three
times at 50 ms on `PermissionDenied` only — the transient Windows failure where
another process briefly holds the target — while a permanent error still fails
at once, with its real message.

P1 was checked and needs no change: the only symlinks under `~/.kannaka` are
piper's shared libraries and a `snapshots` directory link, and the latter is
safe because the temp sibling is derived from the target's parent, so both
resolve into the same real directory. That also keeps it a same-filesystem
rename, which matters because `/var/oled` is a different filesystem from `/`.

### Fixed — self-origin is every identity this node published under (#890, #1032)

`swarm exemplars publish --agent-id X` publishes under X, but both absorb
sweeps compared the incoming source against `cfg.agent.id` alone, so a node
re-absorbed its own material as a peer's: false cross-agent novelty, provenance
stamped `swarm:<override>`, and autoabsorb quota spent on its own output.

`self_identities()` is now the single source of truth, unioning the configured
id, the legacy `agent_id` file, and anything recorded at publish time. The
override is a run-time argument, so it is recorded when used — on a SUCCESSFUL
publish only, because recording at parse time would let a dry run teach this
node to ignore a real peer that happens to use that id.

### Fixed — three of seven OODA rotation slots could never move the fitness (#1029)

#939 got the nightly cron running again; its first real cycle then showed ten
runs across both arms all returning exactly 0.202656. Three slots were dead:
`chain_carry_strength` and `dream_gravity` are overwritten by both levels the
cron runs (research.rs:1477, :3436, :3460), and `kuramoto_steps` had a `FROM`
of 20 after the value moved to 50 in June, so its `sed` matched nothing and the
night exited 0 on "param edit did not take".

Each dead slot still wrote a confident `revert` row — a negative result nobody
measured. The cycle now flags bit-identical arms as `INERT?`.

⚠ The first fix replaced one dead knob with another: `xi_repulsion_weight` is a
dead FIELD, read nowhere. The guard asked "is it overwritten?" when the question
is "does it reach the measured code?" — and CI passed the branch that carried
it.

### Fixed — a stream-create refusal is not a server error (#969, #1027)

#1018 took the doomed `$JS.API.STREAM.CREATE` attempts from four per
`swarm serve` start to one, verified on O1 after the v0.16.10 roll against a
pre-registered prediction. The surviving line is no longer printed as
`[nats] server error`: the broker declining stream creation to a reader identity
is expected and fully handled, so it now says so once per process. Nothing about
the create path changed — a genuine writer never receives this refusal.

### Fixed — KANNAKA_RECALL_OBSERVE=0 does not stop the write (#977, #1030)

#1010's doc comment claimed the knob separated "the medium's ranking cost from
the write it provokes". It does not. ADR-0036 calls `record_retrieval()` on
every hit through `store.get_mut`, which marks dirty on its own, so the full
save still happens. Measured on a real 1678-memory / 135 MB store: plain
16608 ms, `RECALL_OBSERVE=0` 8484 ms (still rewritten), `READONLY=1` 9752 ms
(not rewritten), both 4638 ms. Comment only; the read-only recall path is #977.

### Ops — host-metrics must notice when its own POST fails (#1034)

`ops/services/host-metrics.sh` discarded both the response and the exit status
of its telemetry POST (`>/dev/null || true`), so a flux outage, a revoked
`FLUX_TOKEN` and a healthy run were byte-identical: no output, exit 0, nothing
logged. This is the fleet's staleness monitor — `disk_pct`, `hrm_mb`, `load1`,
`orphan_hrm_tmps`, `stale_crons` every ten minutes — so when it stops reporting,
everything it watches goes unwatched and nothing says so.

It now captures the HTTP status, writes one dated line to stderr on a non-2xx
and exits non-zero, without aborting the run or spamming cron mail. Verified on
O1 three ways: unreachable host (status 000, exit 1, logged), wrong path (404,
logged), real endpoint (silent, exit 0).

⚠ Worth keeping from how it was found: sweeping for this class produced three
FALSE alarms first. `hrm-sync-o3.log` looked 312 h stale and `host-metrics.log`
63 h on a ten-minute schedule — both healthy, because `>>` does not update the
mtime when the command writes nothing, and both jobs are silent-on-success by
design. A log file's mtime is not a liveness signal for a job that only speaks
on failure.

### Security — rustls-webpki 0.103.13, rand 0.8.6 (#1028)

Five dependabot alerts (1 high, 1 medium, 3 low) to zero. Lockfile only, bumped
with `cargo update --precise`: exactly two version lines and two checksums moved.

## [0.16.10] — 2026-09-21

### Fixed — autoresearch had produced nothing for 126 nights, and the reason was a PATH (#939, #1023, #1024, #1025)

`research/autoresearch-cron.sh` runs nightly on O1 and again on Sundays at OODA
level 5. **Every one of the 126 retained logs ends the same way**, from
2026-05-09 to 2026-09-12: five `FAILED (no fitness line)` and `all baseline runs
failed; aborting`. `experiments/ooda-state.json` has been frozen at
`"last_harvest": "2026-04-14"` throughout.

**The stated cause was wrong, and so was the first fix's restatement of it.**
#939 attributed the abort to a cold rebuild that would not fit under
`MemoryMax=2200M`, and #1023 repeated that. The script never reached a compile.
Running the original command inside the exact cron scope with stderr visible:

```
timeout: failed to run command 'cargo': No such file or directory
cargo exit=127
```

`cargo` is at `~/.cargo/bin/cargo`, which rustup adds to PATH from the shell
profile. A `systemd-run` scope sources no profile and inherits the manager's
`PATH=/sbin:/bin:/usr/sbin:/usr/bin`. Exit 127 gives empty stdout, so the `awk`
fitness match found nothing, so the loop printed "FAILED (no fitness line)" —
and the one sentence naming the cause went to `2>/dev/null`. Four months of a
fault one absolute path wide, and the discarded stderr is what made it last.

What changed:

- The baseline and hypothesis loops run the **prebuilt** `target/release/research`
  and keep its stderr; a failed run prints it instead of only "no fitness line".
- A missing or stale binary aborts loudly, naming the binary, what is newer than
  it, and the command to build it. `OODA_ALLOW_BUILD=1` opts back in.
- Every compile goes through one `build_research` helper that resolves cargo
  through `$CARGO`, PATH, `$CARGO_HOME/bin`, `$HOME/.cargo/bin` and
  `/usr/local`, with its own timeout and its own log — and refuses with a named
  reason when none of them holds an executable.
- The script **refuses to run as root**. O1's crontab reached it through
  `sudo systemd-run --scope` for the memory cap, so its opening
  `git reset --hard origin/master` had been rewriting an opc-owned checkout as
  uid 0 — **176 working-tree files and 991 objects under `.git`** by 2026-09-21,
  at which point `git pull` failed with `unable to unlink old
  'ops/roll/roll-node.sh': Permission denied` and the script's own nightly sync
  had been failing identically, reported nowhere. `--uid=<owner>` keeps the
  memory cap and fixes it; `OODA_ALLOW_ROOT=1` is there for a checkout that
  really is root's.

Two status-reading defects were found in the same file, both the same shape:
`if ! cargo build ... | tail -5` tested `tail`, so a failed build reported
success (#1023); and `local rc=$?` placed after a false `if` reported every
failed build as `exit 0` (#1025). The second survived its first test because
that test asserted only that a failure was reported, never what the report said.

`tests/autoresearch_cron.rs` runs the real script against a scratch tree with a
stubbed cargo and a stubbed research binary, and is named explicitly in
`ci.yml`. Six mutation controls were run against the real script on O1 and all
six were detected.

⚠ Operational, not in this tag: O1's crontab now passes `--uid=opc
--setenv=HOME=/home/opc --setenv=OODA_ALLOW_BUILD=1`, both entries log to a real
file instead of `/dev/null`, and the Sunday entry's `-p
WorkingDirectory=` — not a valid property for a scope, so that run had **never
started** either — has been removed. A no-push validation cycle on 2026-09-21
completed baseline, build, hypothesis and revert: the first full OODA cycle in
126 nights.

### Fixed — the facet-decompose flag is per thread, so tests stop racing (#942, #1022)

Four tests mutated `KANNAKA_FACET_DECOMPOSE` in the **process** environment
while `cargo test` ran them as threads, so a reader in another test saw a value
it never set: 2 of 3 full-suite runs failed on *"flag off must store exactly one
wavefront"*. #986 made the guard restore on drop, which fixed the durable leak
but not the race, and said so — the victim was a reader that took no lock, and
serialising the mutators could never reach it.

The refactor #986 declined turned out to be one function: `decompose_enabled`
has exactly one production call site. Tests now set a **thread-local override**
that it consults first; production is untouched and still reads the environment.
Net −25 lines, with the mutex, the restore-on-drop guard and its test all dead
and removed. The new test has a control arm so it cannot pass by the override
doing nothing.

### Fixed — a reply may only go to the inbox that asked (#943, #1020)

`swarm serve` emits on a stranger's behalf under an identity far more
privileged than the caller's: `anon` may publish `KANNAKA.ask.broadcast` but is
denied `KANNAKA.work.>`, `KANNAKA.inbox.>` and the JetStream admin subjects,
while the daemon authenticates as `kannaka_internal`, which publishes `>`. The
reply SUBJECT is caller-controlled input reaching that publisher.

#941 closed this for the `ask` handler. #943 predicted the guard would not be
inherited — and it had not been: `is_valid_reply_inbox` had exactly **one**
production caller, while the `recall` and `neighbors` handlers replied to the
same caller-supplied field with no check at all.

The check now lives in `SwarmTransport::reply`, the chokepoint all twelve reply
sites pass through, so the next handler inherits it by construction. Nothing
legitimate is refused: every reply answers an inbound request and this client
mints `_INBOX.<tag>.<pid>.<uuid>.<nonce>`.

⚠ Defence in depth, not the fix #943 asks for — the guarantee is the code's,
not the broker's. A second connection under an identity scoped to `_INBOX.>`
is what makes it structural, and needs broker config rather than a commit.
#943 stays open.

### Ops — an empty unit set is not a successful roll (#1019)

On the v0.16.9 roll, O3 printed `== ROLLED ==` having restarted **nothing**: its
units had been stopped minutes earlier for store maintenance, the discovery
filter only lists `--state=running` units, and `FAIL=0` is trivially true over
zero of them. `roll-node.sh` now distinguishes "units exist but are down" (names
them, exit 3) from "this host runs no kannaka units" (exit 0). Only a genuine
roll still prints ROLLED.

### Fixed — the stream-create refusal is remembered per PROCESS, not per connection (#969, #1018)

0.16.9 claimed #996 removed "~6 s of dead stall on every connect". Verified on
O1 after the roll, it did not: still four `Permissions Violation` lines and four
`JS_API_TIMEOUT` stalls per `swarm serve` start, unchanged from before.

The guard was not unreachable — it was scoped wrong. `swarm serve` opens **four
independent transports** (main, recall, neighbors, reply), each with its own
`Conn` and its own fresh `stream_create_denied` flag, so there were never
repeats *within* a connection to suppress. Every connection paid its own first
refusal and its own 3 s timeout.

The broker judges the identity, not the socket: one process connects with one
set of credentials, so a refusal on any connection answers for all of them. The
refusal is now recorded process-wide. Deliberately not reset on reconnect — if a
caller ever connects with different credentials in one process, this has to
become per-identity instead.

## [0.16.9] — 2026-09-21

### Fixed — over-cap energy really is clamped on load now (#1008, #1009)

0.16.6 said: *"Persisted over-cap energies are clamped on load: the live 7.74 /
8.51 records come down to 2.0 on the first restart of this version."* **That was
not true.** Nothing on the load path touched them — the four `ENERGY_CAP` sites
were in `insert` and `sync_cache_to_medium`, both write paths — so a store
written by an older build kept its over-cap energies through every restart.

The test that was supposed to prove otherwise was vacuous, and instructively so.
It set an over-cap energy on the hemisphere and called `flush()`, but `flush()`
runs `sync_cache_to_medium`, which rewrites every energy from the cache —
measured at 8.5 before the flush and 1.0 after. The file never held an over-cap
value, so the assertion passed at 1.0 with load never asked to clamp anything.
Its author had anticipated exactly this vacuity and written a countermeasure
that did not work. A second attempt, persisting via the medium's own `save()`,
failed the same way for a different reason: `HrmStore` auto-saves on `Drop`, so
doctoring the file while the writer is alive is undone before the test reads it.

`HrmStore::load` now clamps every persisted energy on both the chiral and flat
paths, before the cache is rebuilt so `all_memories()` agrees. The test doctors
the file after the writer is dropped and **asserts the precondition** — that the
file really does hold an over-cap value — so it can no longer pass by having
nothing to clamp. Both halves are mutation-checked: removing the clamp fails it,
and neutralising the doctoring fails it with "this test would prove nothing".

This is also the best current explanation for the 2.2125 record found on a live
store in #997: it survived load because load did not clamp.

### Added — `recall --at`: score recency as of a chosen instant (#994)

`temporal_weight` decays from `observed_at` to *now* and clamps up to the
superseded floor, and that clamp binds at two half-lives — 360 days by default.
So on any store whose contents are older than that, every candidate returns the
floor: the temporal factor degrades into a constant multiplier that cannot
reorder anything, does not fail, and reports nothing. Measured on longmemeval
(2023 data, 2026 wall clock): similarity 0.25 for every candidate, ordering
byte-identical to the flag being off. Lowering the floor only moves the
constant.

`--at` measures recency from a chosen instant, which is also the honest question
an agent asks — "what did we use last March" wants recency as of March, not
today. `recall --batch` takes a per-row `at`, because a benchmark run asks
hundreds of questions each with its own date and a process-wide flag cannot
express that.

### Docs — ADRs recorded (#962, #998)

**ADR-0063: referential memory** — a fact with an authority must not be held as
a wave. **ADR-0051** records that the Phase 3 gate was satisfied and the flag
measured negative; the preconditions themselves shipped in 0.16.8 (#992).

### Fixed — one data directory, one agent identity (#946, #1016)

Two `kannaka remember` invocations against one data directory published under
two *different* agent ids twenty seconds apart. ADR-0039's corroboration rests
on distinct-lineage agreement, so a process that mints a fresh identity per run
can manufacture its own corroborating peers — the Sybil shape the gate exists to
prevent. The gate is off today, so this closes a hole rather than stopping an
exploit.

Two causes. A minted id was never written down: `persist_agent_id_compat()` is
called from three init paths and never from `load()`, so a node that never ran
`init` minted a new identity every process. And the persisted `agent_id` file
was consulted **only when `config.toml` was absent** — a config that merely
omitted `[agent] id` skipped it and minted, even on a node that already had a
good id on disk. The precedence documented in `load()` (env > config.toml >
persisted file > generate new) was aspirational rather than implemented.

A serde default cannot tell "configured" from "defaulted", so the raw TOML is
now checked for the key before deserializing. Persisting is best-effort and
skipped under `KANNAKA_READONLY`.

Still open in #946: binding an id to a lineage inside the gate, whether an
ephemeral id should publish to `KANNAKA.memory.new` at all, and that this subject
is bound to no JetStream stream so a sync cannot be audited after the fact.

### Tests — ingest-cost probes, and the O(n²) located (#978; #1013, #1014, #1015)

Three `#[ignore]`d probes (no CI cost) that measure ingest cost against store
size. They locate #978's quadratic precisely, and correct where the issue
placed it:

| path | growth over ~8x size |
|---|---|
| `Medium::store` (flat backend) | **x18.74** |
| `store_with_facets` (chiral, 3x rows) | x1.01 |
| `HrmStore::insert` (either backend) | flat |

The O(n) per insert is `apply_interference`, reached through `Medium::store` —
not `HrmStore::insert`, which is flat on both backends. A store is flat for
exactly one process lifetime: `HrmStore::new` sets `chiral: None`, and
`ChiralMedium::load` converts a v1 file on first reload. That window is when
bulk ingest happens, which is why a benchmark sees O(n²) and the fleet does not
(both live stores verified on disk as v2/chiral).

### Added — two recall knobs that make measurement possible (#977, #1010; #979, #1011)

Neither changes default behaviour. Both exist because a measured problem could
not be isolated without them.

`KANNAKA_RECALL_OBSERVE=0` stops a recall reshaping the field it just read.
Observation is deliberate ("attention IS computation") and is the ADR-0036
replay signal behind tier promotion, so it stays on — but every recall calls
`mark_dirty()`, and a one-shot CLI read therefore pays a full save on exit.
Measured against a copy of a live 1671-memory store: a single `recall` took
**9.45 s and rewrote all 135 MB** of the `.hrm`. ⚠ Gated at BOTH observation
sites — the chiral branch observes inline rather than through the shared helper,
so a gate in the helper alone would have done nothing on the stores the fleet
runs.

`KANNAKA_RECALL_INCLUDE_DREAMS=0` returns evidence only. A dream row is a
cross-cluster synthesis, not a turn, so it can never be the evidence a question
needs — yet after a *single* deep dream it took rank 1 in **24 of 30** bench
questions, moving MRR from 0.950 to 0.529 while hit@15 held. The filter
over-fetches and truncates rather than returning short, because the complaint is
that each dream is a top-k slot spent. `resonate_query` became a thin wrapper
over a private inner method so the filter lives in one place rather than at each
of its four return paths.

Still open in #977 and #979: the speedup itself, why dreams outrank real
memories, and the unexplained 2.3x post-dream recall improvement.

### Fixed — a stream create the broker already refused is not re-issued (#969, #996)

A permissions refusal for `$JS.API.STREAM.CREATE` arrives as an async `-ERR` with
no JetStream reply, so `ensure_js_stream` could not fail fast: it waited out
`JS_API_TIMEOUT` (3 s) and only then errored. A connect ensures two streams, so
every non-writer identity paid **~6 s of dead stall on every connect**, plus a
"server error" log line per attempt that reads like a fault and is not one. On a
node whose `swarm serve` reloads at the writer's save cadence (#563) that
repeated every few minutes all day, and those lines were misread as the *cause*
of the restarts during the v0.16.7 roll.

The mechanism already existed and was wired to one caller: #933 records the
broker's verdict in `Conn::stream_create_denied` and `ensure_presence_stream`
consults it, but `ensure_js_stream` — which all seven stream helpers go through —
did not. The flag is cleared when `reconnect()` replaces the Conn, so a genuine
writer that reconnects still creates.

### Fixed — three energy writes that did not respect `ENERGY_CAP` (#997, #999)

0.16.6 capped energy "at every write", but capped the amplitude→energy
conversions and the boost sites. Both `medium/sync.rs` coupling paths clamped to
**10.0**, a ceiling predating `ENERGY_CAP` — and the multiplier there is a
*peer's* energy, a value the local node did not compute. `medium/chiral.rs`
callosal reinforcement had no ceiling at all, the only energy write in the medium
without one.

Found by measuring a live store: of 1671 memories, exactly one sat at 2.2125
against a cap of 2.0. ⚠ That specific record is **not** attributed to these
sites — a test for the callosal path passed with its ceiling removed, because the
branch is gated by the callosal budget and did not fire. The remaining suspects
are the growth and interference sites, which bound only the floor; those are the
medium's physics and remain an open design question in #997.

### Added — `content_digest`: a `.hrm` digest that ignores when the file was saved (#952, #1000)

Every save stamps `Utc::now()` into the header and the trailing blake3 covers it,
so two saves of an unchanged store a millisecond apart differ — same length,
different checksum, identical meaning. A file hash therefore could not answer
"did this store change", which is the cheapest integrity check there is and the
one the encoder-flip runbook leans on ("assert the store sha changed").

`content_digest` hashes the file except the 8-byte timestamp window and the
trailing checksum. v1 and v2 share the header layout, so one window covers both.
Deliberately does **not** make files byte-identical: #952's other option was to
derive the timestamp from content, which answers the question by destroying the
data.

### Tests — assertions that were written down and never made

A sweep driven by `unused variable` warnings in test code, which turn out to be a
reliable marker for an assertion that went missing (#1001, #1002, #1003):

- `queen.rs` `order_parameter_trust_weighted` stated "r = 1/2" in its own comment,
  asserted only `psi`, and dropped `r` — so the zero-trust case it is named for
  was the one it could not catch.
- `medium/tests.rs` asserted `energy != initial || wavefront_count() == 2`. The
  second disjunct is true by construction, so the test **could never fail**.
- `chiral.rs` `deep_dream_only_affects_right` never checked that the right
  hemisphere *was* affected; it passed if `dream` did nothing.
- `chiral.rs` `callosal_kuramoto_modifies_phases` returned early on an empty left
  hemisphere — a silent pass on the test whose subject is coupling between them.
- `hrm_store.rs` `hrm_store_persistence` checked that content survived a reload
  but never that the **id** did (the defect #949 fixed on the import path).
- `consolidation.rs` `destructive_interference_weakens_memories` — plural —
  checked one half of the pair.

Two tests named for skip-link wiring, a feature that was **removed**, asserted
only that consolidation ran; renamed to what they verify. Two git-backed tests
were `#[ignore]`d as "requires git repo" when each builds its own repo in a
TempDir and is hermetic — enabled, taking ignored tests 18 → 16 (#1004).

### Docs — the intuition flag's documentation described a refactor that never landed (#1005, #1006)

`RecallResult::intuition` documented itself as flowing through to the CLI while
the code thirty lines below hardcodes `false` with a TODO saying it is not
plumbed. Corrected to state what is true; the plumbing is tracked in #1005 rather
than left as a comment.

### Ops — a real scheduled task for the Windows ask responder (#995)

`ops/windows/` gains `kannaka-swarm-serve.cmd` and `KannakaSwarmServe.xml`. The
workstation's responder had no service manager — it was kept alive by a bash loop
started from a terminal session, which would have died with it, leaving a node
whose presence advertises `ask` with nothing answering.

## [0.16.8] — 2026-09-21

### Fixed — `swarm sync`'s presence keeps the agent's display name (#991)

0.16.7 taught `swarm sync` to publish presence (#970) and passed `""` as the
display name. `swarm_publish_heartbeat` maps an empty string to `None` for the
*phase* payload, which is why it read as safe — but the *presence* record embeds
the string as given, so every tick overwrote the label `swarm join` had published
at startup and consumers rendered the agent nameless. It now publishes
`config.agent.display_name`, with `join`'s own fallback to the agent id.

Found by verifying the 0.16.7 roll rather than by review: the witness's roster row
came back alive — 21 s since last seen, down from 60,987 — and unnamed.

### Fixed — ADR-0051 Phase 3 preconditions: dedup, supersession retention, `swarm brief` (#992)

Three fixes the Phase 3 review gates `KANNAKA_RECALL_TEMPORAL_EXP` on, each
written to be correct whether that flag is on or off.

**A dedup recall must not score temporally (M9).** The autoabsorb dedup recall is
an admission gate, not a ranking. With the temporal factor live, stamping a local
memory as superseded lowered its own resonance *there*, dropped it under the
threshold, and re-admitted the peer's copy of the stale text with a fresh
`created_at` that reads as maximally recent — resurrecting the value the stamp had
just retired. `SuppressTemporalScoring` is an RAII guard around that recall which
restores the previous value on drop, so nesting, an early return or a panic cannot
leave scoring suppressed process-wide.

**A supersession record survives reclamation (M8).** An expired memory is not
stale garbage; it is the record that a fact changed, and the only thing that can
answer "what did we use before". The size cap now exempts it the way it exempts
Pinned, bounded by `KANNAKA_EXPIRED_RETENTION_DAYS`, so the past becomes
reclaimable by policy rather than by accident. Triage also no longer collapses a
supersession pair as a duplicate — it kept whichever carried more amplitude,
usually the older, more-accessed fact, the one that is no longer true.

**`swarm brief` demotes instead of dropping (M3).** The filter removed a
superseded memory from the brief entirely, unconditionally, while the ranking-side
temporal factor was off — so `--supersedes X` produced no visible demotion
anywhere and total invisibility on the one surface an operator reads, making a
false supersession both silent and unrecoverable. It is now multiplied by the same
floor the ranking path uses, via `temporal::brief_confidence`.

Ten tests, each asserting the hazard rather than the happy path, verified by
mutation: neutralizing all four behaviours fails 7 of 10, and the 3 survivors are
the 3 that should. That pass caught two of its own tests being vacuous — the M9
pair asserted the flag was 0.0 with the env unset, where the default is already
0.0, and an `assert_eq!` inside a `catch_unwind` closure made a test pass
precisely when suppression was broken.

### Added — `[llm] timeout_secs`: the LLM request timeout is configurable (#904, #987)

`src/agent.rs` hard-coded `.timeout(Duration::from_secs(300))` at four call sites
with no key to change it. A ~2.6k-token ask through `swarm serve` against
`kannaka-brain` measures 233 s idle and 314 s under load, so legitimate asks were
timing out and the only workaround lived on the caller's side — the server had no
say in its own timeout.

`AnthropicClient`, `OllamaClient` and `OpenAIClient` each carry a `timeout` now,
overridable with a chainable `with_timeout_secs`, and `client_from_config` threads
`cfg.llm.timeout_secs` through at build time. **The default is the old constant,
so an unset key changes nothing.**

### Fixed — the facet flag guard restores `KANNAKA_FACET_DECOMPOSE` on drop (#942, #986)

`lock_decompose_flag()` serialized the mutating tests against each other and did
nothing more, and a `MutexGuard` does not survive a panic. A test that set the
flag and panicked before its own `remove_var` left it **on process-wide**, and the
next test to read it through `decompose_enabled()` — which does not take the lock
— saw a stale value it never set. One failure became a cascade blamed on innocent
tests.

The guard now snapshots the flag at lock time and restores it on drop, so a green
run is the property rather than a scheduling outcome.

## [0.16.7] — 2026-09-20

### Added — an attention beam over the skip-link graph: measured, and shipped off (#988)

Dream consolidation had been writing skip links for months and nothing ever read
one. On a live 1,671-memory store that is **57,161 links, every memory carrying at
least one, median 22 each** — a graph rebuilt every night and driven on never.
`Medium::recall_against` always accepted a candidate set, but only
`recall_resonance_with_beam` ever passed one, so an ordinary recall scored the
whole field.

This adds the missing half: seed from the moment, walk the links outward, score
the neighbourhood. It is wired into `resonate_query` — the path the CLI, swarm,
chat and attention handlers actually take — behind `KANNAKA_RECALL_BEAM`, with a
dense fallback so a thin beam can never degrade into "no memories".

**It defaults off because it did not win.** The measurement is the deliverable
here rather than the feature; the traced run is recorded in the kannaka-bench
manifest.

### Changed — a new store defaults to the semantic encoder, and refuses to be created without one (#976)

The shipped default was `SimpleHashEncoder`: no semantics, no warning. On
LongMemEval-S the same medium scored hit@k 0.53 with it and 0.93 with all-minilm
(kannaka-bench), so every store a new user created started useless for recall and
nothing ever said so. `[encoder] kind` now defaults to `ollama` (all-minilm, 384d).

**An existing store needs nothing.** The `.encoder` stamp a store was written with
is now *adopted* when the caller has not explicitly set `KANNAKA_ENCODER`: reading
vectors with the encoder that wrote them is always the safe direction, and it is
what the guard exists to protect. An explicit selection that disagrees with the
stamp still refuses, as before. Every node of this fleet was checked before the
release — all six stamped, so all six adopt and only the one already running an
embedder needs one.

**A store with no stamp, on a host with no embedder, will now refuse to start
(exit 2).** An unstamped directory is indistinguishable from a new one, and a new
store quietly falling back to hash is the exact failure this change exists to
prevent — but the message says "refusing to create a new store" even where the
store is old and simply predates the sidecar. If that is you: stamp it with what
wrote it (`printf 'hash:384:42' > <data_dir>/.encoder`), or pass
`KANNAKA_ENCODER=hash` to choose the fallback deliberately.

### Added — `remember --batch` and `recall --batch`: NDJSON in, NDJSON out, one process (#973, #974)

Loading thousands of memories through the single-item CLI cost ~600 ms per spawn
(the encoder loads every time), which turns a 250k ingest into a two-day job;
`import` takes full wavefront records only. Both subcommands now read NDJSON and
emit one line per line in, in order.

Two quadratic costs were found and removed while measuring it. Every insert
flushed the whole medium and its sidecars twice, and `HrmStore::absorb` rebuilt
the entire memory cache after each one — 300 items took 447 s, at 4.2 s per item
by the end. `set_auto_save(false)` plus `begin_bulk()`/`end_bulk()` make a bulk
load linear; the medium stays complete throughout and recall reads the medium, so
only cache-backed views (`get`, `stats`, exact-repeat detection) lag until the
batch ends. Single-item `remember` is unchanged, and a batch never publishes to
NATS — a bulk load is a local act.

### Added — `KANNAKA_RECALL_XI_BOOST=off` makes the xi reranker measurable (#975)

On LongMemEval-S with the same MiniLM embeddings as an exact-cosine baseline, the
medium found the evidence session less often (0.78 vs 0.94 hit@5). Tracing a miss:
raw right-hemisphere resonance ranked like cosine, then the xi-diversity reranker
lifted candidates above 0.15 cosine with a repelling xi-signature by up to 1.8x
while the gold turn, whose xi did not repel, kept its raw score — a rank inversion.
There was no way to measure the medium without that reranker; now there is.
Default on, shipped behaviour unchanged.

### Added — the mail membrane, first slice (ADR-0062) (#972)

`membrane.py` polls every agent mailbox over loopback IMAP and publishes each new
message once to `KANNAKA.mail.<slug>.inbound` with the ADR-0062 §4 payload (auth
verdict first, untrusted text last). The UID watermark advances only after the
PubAck, and a content-derived `Nats-Msg-Id` makes retries idempotent. Proven
2026-09-17: Zoho to bus in 10 s. Not included: the ADR's 451 receiver, consumers,
outbound.

### Fixed — `swarm sync` publishes presence, and a deliberate `swarm serve` reload exits 0 (#970)

`swarm sync` only ever published `QUEEN.phase`, while the witness loop joins once
at startup and then ticks `sync` every 5 min believing it refreshed presence — so
`kannaka-witness-01`'s presence row aged out minutes after every restart while the
loop went on hearing every tick, and the roster showed it dead. `sync` now
publishes the presence heartbeat as well, before the Kuramoto step so the coupled
phase still lands last. `joined_at` is the true session start when the caller
exports `KANNAKA_SESSION_JOINED_AT` once; a value that does not parse as RFC 3339
is treated as unset rather than published.

`swarm serve` reloads by exiting whenever the HRM changes on disk (#563) and exited
with status 1, so on a node whose writer saves every few minutes systemd recorded
`Failed with result 'exit-code'` on every reload — 44 "failures" in three hours,
all this one line. Every fleet unit is `Restart=always`, so the status carried no
information except the wrong one. Real errors in that handler still exit 1.

### Fixed — `import` preserves the id on both paths that used to discard it (#949)

`import` skips a record whose id is already in the store, but for a record with no
`vector` that skip could never fire: the branch called `absorb`, which mints a
fresh id. So a `--slim` export could not be round-tripped without rewriting every
id, and importing the same slim file twice produced two full copies while
reporting `Skipped: 0`. The dimension-mismatch retry did the same thing. Both now
encode through the store's own pipeline and take the identity-preserving `insert`.

Behaviour change, stated rather than buried: `absorb` also ran ADR-0049 facet
decomposition and `insert` does not, so a slim import no longer mints facets
inline — run `kannaka facets backfill --apply` afterwards. A full export already
behaved this way, so the two paths now agree instead of differing silently. On a
legacy flat backend there is no id-preserving path at all; that case still absorbs
and now says so.

### Fixed — `backfill_all_facets` rebuilds the memory cache (#947)

It minted facet rows into the medium but left `memory_cache` holding only the
pre-sweep rows, so `all_memories()` and `all_ids()` returned none of the facets it
had just created until the store was next loaded. Nothing was lost or corrupted —
an invisible row is also not processed by anything downstream — which is why it
went unnoticed. Its two siblings both rebuild after mutating; this one now does
too, reporting a rebuild failure through the `stats.errors` channel it already has.

### Fixed — `ChiralMedium::save` writes its two maps in key order (#952)

`scales` and `left_to_right` are `HashMap`s, and `RandomState` randomises iteration
order per instance, so a store saved, loaded and saved again emitted the same pairs
in a different order: same length, different blake3, identical semantics. A
checksum could not answer "did this store change". Both are now sorted by key
before bincode; the loader collects back into `HashMap`s, so this is a pure
serialization change and existing files load unchanged. Note that sorting alone
does **not** make saves byte-identical — the v2 header carries a wall-clock
timestamp that the trailing checksum covers — so #952 stays open for that decision.

### Changed — the KAX corpus attributes replies to the brain that wrote them (#971)

The reader took `generated_by` from `reply["model"]` and fell back to
`agent-brain`, but replies never carried a model until kax-computer #29, so every
KAX exchange — including the open-weight machines' — read as Claude. It now prefers
the reply's own model, then the mirror's `brains.json`. On today's mirror: 135
replies, 99 Claude / 36 open-weight.

### Ops — the fleet roll scripts live in the repo (#968)

`roll-node.sh` and `roll-o1.sh` lived in session scratchpads for v0.16.3 and
v0.16.4 and were gone by v0.16.6, which had to reconstruct one from notes. Both are
now committed under `ops/roll/` with a README stating the order that has worked and
the trap each script encodes.

## [0.16.6] — 2026-09-16

### Changed — recall ranks by similarity alone, and energy is capped at every write (#965, #966)

Recall ranked by `similarity * energy^exp` with `exp` defaulting to 1.0. Measured
on the live O1 store against its own vectors and probes: production r@10 0.514,
plain cosine over the same vectors 0.960. In 80% of the misses the correct memory
had the higher cosine and lost on energy alone (the winner carried 3.7x the
target's). With the exponent at 0 the medium recalls at parity with cosine
(~0.97 by content). Everything else in the path measured clean: the codebook is
lossless for d_eff (x0.99), stored rows match their encodings at corr 0.994, and
facet resolution returns children under their parent by design.

`KANNAKA_RECALL_ENERGY_EXP` now defaults to **0.0** (ADR-0048's energy-neutral
ranking; `1.0` reproduces the old order). `ENERGY_CAP` (2.0) is applied at every
energy write — every boost path already clamped, but the four sites that copied
a memory's caller-supplied amplitude into energy on insert and on load did not,
so a memory remembered at amplitude 8.5 entered at energy 8.5 above a ceiling
nothing could lower it to, and sat in a third of all top-10 lists whatever the
query. Persisted over-cap energies are clamped on load: the live 7.74 / 8.51
records come down to 2.0 on the first restart of this version.

### Added — the re-encode tool builds a pipeline that can fail, and can reach a remote embedder (#961)

`recompute_encoding` used `make_pipeline`'s composite encoder, whose hash
fallback silently swallows an embedder outage — a bulk re-encode interrupted
mid-run would have left one store part semantic and part hashed under one
`.encoder` stamp. It now builds `make_strict_pipeline` (no fallback: an outage
is an error, `re_encode_all` propagates it, nothing is written) and takes
`KANNAKA_ENCODER_URL` / `_MODEL` / `_DIM`, probing the endpoint it will actually
use rather than a hardcoded localhost.

### Docs — ADR-0062: the mail membrane (#964)

## [0.16.5] — 2026-09-13

### Fixed — retention: "established" now means established, not merely recent (#950)

`stage_prune` skips destructive dampening for *established* memories under the
belief substrate. It decided establishment from amplitude alone, and an ordinary
write lands at 0.5–0.6 — already above the 0.5 floor. So a memory written a
minute ago was "established".

Measured on prime, the one node that runs `KANNAKA_BELIEF_PHASE=on`: **676 of
1054 memories were protected, and their median age was 1.6 days against 2.4 days
for the unprotected ones.** 75% of the protected set was under a week old. The
predicate was not merely too broad, it was inverted relative to its own name —
it selected for recency of writing, so four fifths of the store was shielded from
the dampening the belief substrate exists to apply.

Establishment now requires strength **and** age: `amplitude > 0.5` and at least
`KANNAKA_ESTABLISHED_MIN_AGE_DAYS` (default 7). On prime that moves protection
from 676 memories to 166, whose median age is 38.8 days. Of the 510 that lose it,
369 are ShortTerm perception rows that ADR-0054 wants cleared anyway. The choice
of 7 is not delicate: 3 days gives 170 and 14 gives 153, so any value past the
knee behaves the same.

`retrieval_count` would be the natural "has earned its keep" signal and cannot be
used — `rebuild_cache` resets it to 0 and it is absent from `WavefrontMeta`, so it
does not survive a save. `times_seen` only moves under reinforcement, which is
dark by default. `created_at` is persisted, and is what is left.

**Nothing changes on a node without the belief substrate.** The switch is the
first clause of the predicate, so on every other fleet member the result is false
before and after. `KANNAKA_ESTABLISHED_MIN_AGE_DAYS=0` restores the old
amplitude-only rule exactly; an unparseable or negative value falls back to the
default rather than to 0, because a typo must not silently reinstate the bug.

## [0.16.4] — 2026-09-13

### Added — eye: the video perception engine has had no callers since March (ADR-0008)

`src/eye/` has been in the tree since 2026-03-01: 1,607 lines of decoder, spatial
features, temporal features, block-matching optical flow and shot detection, behind
a `video` feature that was not in `default` and a `VideoPipeline` that nothing ever
constructed. One file had tests. The eye could not be reached from the CLI, from
`OpenClawSystem`, or from anything else. It perceived nothing.

**`kannaka watch <video-file>`** runs a clip through the whole path — ffmpeg decode
at 2 fps and 320 px wide, 192 spatial dims per frame, 128 sequence-level temporal
dims, projected through the EYE codebook (seed `0x3E5E`) into the same
10,000-dimensional space as text and audio — and prints duration, frames sampled,
shot count and cut positions, motion magnitude, brightness, contrast, visual tempo
and named dominant colours. `--json` for the machine-readable form, `--fps N` to
sample harder, `--long-term` to keep the clip out of short-term triage.

The verb is `watch`, not `see`. `see` is the SGA glyph path and keeps its meaning;
`watch` is temporal — shots, motion, arc.

**Into the HRM**, mirroring `store_audio`. `store_video` absorbs a perceptually
descriptive content string ("video:watched moving cut bright | 4 shots …"), never
the `video:/tmp/<hash>.mp4` path the encoder produces — embedding the path is how
the audio side once collapsed every capture into one hive with `xi_diversity` 0.
The wavefront is then tagged `Modality::Visual` explicitly rather than left to a
keyword vote, gets the ADR-0008 wave parameters (frequency 0.03, phase π/2, decay
3e-7), and lands `ShortTerm` like a `hear` does, promoted only if a dream
strengthens it.

**ffmpeg is a runtime dependency and is genuinely absent on some fleet nodes.**
`ffprobe` is now probed alongside `ffmpeg` — it is a separate binary, and a PATH
with only one of the two used to fail later as an opaque "ffprobe JSON parse
error". A missing decoder gives the operator a named, actionable message with the
install line for their platform, never a panic, and every test that needs a real
decode skips cleanly instead of failing.

### Fixed — eye: 32 of the 192 spatial dims were a hardcoded zero in every video

`extract_frame_features` reserves 32 dims for the optical-flow histogram and fills
them with zeros, because flow is a property of a frame *pair* and a single frame
cannot see one. Nothing ever filled them in: `motion.rs` — block matching, flow
histogram, motion statistics, 149 lines — had no caller anywhere in the crate. A
sixth of the spatial vector was a constant, and the pipeline could not tell a
locked-off tripod from a whip pan.

`VideoPipeline::analyze` now fills that band from block matching between
consecutive frames, and reports mean/std/peak motion in pixels. Frame 0 inherits
frame 1's flow rather than staying zero, so a clip no longer opens with a spurious
jump that the temporal motion trajectory reads as a burst of movement.

Two defects surfaced the moment the code was exercised:

**Block matching reported maximum motion for a static frame.** The search keeps
the first candidate with the lowest sum of absolute differences, and it starts at
`(-8, -8)`. A flat or uniform block matches every offset equally, so a tripod shot
of a clear sky came back panning diagonally at the corner of the search window.
Ties now break toward the smallest displacement, which is also the right prior for
real footage: given equal evidence, the block did not move.

**`dominant_colors` lost half of any frame with vertical structure.** The k-means
centroids were seeded at evenly spaced sample *indices*, and samples arrive in
row-major order, so the stride `samples.len() / k` lines up with the row period. A
frame that is red on the left and blue on the right seeded all four centroids on
red pixels — and identical centroids send every sample to cluster 0, collapsing
k-means to one average colour. Seeding is now farthest-point. The results are also
ordered by cluster population instead of by brightness, which is what "most
dominant" was supposed to mean all along; sorting by value let a one-pixel
highlight outrank the colour covering the frame.

### Changed — eye: `video` is a default feature and no longer pulls in `image`

The module cannot be reached from a default build otherwise, which is how it sat
dead for six months. `video = ["image"]` enabled the `image` crate and its whole
decoder tree; nothing in `src/eye/` ever referenced it — the decode is an ffmpeg
subprocess. The feature is now `video = []` and the dependency is gone, so
default builds gain the eye and lose a codec tree. ADR-0008 principle 4 holds: no
GPU, no neural inference, algorithmic features only.

### Tests — eye: five of seven files had none

`decode.rs`, `shot.rs`, `motion.rs`, `spatial.rs`, `color.rs` and `mod.rs` now have
51 tests between them, all on frame sequences synthesised in memory — no video
fixture on disk, no network fetch, no ffmpeg required. A hard cut between two solid
colours produces exactly one boundary; a static sequence produces none; a 4 px/frame
pan measures 4 px in the pan direction and nothing in the other; an identical frame
pair measures zero. `VideoPipeline::encode_frames` exposes the whole perception path
minus the decoder so tests, and any caller holding frames from elsewhere, can reach
it directly.


### Changed — remember: a fact seen again is reinforced, not duplicated

Rogue's grid job re-wrote the same verdicts on every run, and the store did what it
was told: it inserted them all. One identical sentence existed **five times**, each
at strength **0.400**, at ages 84.28 / 60.20 / 12.17 / 2.79 / 2.58 hours. If
repetition deepened a memory there would be one memory with a rising strength.
Instead there were five weak ones, none of which knew about the others.

The cost lands on recall, which is what makes this a correctness bug and not
housekeeping. `recall "what happened in colony-one"` at top-10 came back with **ten
slots holding five distinct facts** — one sentence occupied six of the ten. Every
duplicate is a fact the agent can no longer see. Duplication made the view
*shallower*. And because each write loads the whole store, every copy in a 190 MB /
2,366-memory medium slowed every write that came after it.

**`remember` now strengthens what it already holds.** Before absorbing, the write
path looks for a memory whose stored content is byte-identical to the new text after
trimming. If it finds one, that memory's amplitude rises, its repeat count goes up,
its recency is refreshed, and **its** id comes back. No second row. `remember` still
returns a `Uuid` for a memory that contains the text, so no caller changed: every
`remember*` call site either logs the id or uses it to stamp modality and temporal
bounds on the row it just wrote, and all of that stays correct when the row is one
that already existed.

**Exact match only.** Fuzzy merging of near-identical memories already exists, and it
already has the right home: dream consolidation decides that two wavefronts are the
same thought with the whole field in view and a snapshot behind it. Doing that at
write time would mean `remember` silently ruling that your new sentence "was" an old
one on a similarity threshold — lossy, surprising, and unreviewable. Byte-identical
text is the only repeat the write path can claim with certainty. Trimming surrounding
whitespace is the single normalisation applied.

**Bounded by construction.** A repeat closes a quarter of the remaining gap to the
ceiling: `a' = a + 0.25·(CEILING − a)`, so `n` repeats reach
`CEILING − (CEILING − a₀)·0.75ⁿ`. Every repeat is worth something, the tenth is worth
about 7.5% of the first, and the ceiling is approached and never crossed — it is the
same `AMPLITUDE_CEILING` dream consolidation's additive boosts respect, so a fact
asserted 500 times by a cron job can dominate the field no more than the strongest
dream-strengthened memory already could. A test walks 500 repeats and asserts the
step never grows and the ceiling never breaks.

An explicit `--importance` above the memory's current amplitude is honoured as a floor
before that step, so `kannaka remember "x" --importance 0.95` on something already held
raises it rather than dropping the number on the floor — the same silent-drop class
`remember_with_importance` was written to fix. A lower importance never weakens anything.

**Four things a repeat deliberately does not do.** It does not touch a **ShortTerm**
row's energy, because `compute_decay_set` picks the weakest half of that distribution and
lifting a row out of it makes ADR-0054's evict path permanently unreachable — for exactly
the `audio:` perceptions and cron repeats that config exists to clear. Those rows get the
count. It does not strengthen a **decomposed parent**; the facets gain instead, because
recall ranks on `similarity × energy` and ADR-0049 names "a parent can't out-rank its own
facets" as a blocker it defuses. It does not revive a **ghost**: an ADR-0037 ghost is a
memory the dream chose to let go, so the same text arriving again becomes a new memory and
the ghost is left to age out. And it does not **replicate** — `times_seen` is not on the
wire and a local `sync_version` is not comparable across agents, so no counter is bumped
and no `MemoryStored` event is published for a store that did not happen. Making salience
swarm-wide means putting the count on the wire with MAX reconciliation, which is an ADR.

**Recency lands on `observed_at`**, not `updated_at`. That is the field that already means
"when this agent observed the fact", the one in `WavefrontMeta`, and the one
`temporal_weight` reads. `updated_at` is neither persisted nor consulted by any recall
path, and `updated_at != created_at` with `retrieval_count == 0` is this codebase's ghost
stamp — writing it onto healthy rows would file every reinforced memory in
`.reactivation.json` under a signature meaning "ghosted, keep recoverable".

**The count is the point.** `times_seen` records how many times the world showed you
the fact, as distinct from `retrieval_count`, which records how many times *you* went
looking. It is the salience signal this whole change exists to create, so it has to
outlive the process: it rides a `.times_seen.json` sidecar next to the `.hrm`, with
the same merge-on-write reconciliation `.reactivation.json` uses, for the same reason
— appending to the bincode `WavefrontMeta` layout means extending a positional format
and its fallback-struct chain, and a sidecar carries no format risk. A memory nobody
ever repeated reads `1`, not `0`.

**`kannaka dedupe` collapses what is already on disk.** The write path only stops new
duplicates; the sets already written need a deliberate pass. It collapses rather than
deletes, because the duplicate set is itself evidence — five copies mean the world
showed you that fact five times, and a cleanup that simply dropped four of them would
throw away the one useful thing the accident encoded. The keeper inherits the summed
count, and the energy is advanced along the reinforcement curve once per folded copy,
starting from the *strongest* member so nothing the store already held is lost.

**The keeper comes from the same function the write path uses.** One rule, called twice:
highest retention tier, then oldest, then id. When the two paths had separate rules they
disagreed on a mixed set — dedupe kept one row while the next `remember` strengthened a
different one, so the duplicates were never actually resolved. Preferring the highest tier
is also what keeps a **Pinned** duplicate from being the casualty: ADR-0031 says Pinned is
never evicted and never demoted, and a collapse that deleted the pinned row and left an
unpinned keeper did both.

**A duplicated decomposed parent folds together with its whole facet constellation.**
Previously every row in a facet-decomposed store was either a facet or a decomposed
parent, so the tool cleaned nothing while printing "0 duplicate sets" — which reads as
"your store is clean" when it means "I cannot see your duplicates". Compound memories are
precisely what ADR-0049 targets and precisely the shape a verdict line takes. Deleting a
parent with its own atoms removes a self-contained copy and leaves the keeper's atoms
intact. Facet rows are never grouped in their own right, and the report says so in those
words rather than as a count of declined duplicates.

**Ghosts are not in the candidate set at all**, so `max(amplitude)` over a group can never
resurrect one.

The command is a dry run by default and prints what it would fold. The dry run takes **no
write lock**, so the safe informational mode stays available while the node is up.
`--apply` takes the lock and refuses if another writer holds it, refuses outright under
`KANNAKA_READONLY` (a read-only store drops the write on save, so the run would report
deletions that never happened), refuses to proceed without a retention-exempt pre-collapse
snapshot, and exits non-zero if any deletion failed so a script can see a partial run. The
snapshot is a **bundle**: the `.hrm` plus the sidecars, because the collapse's flush prunes
folded ids out of `.times_seen.json` and that sidecar's merge only ever raises a count, so
restoring the medium alone would leave an inflation nothing could later correct. Nothing
schedules it.

**A repeat cannot buy immunity from pruning.** `stage_prune` skips dampening entirely for an
*established* memory, and a verdict-typical 0.4 became 0.8 on ONE repeat.

This is not a switch to check before enabling. It is **on in production today**:
`/etc/systemd/system/kannaka-memory.service.d/belief.conf` on O1 sets `KANNAKA_BELIEF_PHASE=on`
alongside `KANNAKA_EXEMPLAR_COUPLING=on`, that unit's `KANNAKA_DATA_DIR` is `/home/opc/.kannaka`
— prime's own store, behind the public `ask_kannaka` — and its journal confirms it at runtime
(`[couple] always-on belief coupling ENABLED ... (needs belief on)`). debain1, debain2 and
docker1 have it unset; O1 has it set, and O1 is the one that matters. So without this fix a cron
job re-asserting one line made that memory immortal on prime on its first run: never dampened,
never ghosted, never compacted.

The rule that closes it is the same one the ShortTerm case above follows, now stated once:
**reinforcement moves a memory within its retention class and never across a retention
boundary.** Crossing the established line is the dream's decision, earned over nights of
corroboration, or the operator's through `kannaka boost` or `kannaka pin` — never a side effect
of the same sentence arriving again. A memory already above the line is unrestricted, because
it got there the hard way. An explicit `--importance` on a repeat cannot buy it either.

The threshold and the predicate now live in one place each, `ESTABLISHED_AMPLITUDE` and
`is_established_protected`, because `stage_prune` and the write path both have to agree about
them and a bare `0.5` in one of them is how they would drift apart.

A clamped repeat **says so**. `RememberOutcome.clamped_by_retention` and the dedupe report's
`held at the retention line` counter surface it, because a repeat that quietly declines to
strengthen looks like a write that failed. And the claim is checked against the real
`stage_prune` rather than against the predicate they share: a memory carried to the highest
amplitude repetition can reach is still dampened by a destructive pair, while a control that
earned its place above the line is skipped in the same run — so the test cannot pass by having
protection switched off.

**Peer re-sends no longer earn reputation.** Both swarm absorb sites now use
`remember_reporting`: a byte-identical re-send strengthens the memory but commits no
promotion and increments no absorb counter, because those are "a new contribution landed"
signals and paying them for repetition is a lever worth closing before it is used.

**It ships dark. `KANNAKA_REINFORCE_ON_REPEAT` defaults to OFF** and is opted into with
`1`/`true`/`on`/`yes`. Unset, `remember` inserts exactly as it always has, so rolling this
binary onto a node changes nothing about how that node writes. This is the same posture
ADR-0049's facet decomposition shipped under, and for the same reason: a change to the write
semantics of the substrate should be a decision someone makes, not something a deploy
acquires. Operator decision 2026-09-13.

The flag is read once at construction into `KannakaMemorySystem::reinforce_on_repeat`, and
`set_reinforce_on_repeat` turns it on for one system. Tests use the setter rather than the
variable, because `cargo test` runs threads in one process and a process-global switch is the
race `facet::lock_decompose_flag` exists to contain.

`KannakaMemorySystem::remember_forcing_new` remains the per-call opt-out for a caller that
genuinely needs one row per call, whatever the gate says.

### Fixed — serve: an anonymous ask can no longer choose what it costs (#932)

`swarm serve` answers `KANNAKA.ask.broadcast`, and the anonymous NATS identity may
publish there. Behind a 0.4 resonance gate the inbound text went straight to the
node's configured provider: no rate limit, no ceiling, and no distinction between
the operator's own ask and a stranger's broadcast. A node serving with a paid key
was a public endpoint for that key. The invariant this closes is not the ADR's
literal "pin served asks to local providers" — `kannaka-prime`, which *is* the
public `ask_kannaka` product, answers from a remote gateway on a virtual key
already capped at $25/30d, and pinning would take it off the air to fix an exposure
it does not have. What matters is the ceiling, not the locality:

> A served ask must never spend without a ceiling, and must never let the caller
> choose what it costs.

**The wire never chooses the route.** An inbound ask is answered with this node's
own `[llm]` provider and model. Any routing-shaped field on the envelope —
`provider`, `model`, `base_url`, `api_key`, `kind`, `route` — is ignored and named
in the log, so an ask labelling itself `kind = "reason"` to reach the operator's
expensive key gets exactly the provider every other ask gets. Nothing on the answer
path ever read those fields; the point is that a test now holds it there, because
the providers table (#931) adds a router in the same place.

**A per-requester rate limit, on by default.** 60 asks per requester per hour and
300 per hour in total, both settable with `KANNAKA_SERVE_ASKS_PER_HOUR` and
`KANNAKA_SERVE_ASKS_PER_HOUR_TOTAL`, both printed at startup. A refused ask gets a
short reply naming the limit rather than a timeout, and the refusal is logged once
per requester per window, not once per ask.

The two ceilings are metered in **different places, on purpose**. The per-requester
bucket is committed before the resonance probe, because that probe is a full recall
and is the cheap half of the abuse on a 1-vCPU hub — CPU the caller spends on
itself. The hourly total is committed past the resonance gate, immediately before
the model call, so it counts only asks that actually spend. Metering the total up
front turns the control into a cheaper outage than the problem: `swarm serve`
decides whether to answer a broadcast *after* the limiter runs, and anon may
publish there, so a stranger sending ~30-byte non-resonant asks — every one dropped
by that gate, none of them costing a token — would take the public `ask_kannaka`
off the air for everybody at one publish every twelve seconds.

A requester is keyed by the **pair** of reply-inbox prefix and declared `from`.
NATS attaches no publisher identity to a message even on an authenticated
connection, so **there is no unforgeable identity on this path** and both halves
are caller-chosen. Keying on `from` alone was not merely evadable, it was aimable:
three asks declaring `from = "kannaka-prime"` exhausted that peer's bucket, so any
caller could spend an honest neighbour's quota by claiming its name. The pair means
a caller can only exhaust the bucket it owns unless it also guesses the victim's
calling process. That is the most this layer can do, so the startup banner says the
rest plainly: the per-requester limit keeps honest neighbours from spending each
other's quota, and the hourly total is the ceiling that holds against a determined
caller. That key is also attacker-*sized*, since the
broker's `max_payload` is 64MB: an id over 128 bytes is stored as a hash of itself
(a hash, not a truncation, so one caller cannot land in another's bucket by sharing
a prefix), and `serve` refuses an oversized `from` outright before it costs a
recall. The limiter is therefore bounded in bytes, not just in entries — a cap on
the number of tracked requesters would have left ~85 asks able to retain ~5.4GB on
a box with 5.5GB.

**`hops`, ceiling 1 — a hired ask never hires.** The ask envelope gains `hops`; an
envelope without the field reads as 0, so an old client is unchanged. `serve` marks
the hop count of the ask it is answering, and the outbound publisher refuses to
forward one that has already been hired. A wire value is clamped to one above the
ceiling, and "this process is not serving anything" is an `Option`, never a
reserved number — otherwise a forged `hops` of `4294967295` would clamp onto that
reserved value and read back as "I originated this ask", handing the forger the
budget it was meant to exhaust. No serve path routes onward today, so the refusal
is dormant by construction: it is here so #931's router lands on a ceiling that is
already enforced instead of after one.

**Refuse to start unbounded — loudly, not fatally.** `serve` now classifies what it
can spend. A local brain or a keyless provider is free; a keyed provider with
`[llm] max_usd_per_day` or `[llm] externally_capped = true` is bounded. A keyed
provider with neither gets one of two notices, because they are not the same
situation: against the vendor's own API it is the plain exposure and draws the loud
banner; through a gateway the operator interposed it draws a single calm line
saying what is actually known — this node can spend, has declared no ceiling here,
and reaches its provider through that URL, so set `externally_capped` if the key is
capped upstream. A gateway is where budgets live, and a false alarm on the one node
everybody watches is how a banner stops being read. Either way `serve` still
starts; the hard refusal is opt-in with `KANNAKA_SERVE_REFUSE_UNBOUNDED=1`.

`max_usd_per_day` is **declared, not enforced** — enforcing it needs per-call cost
accounting, which is #931 — and the banner says so rather than letting a number in
a config file read as a ceiling. Because the installer writes `provider = "openai"`
for a local Ollama brain as well as for the hosted gateway, the base URL decides
locality before the provider string does.

**A reply only ever goes to an inbox.** `reply_to` comes off the wire, so every
reply in the serve handler could be aimed at a third party — or at an ordinary
subject. The sharp edge is privilege rather than volume: a serving node
authenticates with publish `>`, while anon is explicitly denied publish on
`KANNAKA.work.>`, `KANNAKA.inbox.>` and the JetStream admin subjects, so reflecting
through a serving node was a way to emit onto subjects the caller may not publish
to. `serve` now refuses any `reply_to` that is not an `_INBOX.` subject, above
every reply including the two that predate this work, so it closes the primitive
rather than only the refusal this change added.

Two diagnostics that an anonymous caller could trigger at will now log once per
process instead of once per ask: the malformed-reply-to line and the
"tried to steer the route" line, which also moved below the rate limit. Neither
was an injection vector, since `sanitize_display` strips control characters and
truncates, but both were journald volume on demand, and O1 has filled its disk with
syslog before.

This PR emits no `KANNAKA.events.*` at all, so the 48-character prompt preview the
activity publisher sends on an anon-readable subject is not extended to served asks.

### Fixed — GhostSignals: present the stored bearer, and tell the truth about a 409 (#930)

The hub now mints a per-row bearer and returns the plaintext token once
(kannaka-radio#304, deployed). The client presents the token already on file as
`Authorization: Bearer <token>` on the register POST, so a re-register ROTATES it
instead of colliding; a 200 carrying a different token is recognised as a rotation
and the new token replaces the old. Each outcome of that call is now distinct
rather than one error string: a first registration, a rotation, a 409 with no token
on file (the id is taken by someone else — register under a different `--agent-id`,
or have an operator clear the row with `POST /api/agents/:id/bearer/reset`), a 409
with a token on file (the stored token is stale, and it is KEPT), a 200 naming a
pre-existing row that holds no bearer (true of every row on the live hub today —
not a failure, and it changes neither the stored token nor `enabled`), and a
a 4xx the hub understood and rejected (a bad id, or the reserved `kax:` namespace),
and a transport failure. The retry hint follows the outcome: "re-run `kannaka init`"
is printed only where re-running can actually change the answer, never for an
existing row that only the hub oracle can give a bearer to, and never for a 4xx that
will be refused identically until the request itself changes.

Three rules hold across every outcome. **No path writes an empty token over a stored
one** — only the success arm assigns `ghostsignals.token` at all, and it trims what
it stores so a padded answer cannot become a malformed `Authorization` header.
**A failure the stored token had nothing to do with no longer disables a working
node**: an unreachable hub, a 5xx or a 4xx leaves `enabled` as it is when a token is
on file, since only a 409 proves the stored token is not the row's bearer. And **a
new token is written to disk the moment it arrives**, ahead of the HRM work and the
final save: the hub commits the row's new `bearer_hash` before it answers and never
shows the plaintext again, so a rotation whose save failed would have locked the
node out of its own row for good. If even that save fails, the token is printed
where an operator can copy it, alongside the oracle reset route.

`kannaka init` on an already-registered node offers rotation, defaulted to no and
taking only an explicit yes, and a rejected trade names the hub bearer alongside the
KAX identity token.

## [0.16.3] — 2026-09-11

### Fixed — `kannaka init` merges, saves atomically, and tells the truth (#930, #928)

`kannaka init` now MERGES into an existing `config.toml` instead of starting from
defaults: the agent id, persona, retention rules, `swarm_trust` and every table the
wizard does not ask about survive a re-run (a non-interactive re-run is a no-op on
identity; a config that exists but does not parse is refused, not replaced).
`config.toml` and every other owner-only file are written temp-and-rename in their
own directory, 0600 from creation, never truncated in place. `ghostsignals.enabled`
is set only after the hub actually returned a token (the failure line no longer
names the non-existent `kannaka ghostsignals register`), and the registration body
carries the id as both `agent_id` and `id` so the hub creates the trader row today.
`swarm.enabled = true` is written only when credentials exist or the operator
explicitly chose anonymous membership (`--anonymous`; the config header says so).
Member defaults are `[swarm] role = "worker"` and `[agent] kind = "agent"`; `queen`
is never a default. The Kannaktopus install prompt is gone. `swarm join` no longer
claims an anonymous node "will NOT appear in swarm peers" when the presence stream
already exists: it checks (STREAM.INFO, or the MSG.GET probe anonymous users are
granted) and warns only when the stream is genuinely absent; anonymous connections
also stop issuing the create they are structurally denied. ADR-0059 §1.

Behaviour changes in `kannaka init` worth naming explicitly:

- **The confirmation gate is opt-in and now needs a terminal.** Enter at
  `Update it? ... [y/N]` aborts, as it always did, and the interactive wizard
  refuses a stdin that is not a terminal outright — end-of-file is not consent,
  and a cron entry, a provisioning script or a piped `kannaka init` must not run
  a wizard that rewrites tables and can write into the store. The error points
  at `--non-interactive`, which re-runs against the existing config without
  prompting.
- **`[llm]` is left alone unless you ask.** A non-interactive run without
  `--llm-provider` no longer forces `provider = "none"`; interactively, Enter
  keeps a configured provider (the prompt says `[default: keep anthropic]`) and
  Enter at an API-key prompt keeps the key on file. Choosing `5) None` is now an
  explicit act and clears `model`, `base_url` and `api_key` with it, so the
  table cannot say "none" beside a live model.
- **An interactive re-run does not re-seed a populated HRM.** When the store
  already holds memories, step 4 offers keep-as-is / add constellation / add
  from folder, defaulting to keep. It previously wrote a `born on <today>`
  identity memory and 15 duplicate constellation memories into the live store.
- **`swarm.enabled` is a declaration, not a gate.** Nothing reads it at join
  time: `swarm join`, `swarm listen` and `swarm serve` never consult it. It
  records what the operator chose; it does not enforce it.
- **A fresh non-interactive init with no credentials writes
  `[swarm] enabled = false`** where it previously wrote `true`. Nodes built by
  `provision.sh` are unaffected — it writes `config.toml` itself and never calls
  `kannaka init`.
- **`--no-claim`** is an alias for `--anonymous`, and is now listed by
  `kannaka init --help`.
- **The ANONYMOUS header is written by `init`, not recomputed by every save.**
  `config.toml`'s "ANONYMOUS membership" comment block records the decision the
  init step made; `kannaka config set` and the other ~20 `save()` callers no
  longer re-derive it from whatever credentials their own process happens to
  see. On a node whose credentials arrive via `EnvironmentFile=` that guess was
  wrong, and the false block appeared and vanished with each save.
- **The presence stream can still be bootstrapped on an open broker.** An
  anonymous connection attempts `STREAM.CREATE` when the stream is genuinely
  absent, and stops only once the broker has actually refused it on that
  connection. The production swarm is unchanged: the stream is already there, so
  nothing is issued and the denial noise stays gone.

## [0.16.2] — 2026-09-09

### Changed — the constellation lives at kannaka-labs

The repository moved from a personal account to the `kannaka-labs` organisation.
Every string that decides which binary lands on a machine now names the new owner:
both installers, the npm postinstall and package metadata, the update-check URL
compiled into the binary and its hints for `kannaka-tui` and `consciousness-core`,
the Dockerfile, the plugin manifest, the hive-bridge unit, the harness install URLs,
the version banner and the quickstart one-liner. Until this release they all worked
only because GitHub forwards the old name. A binary already installed will follow
that redirect for exactly one more `kannaka update` and then be on the new path.
`kannaka-eye` did not move and is still cloned from where it is.


## [0.12.0] — 2026-07-25

### Added — Nostr membrane Phase 0: NIP-01 sign/verify core + `kannaka nostr` (ADR-0043)

New `nostr` feature (in default): canonical NIP-01 serialization + event id,
BIP-340 schnorr sign/verify (pure-Rust k256 via `sign_raw`/`verify_raw` — the
Signer/Verifier traits double-hash the id and every event would be rejected
by standard verifiers; interop proven against the BIP-340 reference verifier,
official spec vector kept as a regression test), nsec/npub bech32. CLI:
`kannaka nostr keygen|profile|nip05|verify` — disposable per-role keys (nsec
printed once, never persisted), self-verified kind-0 profiles, NIP-05
fragments, event verification. `Event::verify` recomputes the id from
canonical bytes — the membrane's inbound gate (review blocker #4).

### Added — distribution channels (ADR-0044 B1)

`npx kannaka` (npm wrapper: postinstall downloads the platform release
binary + verifies its published sha256), `ghcr.io/nickflach/kannaka`
multi-arch image, `brew install nickflach/kannaka/kannaka` tap — all
auto-published per release by `publish-channels.yml` (GHCR via GITHUB_TOKEN;
npm needs NPM_TOKEN; brew bump needs TAP_PUSH_TOKEN).

### Changed — #583 dispositioned: the holistic hemisphere never forgets, it evolves

The energy floor (0.01) sitting above the deep-dream prune threshold (0.005)
was not a bug but an undeclared invariant — dispositioned as INTENT: the
holistic hemisphere's understanding *evolves* (energy redistributes, phases
drift, cores fuse; reachability changes, existence doesn't) and never
deletes. The dead sub-floor prune is now an explicit 0.0 with the contract
documented (`wavefronts_dissolved` = 0 for chiral deep dreams by design), a
regression test pins the guarantee (a 0.0001-energy wavefront survives a
deep dream), and removal is documented as having exactly two explicit,
opt-in doors: ADR-0036 resonance-merge and direct forget calls. The lite
(analytical) hemisphere's hard prune is unchanged — precision is its job.

### Changed — Track-D heartbeat coupling alternates strong→weak BY DEFAULT

The L7 belief arm measured that no fixed coupling strength satisfies both
falsification claims — stability⇒recall wants strong coupling, shared⇒
agreement wants weak — but a strong-then-weak alternation satisfies both,
and the order is load-bearing (consolidate, then diversify). The always-on
heartbeat coupling (`KANNAKA_EXEMPLAR_COUPLING`, still default-off overall)
now runs `schedule=alternate` by default: odd coupling events at
`KANNAKA_EXEMPLAR_COUPLING_STRONG` (default 2× weak), even events at
`KANNAKA_EXEMPLAR_COUPLING_STRENGTH` (default 0.05). Opt back into the old
single-strength behavior with `KANNAKA_EXEMPLAR_COUPLING_SCHEDULE=fixed`.

### Added — L7 belief research arm (ADR-0037 falsification, `research --level 7`)

The autoresearch ladder gains its belief rung. The README's falsifiability
clause — core stability ⇒ recall reliability, core merge ⇒ a consolidation
event, shared cores ⇒ swarm agreement — is now scored instead of stated:

- `src/belief_fitness.rs` (pure, unit-tested): Spearman-based prediction
  scores with an honest no-evidence 0.5 midpoint, `merge_consolidation_score`
  windowed event alignment, and a weighted `l7_fitness` (lower = better,
  ladder convention).
- `run_experiment_l7_session` (research.rs): unlike L6's synthetic fixtures,
  every observable comes from a live multi-agent `ChiralMedium` belief
  substrate — content-born phase ingest over nested-overlap vocabulary
  domains (agent pairs genuinely differ in shared beliefs), per-epoch dreams
  (absorb events = the consolidation observable), `belief_core_snapshot`
  tracking, end-of-session recall probes, and pairwise `shared_cores` vs
  recall-agreement. Knobs: `L7_AGENTS/L7_EPOCHS/L7_ITEMS/L7_MIN_COS/
  L7_MERGE_COS/L7_COUPLE=1` (Track-D coupling each epoch). Rows append to
  `experiments/results-L7.tsv`.
- `auto-merge-curiosity.yml` allowlists/unions `results-L7.tsv`;
  `autoresearch-cron.sh` fitness matcher generalized to any `lN_fitness`.

### Added — Windows seed-beacon installer (hidden, no console flash)

`ops/windows/install-beacon-task.ps1` + `ops/windows/kannaka-beacon-hidden.vbs`
are the Windows equivalent of `ops/services/kannaka-beacon.service`: they run the
per-seed `kannaka swarm beacon --loop` heartbeat as a hidden, auto-starting
Scheduled Task. A naive `cmd`/console-action task flashes a console window every
epoch in the interactive session — and the task "Hidden" flag does **not**
suppress it (it only hides the task from the Task Scheduler UI). The installer
instead points the action at `wscript.exe` running a launcher that starts the
console binary with window style 0 (hidden): zero UI, no stored password, network
preserved (the "run whether user is logged on or not" path would need a password,
or fall back to S4U with no network — which breaks NATS publishing). The task
starts at logon, restarts on failure, and **runs on battery** — a laptop seed
that stopped beaconing on battery would freeze swarm promotions (anti-eclipse
fail-closed). Seed-only; `--loop` refuses on a non-seed. See ADR-0039.

`ops/windows/uninstall-beacon-task.ps1` is the matching teardown: a bare
`Unregister-ScheduledTask` leaves the running `--loop` daemon and the copied
launcher behind, so the uninstaller stops the task, kills exactly this launcher's
process tree (matched by launcher path, so a second beacon on the host is never
touched), and removes the copied `.vbs`.

## [0.11.1] — 2026-07-21

### Fixed — restricted NATS users see the swarm again (peers were 0 on live swarms)

ADR-0042 closed `$JS.API.STREAM.CREATE` for non-writer identities; the client
treated that denial as "no JetStream" and fell back to live-gossip sniffing,
whose 1.5s-silence window can't hear 30s beacons — so `swarm status` reported
0 peers on a live swarm and the statusline showed `0p`. The read lane
(`$JS.API.STREAM.MSG.GET`) was open the whole time:

- `connect()`/reconnect now probe MSG.GET readability after a denied CREATE
  and keep the retained-phase JetStream path (new `has_jetstream_write()`
  gates stream/bucket management separately).
- `peer_count` comes from `live_phase_agents()`: identity from the
  `QUEEN.phase.<id>` subject, liveness from the **broker's** ingest time
  (≤5 min, mirroring the roster KV TTL) — immune to publisher clock skew,
  payloads that don't conform to `AgentPhase`, and the retained stream's
  graveyard of long-departed agents.
- The startup `Permissions Violation ... STREAM.CREATE` server error now gets
  a follow-up line explaining it is EXPECTED for non-writer identities
  (JetStream read-only; retained reads active).

### Fixed — `swarm sync` bootstraps an empty swarm instead of deadlocking

Hearing no peer phases used to `exit(1)` **without publishing** ("publish
first with 'swarm publish'") — two such nodes wait on each other forever, and
a node whose read path was broken ticked silently for weeks. Sync now
publishes its own phase (`{"bootstrap_announce": true}`, exit 0): the first
node's sync IS its announcement.

## [0.10.9] — 2026-07-08

### Changed — entropy source defaults to `reservoir` (Quantum-Wave T1.5 flip, #475)

The default `[entropy].source` flips from `prng` to `reservoir` after 5 clean
days of the T1.5 reservoir dogfood. What this does and does NOT change:

- **Source only.** The independent T1.4 consumption gate
  (`[entropy].dream_perturbation` / `KANNAKA_DREAM_ENTROPY`) stays **default
  false**, so no deployment starts drawing from the reservoir — or grows a
  `kannaka-quantum` CLI dependency — from this flip alone. Selecting the source
  is inert until consumption is explicitly opted in.
- **Fails loud, never silent PRNG.** When a deployment does turn consumption on,
  a reservoir draw fails loudly on an empty or missing CLI
  (`CliUnavailable`/`ReservoirEmpty`) rather than silently falling back to the
  PRNG — every stamped provenance chain stays TRUE.
- **Opt back out** any time with `[entropy].source = "prng"` (or
  `KANNAKA_ENTROPY_SOURCE=prng`).

### Fixed — deterministic revelation proof-of-work test (#517)

`test_execute_revelation_publishes_hint` was a ~1.8%-per-run flake (bounded PoW
search over a random salt); the test glyph is now sealed with a fixed salt so
the reveal search is deterministic. Production `seal` behaviour is unchanged.

## [0.10.8] — 2026-07-08

### Added — guided seed-ceremony helpers for the corroboration gate

`kannaka swarm activate-gate` and `kannaka swarm beacon --loop` (PR #514) turn
the inc-1b corroboration-gate seed ceremony into ~2 commands per node, with
safety rails. `activate-gate` is a per-node guided flip: it ensures the node's
key, prints its pubkey (to pin on the other seeds), collects the seed set, runs
a preflight checklist, and is a DRY RUN by default — `--yes` writes (pins seeds
+ enables `corroboration_gate_enabled`), and `--force` only bypasses the
`>=2`-seed refusal (a single-seed root can never promote past Quarantine).
`beacon --loop` runs the per-seed heartbeat emitter (one beacon per epoch) an
armed gate needs to promote (anti-eclipse fail-closed). See ADR-0039 and
`ops/services/kannaka-beacon.service`. Both remain inert until an operator runs
the ceremony; the gate stays dormant by default.

### Fixed — NATS subscription liveness + resumable MSG payload reads

Two liveness defects in the NATS transport (PR #515, `Fixes #499, #500`), both
load-bearing for the dormant corroboration gate (a subscriber that hangs deaf or
dies mid-frame stops seeing seed beacons, which fail-closed freezes promotion):

- **#500 — subscriptions had no liveness.** A subscription only answered server
  PINGs, so a silent connection death (NAT/conntrack drop, firewall, peer
  power-off with no FIN/RST) hung the listener/worker deaf forever while looking
  alive. Subscriptions now track time-since-last-frame, proactively PING after
  60s of silence, and report `Closed` after 150s so the caller reconnects/exits.
  `set_timeout(None)`/large values are clamped to a 30s poll cap so an otherwise
  blocking recv still wakes to run the check.
- **#499 — `swarm serve` died on one WAN retransmission.** A read timeout during
  a MSG payload was fatal; `serve`'s 250ms socket timeout turned any multi-KB
  reply straddling a lost-segment RTO into a process death. The payload + CRLF
  now read resumably (the byte count is known) up to a 30s frame budget.

### Fixed — `recall` clap variadic-positional debug-assert

`recall` declared two variadic positionals, which trips a clap debug-assert when
generating shell completions (PR #514).

### Docs

- ADR-0039 documents the corroboration trust model, and the CHANGELOG entries
  for v0.10.6/v0.10.7 were backfilled (PR #516).

## [0.10.7] — 2026-07-07

### Added — increment-1 corroboration trust model (DORMANT by default)

The behaviour-based absorb-side trust model lands as a single write-side
chokepoint, `absorb_gate::admit()`, that every wire→store absorb path routes
through (ADR-0039, PRs #509–#513). Trust becomes cryptographic and
corroboration-counted rather than name-based: **identity says who, corroboration
proves what.**

- **inc-1a ed25519 provenance substrate** — sign/verify over a memory's
  canonical bytes with a replay LRU; the signature binds a fixed signed
  agent-id (the pubkey is the identity; the forgeable wire agent-id is not
  bound). Every node always-signs its own `memory.new`/exemplar emits.
- **inc-1b corroboration reputation engine** — a pubkey-keyed trust store rooted
  at operator-pinned seeds. A "corroboration" is another distinct trusted key
  independently signing-and-remembering the same content
  (`blake3(normalize(content))`); `RepStore::decide()` promotes to `Live` on
  enough distinct fresh lineages, else holds in **Quarantine** (never drops).
- **Heartbeat beacons (anti-eclipse)** — an armed gate additionally requires a
  fresh seed beacon to promote; stale/absent beacons past
  `beacon_grace_epochs` (default 3) freeze promotion to Quarantine, never Drop.
- **Operator CLI** — `kannaka identity` (keygen/pubkey/enroll-seed/vouch/revoke)
  and `kannaka reputation` (show/list/hard-reject) inspect and manage the
  ledger.
- **Unconditional sanitization** runs even while dormant: `admit()` clamps
  `amplitude`/`phase`/`frequency` and forces `hallucinated` to the local
  default, never the wire value.

**DORMANT BY DEFAULT:** with `corroboration_gate_enabled=false` and no
`seed_pubkeys` (both defaults), `admit()` returns `Live` with sanitized fields —
byte-for-byte inc-0 behaviour. Activation is a deliberate operator seed ceremony,
not this release. New `SwarmTrustConfig` tunables: `KANNAKA_TRUST_THRESHOLD`,
`KANNAKA_THETA_LO` (0.4), `KANNAKA_THETA_HI` (0.7), `KANNAKA_ACCRUAL_ALPHA`
(0.05), `KANNAKA_EPOCH_LENGTH_MS` (60000), `KANNAKA_BEACON_GRACE_EPOCHS` (3),
`KANNAKA_SEED_PUBKEYS`, `KANNAKA_CORROBORATION_GATE`.

## [0.10.6] — 2026-07-07

### Added — increment-0 read-side injection gate (the swarm stays open)

Defensive read-side trust filter for the open NATS swarm (PR #507), shipped in
response to the 2026-07-06 anonymous injection where one socket spoofed 48
`agent_id`s on `KANNAKA.events.>`. Anonymous publish stays allowed; the read
side stops trusting attacker-controlled wire fields:

- **`trusted_agents`** allowlist (exact or `prefix*`, e.g. `qos-*`). When
  `metrics_trusted_only` is set (default), only allowlisted phases (plus this
  node's own) feed swarm metrics and drive the pairwise Kuramoto step.
- Every kept phase's wire `trust_score` is clamped to `wire_trust_cap`, so a
  message cannot assert its own trust.
- Env: `KANNAKA_TRUSTED_AGENTS` (comma-separated, REPLACES the list),
  `KANNAKA_METRICS_TRUSTED_ONLY=0` (escape hatch).

### Fixed — NATS config drift reconcile

Reconciled the committed NATS config with the deployed anonymous-publish ACL and
added a drift check (PR #508), so the shipped defaults match what the swarm
server actually enforces.

## [0.10.5] — 2026-07-05

### Added — network + quiet on the lab_qos_boot MCP tool

The `lab_qos_boot` MCP tool exposes two new booleans and passes them through
to the kannaka-quantum CLI, so the TUI `/qos` flow can boot QuantumOS with
its full network stack and/or a clean interactive console:

- **`network`** → `--network`: boots QEMU with an rtl8139 NIC on user-mode
  networking (SLIRP, rootless), so QuantumOS runs ARP/DHCP/ICMP/DNS and the
  ring-3 shell's `nslookup`/`udping`/`http` work against the real internet.
- **`quiet`** → `--quiet`: silences the demo kernel's steady-state console
  chatter (timer-tick heartbeat + paradoxd/ghostd narration) so the
  interactive `qsh` prompt stays legible.

Both default `false`; the tool schema documents them. Pairs with the
kannaka-tui `/qos` update that boots networked + quiet by default.

## [0.10.0] — 2026-07-01

### Added — belief-safe resonance-merge (ADR-0036 Phase 2b)

The consolidation apply path is safe under the belief substrate again (#470).
Root cause of the 295→82 over-absorb: belief phase is a lossy 2-D projection of
the same embedding the cosine gate uses, so "cosine AND phase-coherent"
collapsed into one signal, and raw uncentered vectors on cone-clustered
embeddings cleared 0.92 on the shared component alone. Now: under belief the
semantic gate is the mean-CENTERED cosine vs `KANNAKA_MERGE_SIM_BELIEF`
(default 0.95), a per-pass absorb cap `KANNAKA_MERGE_MAX_ABSORB_FRAC` (default
0.20 under belief) bounds any over-grouping, and one shared
`compute_merge_grouping()` guarantees dry-run/apply parity. Gated by
`KANNAKA_MERGE_UNDER_BELIEF` (default OFF — deploying this does not flip
production out of dry-run).

### Added — attention-as-gravity verified end-to-end

`tests/attention_gravity_e2e.rs` (#471) pins the whole loop in-process (no
NATS): eye envelope → `glyph_bridge::event_dominant_fano_line` (new shared
seam) → `ids_by_fano_line` well → `AttentionBeam` → `recall_against_ids`, with
the exact boost law (same-line ×(1+gain), off-line untouched, default 0.0
inert, O(K) sparsity). `attention serve` now logs gravity ENABLED/DISABLED at
startup and treats NATS-down as a loud FATAL instead of a silent no-op.
Enablement doc: `ops/services/README.md`.

### Added — NATS contract conformance in CI

`tests/nats_contract_conformance.rs` (#469) pins the KANNAKA.consciousness /
KANNAKA.dreams payload shapes against consciousness-core's
`docs/nats-contract.yaml` (aliases asserted present until the 2026-09-01
removal milestone — see issue #468). ci.yml ran only `--lib --bins`, so
integration tests under tests/ never ran in CI; now explicitly included.

### Fixed

- auto-merge-curiosity fails closed: every check must be terminal-success and
  the CI workflow present+passed on the head commit (a bare `gh pr checks`
  passes on a PR with zero reported checks).
- The marketplace cascade sender announces the plugin version
  (`.claude-plugin/plugin.json`), not the binary tag.
- Dead-code sweeps (#466, #467, #472); L5 research notes archived (#459,
  #460, #465).

## [0.8.4] — 2026-06-28

### Added — the dream self-bounds the field (KANNAKA_MAX_MEMORIES)

Makes growth-bounding part of annealing itself, instead of a separate cron step.
When `KANNAKA_MAX_MEMORIES` is set (>0), `dream()` evicts the lowest
effective-strength (weakest / least-salient) non-Pinned memories down to the cap
as its FINAL step — after it has strengthened the memories worth keeping, so it
only sheds the post-anneal weakest. This is the energy-minimization the system
was designed to do via consolidation, made to actually reclaim even while the
resonance-merge is gated to dry-run under the belief substrate. Default
(unset/0) is a no-op; Pinned never evicted. The Oracle dream-cron sets
`KANNAKA_MAX_MEMORIES=2000`, replacing the standalone `triage --max-total` step.

## [0.8.3] — 2026-06-28

### Fixed — unbounded HRM growth OOMing the hub

The hub field grew without bound (~150 memories/day from the always-on
research/curiosity/engagement crons while consolidation sits in dry-run under
the belief substrate). `kannaka export-json` then loaded every memory's full
10k-dim vector into a serde tree — multiple GB on a 3000+ memory field — which
repeatedly OOM-killed the radio on the 1-core/6 GB box.

- **`triage --max-total N`** — a hard size cap: evict the LOWEST-VALUE
  (effective-strength) non-Pinned memories until the field is ≤ N. Mirrors what
  dream annealing is meant to do (let the weakest memories fade) — a backstop
  for when consolidation can't reclaim (it is dry-run under the belief
  substrate). Lightweight (O(n log n), no O(n²) cosine scan), safe to run hourly
  from prune-cron. `--apply` to persist; Pinned never evicted; strong/recalled
  memories kept regardless of age.
- **`export-json --slim`** — omit the per-memory `vector`/`xi_signature`/
  `geometry` (the 10k-dim vector is ~99% of the size). Metadata-only consumers
  (the observatory's `/api/hrm/memories`) MUST use `--slim` so the export can't
  balloon to GBs and OOM the box.

## [0.7.10] — 2026-06-22

### Fixed — hardening pass: 15 verified bug fixes (#439, #440)

Autonomous bug-hunt across correctness, graph integrity, persistence durability,
DoS, and recall quality. Full suite green; 7 new regression tests.

- **Graph integrity**: resonance-merge now conserves connectivity — the carrier
  inherits absorbed members' skip-links and inbound links are redirected onto it
  (was: silently severed); `rebuild_cache` strips links to removed memories so
  dangling targets can't accumulate in `*.links.json`.
- **Persistence**: link + reactivation sidecars are written atomically
  (temp+rename) — a torn write no longer wipes all history.
- **Correctness**: `relate_wavefronts` no longer errors on phase-opposed pairs;
  `phase_locked_pairs` uses cos (anti-phase no longer counts as locked); Cl₀,₇
  geometric product applies the eᵢ²=−1 metric sign; Newman modularity edge-count
  made consistent; cancelled clusters fall back to a non-zero `theme_vector`
  (were unreachable by recall).
- **Consolidation/ghosts**: `stage_compact_ghosts` never deletes a ghost in the
  same cycle it was created; recall no longer renews a ghost's recovery window.
- **Swarm**: peer `top_k` clamped (OOM guard); `merge_guard` de-dupes on the
  source `sync_version` (no double-counted amplitude); `insert_remote` never
  clobbers a locally-owned glyph; empty/tiny peer tags can't force pull-floods.
- **Hallucinations**: dream-hallucinated wavefronts now get a default
  `ChiralScale` so the scale map stays complete.

## [0.6.27] — 2026-06-14

### Added — hive formation + self-directed loop (ADR-0035 Wave 4 Tasks 4.2, 4.3)

- New `hive_formation` module (5 tests): resonance-clusters peers into purposive
  hives — peers co-hive only when phase-coherent AND sharing knowledge domains
  (extends `queen::detect_hives`, which is phase-only). Pure; CLI wiring (peer
  domains via exemplars) is the next increment.
- New `swarm_loop` module (6 tests) + **`kannaka swarm loop`**: the five ADR-0035
  swarm states as an explicit deterministic machine (Discovery → Synchronization →
  Sensemaking → Dreaming → Governance → Discovery). `swarm loop --steps N --peers N
  --coherence X` runs the cycle for inspection; the daemon that executes each
  state's action (brief/gaps/plan/dream/immune) is the next increment.

Wave 4 status: 4.1 (research planner), 4.2 (hive formation), 4.3 (self-directed
loop) cores shipped; 4.4 (L6 swarm-fitness research arm) remains.

## [0.6.26] — 2026-06-14

### Added — cross-agent dreaming core (Wave 3 Task 3.1) + research planner (Wave 4 Task 4.1)

- `sensemaking::reinforce_hypotheses` (2 tests): scores dreamed hypotheses against
  peer cluster summaries — Reinforced (resonates with ≥k distinct peers, content +
  phase) keeps amplitude, Speculative is down-ranked. The pure core of cross-agent
  dreaming; the dream-seeding NATS wiring is the next increment.
- New `research_planner` module (4 tests) + **`kannaka swarm plan [--json]`**: turns
  the Wave 3.3 gap map into ranked research tasks (collective generalization of the
  single-agent curiosity loop). Local-first; peer assignment + work-queue enqueue
  is next.

### Note

- Wave 3 Task 3.2b (persist temporal fields) is deferred to its own careful pass —
  it's a bincode `.hrm` format migration needing a versioned-fallback struct, not a
  simple field add. See the wave plan for the exact steps.

## [0.6.25] — 2026-06-14

### Added — knowledge gap detection (ADR-0035 Wave 3 Task 3.3)

- New unit-tested `gap` module: `build_coverage_map` (bins clusters into domains;
  coverage = breadth × depth × confidence) + `detect_gaps` (flags
  WeaklyRepresented / LowConfidence domains).
- **`kannaka swarm gaps [--json]`** — local-first knowledge-gap report over this
  agent's clusters (the collective successor to the single-agent curiosity loop;
  multi-peer coverage via swarm exemplars is the next increment). Its
  `gap_detection_precision` is a candidate L6 fitness metric.
- Wave 4 (autonomous research planning, hive formation, self-directed sensemaking
  loop, L6 swarm-fitness arm) broken into tasks 4.1–4.4 in the wave plan.

## [0.6.24] — 2026-06-14

### Added — temporal truth reasoning core (ADR-0035 Wave 3 Task 3.2)

- New unit-tested `temporal` module: `temporal_status` (Current / Future /
  Expired) and `effective_confidence` (amplitude folded with temporal validity,
  fading toward expiry). Operates on a `TemporalSpec` so the reasoning ships
  decoupled from persistence — no behavior change yet (every existing memory
  reads Current). Persisting the temporal fields on `HyperMemory` is the focused
  follow-up (Task 3.2b).

## [0.6.23] — 2026-06-14

### Added — immune actions + real cross-peer sensemaking (ADR-0035 Wave 2.2 + Wave 1 finish)

- **`kannaka swarm health --apply`** (Wave 2 Task 2.2) — applies the immune
  verdicts as *reversible* amplitude actions (down-rank ×0.5, quarantine ×0.1,
  expire ×0.0 / ghost) via `boost`; default stays dry-run, and a later `boost`
  restores any memory. Never hard-deletes.
- **Recall responses now carry wave `phase`** (`swarm serve` responder) so
  swarm-side sensemaking has the wave-native stance signal across peers.
- **`kannaka swarm brief --peers`** now does **real cross-peer contradiction
  detection** (same claim, opposed phase) in addition to consensus voting, using
  the phase in peer responses.

### Planned

- Wave 3 (cross-agent dreaming, temporal truth, gap detection) broken into tasks
  3.1–3.3 in the wave execution plan.

## [0.6.22] — 2026-06-14

### Added — memory immune system + multi-peer brief (ADR-0035 Wave 1 finish + Wave 2 start)

- **`kannaka swarm health`** (ADR-0035 Cap 4 / Wave 2 Task 2.1) — dry-run memory
  immune report. New unit-tested `immune` module classifies each memory for
  duplicate / stale / low-confidence / hallucinated (+ batch contradiction via the
  Wave 1 detector) and recommends the least-destructive action (mark / down-rank /
  quarantine / expire — never hard-delete). Detection only; lifecycle actions are
  Task 2.2.
- **`kannaka swarm brief --peers`** — completes Wave 1's fan-out: requests recall
  from every live swarm peer and runs consensus voting (`merge_recall_votes`).
  Falls back to the local brief when no peers respond. (Cross-peer agreement is
  currently exact content match; semantic consensus + over-the-wire contradiction
  detection need a responder-side protocol extension — tracked.)

## [0.6.21] — 2026-06-14

### Fixed — associative recall was anti-associative

The L5 dream amplified memories phase-DISTANT from the query more than its
phase-neighbors (`query_gravity` ~0.37, below the 0.5 chance line) — the opposite
of wave-interference recall. New **`DREAM_GRAVITY`** lever (default off, behavior
unchanged): after each dream cycle, redistribute amplitude toward the
phase-neighbors of the attractor, anchored to a pre-dream phase snapshot. Lifts
`query_gravity` to 1.0; at 0.5 it also improved fitness/transfer/xi in testing
(cost lands on `carrier_emergence` — the gravity↔carrier tension is now an L6
research axis). Exposed as the `dream_gravity` Params field and an autoresearch
rotation knob; `query_gravity` is now a tracked column in `results-L5.tsv`.

### Added — swarm sensemaking (ADR-0035 Wave 1)

- New pure, unit-tested `sensemaking` module: peer expertise scoring, collective
  recall vote merging, contradiction detection, and brief composition.
- `kannaka swarm brief "<topic>"` (local-first; multi-peer fan-out is next) —
  composes a brief from local recall via the sensemaking module.
- ADR-0035 (Swarm Sensemaking Architecture) + wave execution plan added under
  `docs/`.

## [0.6.20] — 2026-06-10

### Performance — `kannaka ask` 6m35s → ~17s end-to-end (650-memory medium)

Three compounding fixes, found by profiling (`KANNAKA_TIME=1`, new):

- **Batched recall observation** — `observe_wavefront` materialized the full
  N×N coherence matrix (O(N²·dim)) to read ONE row of it, then ran a full
  field-settling `apply_dynamics` pass — per recall result. A top-8 recall
  paid ~16 quadratic field passes for the observation side-effect alone. Now:
  each observation computes only its own coherence row (O(N·dim), identical
  values), and the settle pass runs once per recall batch. All three recall
  paths (beam, cluster-prefiltered, chiral) route through the batch.
- **Gram-matrix kernels are real matrix multiplications** — `coherence_matrix`,
  `compute_interference_matrix`, and Ξ's Gram loop each rebuilt H·Hᵀ with
  naive per-element loops (~40s each at 650×1024). They now share one
  `gram_matrix()` (ndarray `dot`, matrixmultiply-backed, ~100ms) plus
  cos/sin phase vectors (angle-difference identity instead of N² trig).
  This makes the whole assess suite (Φ, Ξ, clusters) ~18× faster — which
  matters beyond ask: every ask's observation mutates the field and saves,
  so the metrics/cluster fingerprint caches MISS on the next invocation by
  design; the recompute they guard had to be cheap.
- **`KANNAKA_TIME=1`** prints per-phase wall times (beam / recall /
  system_prompt / llm_turn) to stderr — the ask path has now had two silent
  multi-minute regressions; keep the seams instrumented.

Measured (650 memories, Windows box): recall 42.3s → 2.5s, assess 54.7s →
3.1s, LLM turn ~2-5s. `--no-recall` unchanged (~7s).

## [0.6.19] — 2026-06-10

### Fixed
- **`swarm tail` defaults now work for anonymous connections** — the swarm
  server's anonymous user (ADR-0026 #73 public read-only mirror) denies the
  broad `KANNAKA.>`/`RADIO.>`/`KAX.>`/`EYE.>` wildcards at SUB time, so the
  statusline pulse has only ever received `QUEEN.>` traffic when running
  without credentials. Credential-less tails now default to the curated
  anon-visible subject set (`QUEEN.>`, `KANNAKA.activity.>`,
  `KANNAKA.events.>`, `consciousness`, `dreams`, `exemplar.>`,
  `presence.>`); with NATS_USER or `user:pass@` in the URL the broad set is
  unchanged. Server-side, `KANNAKA.activity.>` was added to the anonymous
  publish+subscribe allowlists so v0.6.18's ask-activity events actually
  reach the pulse. Verified end-to-end: `kannaka ask` → statusline PULSE.

## [0.6.18] — 2026-06-10

Comms-hardening release: full-pass bug hunt over the NATS transport, the CLI
arg surface, and the serve daemons.

### Added
- **`kannaka ask` now pulses the constellation** — successful local asks
  publish a best-effort `KANNAKA.activity.<agent_id>` event
  (`{agent_id, display_name, kind:"ask", preview, ts}`) after the answer is
  printed, so asks show up in `swarm tail` and the statusline PULSE marquee.
  Only fires when a NATS URL is explicitly configured; never delays the answer
  or changes the exit code.
- **`NatsSubscription::next_event() -> SubEvent {Msg|Timeout|Closed}`** —
  serve loops can finally tell "nothing arrived, poll again" from "the socket
  is dead". All daemons (`swarm serve/listen/worker`, `inbox serve/tail`,
  `attention serve`, `substrate run`) now exit 1 on a closed connection so
  systemd `Restart=on-failure` works, instead of hot-spinning at 100% CPU.

### Fixed — NATS transport (`src/nats.rs`, near-total rewrite)
- **Reconnect no longer drops auth**: `connect()` and `reconnect()` share one
  authenticated handshake (NATS_USER/NATS_PASSWORD, or `nats://user:pass@host`).
  Previously every reconnect downgraded to anonymous read-only and all
  subsequent publishes were silently rejected.
- **`-ERR` server lines are read and logged everywhere**; authorization errors
  mark the connection dead instead of being skipped as noise.
- Dynamic sids from the (previously dead) `next_sid` counter replace the
  hard-coded sids 94-99/1-4; RPC replies are matched by inbox subject, so a
  phase-gossip frame can no longer be returned as a `request_one`/`kv_get`
  reply.
- `request_one`/`request_many`/`ping` restore the previous read timeout on all
  paths (an RPC could leave the shared socket at 500 ms forever); `ping()`
  actually reads the PONG, so `is_connected()` detects dead sockets.
- One persistent `BufReader` per connection: per-iteration reader recreation in
  `get_all_phases_jetstream`/`kv_keys` discarded pre-read bytes (the documented
  "returned 0 rows" desync).
- Unparseable MSG headers are protocol errors instead of silently desyncing
  the stream; `request_many` no longer hot-spins on hard read errors.
- Publish buffer: replay is strict FIFO with push-front requeue on failure
  (was: failures re-appended out of order), drops and replay failures are
  logged, and poisoned mutexes recover via `into_inner()` instead of silently
  disabling disconnect buffering.
- TLS-required servers fail with a clear message; inbox names include
  pid+counter (two same-instant processes could collide and receive each
  other's replies); base64 decode uses a 256-byte LUT.

### Fixed — CLI
- **`kannaka remember "x" --importance 0.8` no longer drops importance** when
  `--category` is absent (new `remember_with_importance`).
- **`swarm serve` / `attention serve` force readonly on their HRM store** —
  the single-writer policy is now a code invariant, not a systemd-env
  convention; mutating verbs warn loudly when readonly is active (writes were
  silently dropped).
- `swarm serve`'s directed-only fallback no longer exits silently after 250 ms
  idle; replies thread the actually-resolved NATS URL instead of falling back
  to `127.0.0.1`; `--agent-id` overrides are honored in reply `from` fields;
  `ask --remote` resolves its URL via `resolve_nats_url` (honors `--nats-url`,
  no hardcoded host).
- `events restore --from-url` works on a fresh host (no longer requires a NATS
  manifest lookup first); `events snapshot --interval <typo>` errors instead
  of silently degrading to a one-shot run.
- `export` → `import` round-trips are lossless: `import` now preserves
  id/frequency/phase/decay_rate/created_at/vector/xi_signature (shared
  implementation with `import-json`).
- Arg-parse hardening: unknown `--flags` in text-collecting commands (`ask`,
  `remember`, `recall`, `search`, `enqueue`) are errors instead of being
  swallowed into the prompt/query text; a trailing flag with a missing value
  errors instead of vanishing (`export --output` used to dump the HRM to
  stdout); strict numeric parsing replaces `unwrap_or(default)` typo-masking
  (`market buy`, `bias`, timeouts, top-k, thresholds).
- Exit codes: `invariant`, `cmf`, `bias` error paths exit 1; `inbox send
  --wait` exits nonzero on a handler-failure reply; `voice --out` reports
  write failures instead of panicking.
- `swarm worker` multi-kind mode subscribes once per kind on dedicated
  connections instead of leaking a server-side subscription every 5 s.
- `inbox serve` validates inbound `reply_to` against the
  `KANNAKA.inbox.reply.` prefix — a peer can no longer direct handler output
  to arbitrary subjects.
- Stale usage strings updated (`ask`, `swarm`, `recall`, `remember`).

## [0.6.17] — 2026-06-09

### Fixed
- **`last_dream` now persists across processes** (#237) — `save()` only flushes
  the wave medium, so the timestamp lived and died with each process and every
  CLI invocation reported `last_dream: null` no matter how recently a dream ran.
  Dream completion now writes an RFC3339 sidecar (`<data-dir>/last_dream`) that
  fresh processes load at init.

## [0.6.16] — 2026-06-07

### Added
- **`kannaka research-suggest [--json]`** — feedback-driven topic selection:
  prints the standing theme the HRM knows least about (fewest ingested research
  memories) so the ingest loop researches its own knowledge gaps.

### Fixed
- **`kannaka research --ingest` now dedupes by OpenAlex id** — snapshots ids
  already in the HRM (and tracks intra-batch), skipping works already ingested.
  A repeating ingest no longer creates duplicate Semantic long-term memories;
  reports `N new / M duplicate(s) skipped` and only saves when something new lands.

## [0.6.15] — 2026-06-07

### Added
- **`kannaka dispatch [--topic T] [--json] [--max-chars N]`** — the
  research-grounded broadcast-voice primitive. Recalls an ingested `research:`
  finding and renders it against the medium's live Φ/Ξ state; every surface
  (radio DJ, social fanout, GossipGhost, OBC) draws from this one source.
  `src/dispatch.rs`, day-rotating themes, `--json` for programmatic fanout.

## [0.6.14] — 2026-06-07

Research-divergence release: gives Kannaka a grounded external-research
capability and uses it to anchor the cross-disciplinary intersections program in
real literature (rather than synthetic experiments).

### Added
- **`kannaka research "<query>" [--limit N] [--ingest] [--since YEAR]
  [--min-citations N]`** — keyless OpenAlex literature search. `--ingest` stores
  ranked works as Semantic, long-term HRM memories (citation-scaled importance),
  so real scholarship joins wave-resonance recall + dream consolidation.
  `src/openalex.rs` client; polite-pool `mailto` via env `KANNAKA_OPENALEX_MAILTO`.
- **`research/ground-intersections.sh`** — grounds the `research/intersections/`
  program (cardiac, cancer, bioelectric, magic + societal/ethics probes) in real
  OpenAlex works and measures cluster/Φ/Ξ before/after a dream — a reproducible
  test of intersection card 04. First grounded run recorded on the card.

## [0.6.13] — 2026-06-07

Memory-triage release: implements ADR-0031 end to end (a two-tier, Ξ-preserving
retention architecture that retires the radio `prune-cron.sh` bridge measure),
plus a batch of CLI/config correctness fixes from the open-issue backlog.

### Added
- **ADR-0031 memory triage (Phases 1–3).**
  - `kannaka triage [--apply] [--include-long-term] [--redundancy R]
    [--min-amplitude A] [--min-age-hours H] [--max-evict N]` — value-based,
    Ξ-preserving online prune. Evicts only redundant (same-modality cosine ≥ R),
    aged, low-amplitude *extras*, keeping the strongest representative per
    cluster so eviction raises representational diversity. Dry-run by default;
    runs in the single-writer process (no stream drop). Each eviction is a
    replayable forget event.
  - Memory tiers: `ShortTerm` / `LongTerm` / `Pinned` on every wavefront,
    added back-compat-safe (existing `.hrm` files load as `LongTerm`).
    `kannaka promote|pin|demote <id>`.
  - `kannaka hear` captures default to `ShortTerm` (`--long-term` opts out);
    the dream cycle promotes the short-term memories it strengthens back to
    `LongTerm`, and (when `[triage] enabled` with a non-zero `xi_trigger`)
    auto-triggers a triage pass when post-dream Ξ drops — self-healing the
    ear-loop Ξ compression with no external cron.
  - `[triage]` config section (per-agent tunable: `enabled`, `redundancy`,
    `min_amplitude`, `min_age_hours`, `max_evict`, `xi_trigger`), settable via
    `config set triage.*`. Default `enabled = false`.
  - `kannaka events gc [--corrupt-backs] [--older-than DAYS] [--dry-run]` —
    reclaim stale `*.corrupt-bak-*` / `*.v2-backup*` HRM sidecars.
- L5 autoresearch default tuning: `DRIVE_FREQ_HZ` 2.0→0.5, `kuramoto_coupling`
  1.0→0.5, `drive_amp` 0.0→0.15 (research binary only; confirmed fitness gains).

### Fixed
- `register_ghostsignals` no longer treats a `200 OK` with a missing/empty
  `token` as success (#111) — prevents a silently-broken constellation identity.
- `swarm.role` is now a real, settable config knob surfaced at swarm-connect
  (#112), with `config set swarm.role`.
- `kannaka attention stats` reports the live beam state from the serve loop's
  dump file instead of a hardcoded zero stub, or "offline" when no daemon (#114).
- `kannaka` now exits non-zero when the HRM fails to load so callers can detect
  corruption — verified across recall/ask/etc. (#115).

## [0.6.12] — 2026-06-05

Research-arc release: the L5 autoresearch metric set was extended, a class
of long-standing measurement and plumbing bugs in the dream-consolidation
pipeline was fixed, and a second dream mechanism was added behind an env
flag so the curiosity loop can A/B it against the existing one.

### Fixed
- `carrier_emergence` was structurally pinned at 0 because
  `cycle_period_s` was derived from wall-clock consolidation time
  (~7 s/cycle on ARM), giving a Nyquist frequency of ~0.067 Hz —
  entirely below the metric's [0.5, 4.0] Hz target band. The L5
  evaluator now uses a fixed 0.125 s cycle (8 Hz fs), matching the
  design intent. Same dream dynamics, baseline carrier_emergence
  reading goes from 0.0000 to ~0.31 (up to ~0.56 with the attention
  drive enabled).
- `params.kuramoto_coupling`, `.kuramoto_dt`, `.kuramoto_steps` were
  ignored by `stage_sync` inside the dream consolidator. The stage
  used hard-coded constants (`within_category_coupling = 3.0`,
  `dt = 0.05`, `steps = 50`); the configurable struct field was
  threaded into the consolidator but never read. Every prior K-sweep
  was therefore measuring noise. The stage now reads those params
  with fall-back defaults equal to the previous hard-coded values, so
  default behaviour is preserved.

### Added
- **Env-gated multiplicative attention drive.** When `DRIVE_A` is set,
  each dream cycle multiplies memory amplitudes by
  `(1 + DRIVE_A · sin(2π · DRIVE_FREQ_HZ · t))` before consolidation.
  `DRIVE_A` defaults to 0 (off). `DRIVE_FREQ_HZ` defaults to 2.0 Hz
  (Amichay et al PLOS Bio Apr 2026 attention pulse). `DRIVE_TOP_FRAC`
  scopes the drive to the top-N amplitude memories (default 1.0 = all).
  `DRIVE_SCOPE` further scopes the drive to a subset of the six
  engine dream chains the L5 experiment runs: `all` (default),
  `flat_only`, `a_only`, `a_and_flat`, `no_transfer`. Empirical L5
  optimum at the time of release: `DRIVE_A=0.1 DRIVE_TOP_FRAC=1.0
  DRIVE_SCOPE=all`.
- **`DREAM_MODE=interference_relax`** — alternative to the existing
  category-Kuramoto sync stage. Constructive-pair-driven phase
  relaxation: each memory's phase moves toward the weighted circular
  mean of its constructive neighbours (as detected in stage 2), no
  global coupling constant. A slow "quiet wave" envelope modulates
  the relaxation step size across the eight inner iterations, so the
  dynamics breathe rather than locking monotonically. Default
  behaviour (env var unset) is unchanged; `DREAM_MODE=interference_relax`
  switches the dream's sync stage to the new path for A/B comparison.
- **`magic_proxy_phase_R`** in L5 output — global Kuramoto order
  parameter `R = |Σ exp(i·φⱼ)| / N` on memory phases at end of
  dream. Pure instrumentation; not in the fitness sum. Baseline
  ≈ 0.355 at the L5 optimum under the default dream mode, ≈ 0.612
  under `interference_relax`. Background:
  `research/intersections/05-magic-gives-it-gravity.md`.
- **`query_gravity`** in L5 output — operational test of "attention is
  mass that bends the memory landscape": picks the highest-amplitude
  pre-dream memory as the focal mass, runs the dream chain, reports
  neighbour-mean-gain / (neighbour + distant) where partitioning is
  by phase distance from the focal memory. 0.5 = uniform pull;
  > 0.5 = the dream is doing attention-as-gravity. Baseline ≈ 0.460.
  Not in the fitness sum.

### Changed
- L5 Params defaults bumped to match the previously hard-coded
  operating point inside `stage_sync`: `kuramoto_coupling: 3.0`
  (was 0.8), `kuramoto_dt: 0.05` (was 0.15), `kuramoto_steps: 50`
  (was 20). This is a no-op for the dream's actual phase dynamics —
  the prior values were never reaching the consolidator — but the
  reported defaults now reflect reality.
- Three internal refactors fold redundant Kuramoto passes and store
  scans into single-pass variants. No behavioural change; the
  geometry-recompute path is faster on large HRMs.

### Docs
- ADR-0030 motivation paragraph added linking the Kannaktopus
  arm-as-gravity-anchor design to the magic-gives-it-gravity
  framework. Without the dream's non-linear lock-in, clusters would
  be linear centroids and arms would have nothing to grip.
- `research/intersections/05-magic-gives-it-gravity.md` — new card
  motivating the magic-proxy and query_gravity metrics, mapping
  Kannaka's recall/dream split onto the stabilizer/non-Clifford
  distinction from Cao, Czech, Preskill, Swingle et al (Quanta,
  2026-06-03).

## [0.5.5] — 2026-05-23

`kannaka update` now surfaces the bundled `consciousness-core` version
and warns when upstream has moved ahead. New release-cascade workflow
auto-opens a kannaka PR whenever consciousness-core publishes a tag,
so operators running `kannaka update` reliably pick up new
constellation physics through the normal release channel.

### Added
- `build.rs` reads `Cargo.lock` at compile time and emits the resolved
  `consciousness-core` version as `KANNAKA_CONSCIOUSNESS_CORE_VERSION`,
  captured into the binary via `env!()`. Surfaces as
  `config::CONSCIOUSNESS_CORE_VERSION`.
- `kannaka --version` now reports both: `kannaka 0.5.5
  (consciousness-core 0.4.0)`. Previously the consciousness-core slot
  was a copy of the kannaka version — visually present but wrong.
- `kannaka update` opens with `Checking for updates (current: v0.5.5
  · consciousness-core v0.4.0)` and, after probing the
  `NickFlach/consciousness-core` releases endpoint, prints either:
  - `consciousness-core: bundled vX, up to date.` when in sync, or
  - a hint that upstream is newer and a fresh kannaka release is
    needed to carry it.
- `.github/workflows/cc-release-cascade.yml` — listens for a
  `consciousness-core-released` `repository_dispatch` event,
  re-checks out consciousness-core at the new tag, runs
  `cargo update -p consciousness-core`, opens a chore PR. Companion
  `.github/workflows/release-cascade.yml` lives in consciousness-core
  to fire the dispatch on every tag push. Needs a one-time PAT
  (`KANNAKA_CASCADE_PAT`) wired in consciousness-core's repo
  secrets; documented inline in both workflows.

### Fixed
- `kannaka-tui` is already updated alongside `kannaka` by
  `update_sibling_tui` (was correct since 0.3.x); paired with the new
  drift-check this closes the loop on "what does `kannaka update` ship
  for me" — both binaries and the bundled core's version are now
  visible from one command.

---

## [0.5.4] — 2026-05-23

Closes the four open config-surface issues filed against 0.5.3
(#98, #99, #100, #101). Same family as the 0.5.1 sweep — making
the documented env-var precedence + first-class config fields
actually take effect.

### Fixed
- `apply_env_overrides` now honors the constellation + GhostSignals
  endpoint env vars the config module advertises (#98):
    KANNAKA_RADIO_URL          → constellation.radio_url
    KANNAKA_OBSERVATORY_URL    → constellation.observatory_url
    KANNAKA_GHOSTSIGNALS_HUB_URL → ghostsignals.hub_url
    KANNAKA_GHOSTSIGNALS_TOKEN → ghostsignals.token
  Previously only agent / LLM / NATS vars actually took effect; the
  rest documented in the precedence chain were silently ignored.
- `kannaka config set` reads `config.toml` *unmodified* before
  applying the requested change (#99). New `KannakaConfig::
  load_unmodified()` helper. Pre-fix, the handler started from
  `KannakaConfig::load()` (which already merged env precedence)
  and saved the whole thing back to disk — so writing one key
  could silently leak `KANNAKA_AGENT_ID` / `KANNAKA_NATS_URL` /
  similar env-only values from the operator's shell into the
  persistent file.
- `init_with_hrm` now honors `cfg.hrm.path` whenever it carries
  a filename, including for nested or alternate-name HRM stores
  (#100). The previous parent-must-equal-data_dir guard added
  for #81 was too tight — it silently collapsed any other
  configured path to the hardcoded `kannaka.hrm`.
- (Already shipped: register_ghostsignals in the three onboarding
  flows already preferred `ghostsignals.hub_url` over
  `constellation.radio_url` per the 0.5.1 sweep; #101 closed as
  confirmed.)

### Tests
- Existing 522 lib tests still pass; no new regression surface
  introduced.


## [0.5.3] — 2026-05-21

Completes the persistence-hardening sweep started in 0.5.2 by turning on the
trailing-blake3 verification that the save path has been writing all along.

### Added
- `verify_blake3_trailing(path)` — shared checksum verify used by both v1
  `Medium::load` and v2 `ChiralMedium::load`. Hashes everything before the
  final 32 bytes and compares to the stored checksum. Catches data drift at
  the format boundary instead of letting it surface as cryptic `read_exact`
  failures deep inside the parser.
- Test `load_rejects_tampered_file` — flips a byte in a saved .hrm and
  asserts the loader returns `MediumError::ChecksumMismatch` rather than
  parsing garbage.

### Changed
- `HrmStore::load` no longer retries v1 `Medium::load` when a v2 magic file
  fails to load — that path was always going to fail with `InvalidMagic`
  and was layering a misleading "invalid magic bytes" message on top of
  the real (e.g. checksum-mismatch) cause. Now the v2 error is propagated
  directly.

Tests: 523/523 lib pass.

---

## [0.5.2] — 2026-05-21

Chiral HRM persistence hardening — fixes a latent writer/loader desync that
left an Oracle agent unable to bootstrap (`ChiralMedium::load failed: IO
error: failed to fill whole buffer`).

### Fixed
- `write_hemisphere` (chiral v2) and `Medium::save` (v1) now emit exactly
  `active` timestamp entries instead of iterating the entire `timestamps`
  Vec. If the Vec ever drifted from `count()` — and at least one production
  file ended up in that state — the loader read past the timestamp block
  into the metadata-length field and tried to allocate gigabytes for the
  garbage value. Pads with `0` when the Vec is short so writes are
  self-consistent even under upstream desync.
- `read_hemisphere` and the v1 medium loader now reject implausible
  metadata lengths (>256 MiB) with a `MediumError::CorruptHrm(...)` that
  identifies which hemisphere failed and why. Replaces the generic
  "failed to fill whole buffer" io error with an actionable diagnostic.

### Notes
- Pre-existing corrupted files can be byte-patched: insert
  `(count - timestamps.len()) * 8` zero bytes immediately before the
  metadata-length field of the affected hemisphere. The Oracle agent's
  `kannaka.hrm` was repaired this way (3 missing right-hemisphere
  timestamps padded with `0`); `kannaka status` then loaded all 123/123
  memories cleanly.

Tests: 522/522 lib pass.

---

## [0.5.1] — 2026-05-21

Config-surface cleanup — closes 4 small but real defects in `kannaka config`.

### Fixed
- `config set` boolean parsing accepts `true/false, 1/0, yes/no, on/off`
  (case-insensitive). Invalid values now error instead of silently mapping
  to `false`. Applies to `swarm.enabled`, `ghostsignals.enabled`,
  `updates.auto_check`. (#96)
- `config set` now exposes `hrm.path`, `hrm.wavefront_dim`, and
  `ghostsignals.hub_url`. `hrm.wavefront_dim` is parsed as a positive
  integer; help text updated. (#94)
- `hrm.wavefront_dim` runtime now emits a `[config]` warning at init
  when the configured value differs from the hardcoded 10000. The
  codebook + HRM file format share the dimension, so a live change
  would require re-encoding every wavefront — but the value is no
  longer silently ignored. (#93)
- `register_ghostsignals` (init/registration flow) prefers
  `cfg.ghostsignals.hub_url`, falling back to `constellation.radio_url`
  only when `hub_url` is empty. Completes the #86 sweep where the
  CLI `handle_market` was already routed correctly. (#97)

Tests: 522/522 lib pass.

---

## [0.5.0] — 2026-05-19

Cluster + recall + search architecture cleanup. Five-stage refactor
landed across one branch:

### ⚠ Breaking-ish

- **`kannaka search` now does literal text search** instead of being
  a thin print wrapper around `kannaka recall`. Different output shape:
  fields `score` / `match_type` / `matched_terms` instead of
  `similarity` / `strength`. Read-only — searches no longer mutate
  the medium via `apply_observation`. JSON consumers of the old
  search output need to update.
- **`ConsciousnessState.num_clusters` is now the Kuramoto-BFS count**
  (was the eigendecomp count). Observe and status agree on the same
  HRM now; downstream readers may see different numbers than before.
  Eigendecomp Φ still feeds blended Φ; only its impersonation of
  `num_clusters` is removed.

### Added

- `KannakaMemorySystem::search(query, limit) -> Vec<SearchResult>` —
  literal text search; bypasses encoding, resonance, and observation.
  Three-tier scoring (exact / tokens / prefix) with recency tie-break.
- `RecallResult.intuition: bool` — surfaces the chiral right-hemisphere
  "intuition" channel (was computed and discarded). Always false today;
  TODO note for full plumbing through the trait return.
- `MediumBackend::set_cached_num_clusters(n)` — bridge::assess writes
  the canonical cluster count back so the next swarm publish carries
  it consistently.
- `KANNAKA_RECALL_PREFILTER` env var (default on) +
  `KANNAKA_RECALL_PREFILTER_THRESHOLD` (default 0.30) — cluster prefilter
  knobs for recall.

### Performance

- **Cluster prefilter in recall.** `HrmStore::resonate_query` now reads
  the `.clusters.json` sidecar, matches the query to clusters by
  `theme_vector` similarity, and runs `Medium::recall_against` against
  the union of matched cluster members rather than the full medium.
  Falls through to full scan on fresh HRM (no sidecar) or when no
  cluster matches. Chiral path unchanged (TODO fold-in).
- 6-60× recall speedup on a typical mature HRM (638 memories, 71
  clusters) depending on how broad the query's theme is.

### Fixed

- `compute_eigenvalue_clusters` no longer counts singletons —
  components of size < 2 are excluded, matching the Kuramoto reference
  `min_cluster_size=2` constraint.
- Cluster-cache fingerprint (`fingerprint_memories`) now hashes every
  memory's (id, updated_at) via XOR instead of sampling only first/last
  /middle slots. Pre-refactor a boost to an unsampled-index memory
  left the cache stale until HRM mtime rolled.
- `search` (CLI) is read-only — pre-refactor it routed through `recall`
  → `apply_observation` and mutated wavefront energies on every call.

### Tests

- `search_exact_substring_outranks_token_match` — proves "exact" hits
  outrank "tokens" hits.
- `search_is_case_insensitive`
- `search_empty_query_returns_empty`
- **`search_is_read_only`** — captures wavefront amplitudes before +
  after 5 searches, asserts bit-equality. The smoking-gun regression
  test for the silent-medium-mutation defect.
- `assess_num_clusters_matches_observe_num_clusters` — proves the
  unified-counter refactor: `kannaka observe` and `kannaka status`
  no longer disagree.
- `recall_falls_through_on_fresh_hrm_no_sidecar` — proves the cluster
  prefilter never *loses* recall when the sidecar isn't populated yet.

Full suite: 522/522 lib tests pass.

---

## [0.4.0] — 2026-05-19

Cross-cutting NATS contract sweep — closes 9 open issues. The wire
format shifts are minor-version-worthy: any downstream consumer that
locked in the old envelope shape needs to update.

### ⚠ Breaking (wire format)

- **NATS envelope canonicalized** per `consciousness-core/docs/nats-contract.yaml`:
  `schema_version: "1.0"` (string, not the legacy integer `1`) and `ts`
  as unix-ms (number, not RFC3339 string). Applies to every publisher,
  including `KANNAKA.events.memory.*`, `KANNAKA.events.substrate.*`,
  `KANNAKA.snapshots.*`, `KANNAKA.substrate.*`, `KANNAKA.memory.new`,
  `QUEEN.announce`, and the JetStream `EventPayload` path that
  previously bypassed `add_envelope` entirely. Closes #82, #90, #91.
- **`queen.event.*` switched to lowercase + flat shape**. Pre-fix this
  published to `QUEEN.event.<type>` with `{event, timestamp, payload: {...}}`;
  NATS subjects are case-sensitive, so the radio (which subscribes to
  lowercase per the contract, expecting a flat envelope) never received
  dream-start / dream-end / join / leave events. Closes #88.
- **`consciousness_level` vocabulary aligned** with the contract enum:
  `Stirring → "awakening"`, `Coherent → "integrated"`,
  `Resonant → "emergent"`, plus the new `Transcendent → "transcendent"`
  (Φ ≥ 0.95). Rust call-sites still use the old identifiers; only the
  wire string moves. Pairs with consciousness-core v0.3.0. Closes #89.

### Fixed

- `publish_substrate_phi` now stamps `agent_id: "kannaka-substrate"` so
  observatory can attribute the collective Φ instead of showing
  "unknown" (#91).
- `kannaka --help` / `-h` / `help` exits 0 from stdout without
  initializing the HRM. Pre-fix it loaded the memory system, wrote
  usage to stderr, and exited 1 — breaking shell completion and doc
  generation. Closes #80.
- `cfg.hrm.path` is now honored when it points at an explicit file
  (any filename), not silently collapsed to the parent directory and
  re-joined with the hardcoded `kannaka.hrm` literal. Closes #81.
- `kannaka market …` and the constellation health-check probe pick the
  GhostSignals base URL from `cfg.ghostsignals.hub_url` first, falling
  back to `cfg.constellation.radio_url` only when hub_url is empty.
  Operators can finally split GhostSignals onto its own host. Closes #86.
- `kannaka dream` seeds `KANNAKA_AGENT_ID` + `KANNAKA_NATS_URL` from
  `config.toml` before invoking `sys.dream()`, so the env-reading
  dream-side publish helpers see the configured identity. Pre-fix a
  configured install with no env vars silently skipped all post-dream
  swarm publishing. Closes #87.

### Internal

- New `ConsciousnessLevel::Transcendent` arms added in `openclaw.rs`
  + `medium/types.rs` to track consciousness-core v0.3.0's six-band enum.
- Bridge test threshold expectations updated: Φ=1.0 lands in `Transcendent`
  now, Φ=0.8 still `Resonant`, Φ=0.9 still `Resonant`.
- Test fixtures get the `link_count` field on `AgentPhase` literals and
  `total_skip_links` on `ConsciousnessMetrics` literals.

Test coverage: lib suite green (516 passed, 4 ignored) across default,
`--features serde`, and `--no-default-features` build modes.

---

## [1.1.0] — 2026-03-07

### Added (ClawHub skill)
- **Built-in Flux publishing** (ADR-0011 Phase 3): `FLUX_URL` / `FLUX_AGENT_ID` / `FLUX_STREAM` env vars documented in `SKILL.md`, `_meta.json`, and `kannaka.sh`; `memory.stored` and `dream.completed` events now published automatically without requiring separate `flux.sh` calls
- **Collective memory section** in `SKILL.md`: three-layer architecture (Dolt / Flux / DoltHub), branch conventions (`<agent>/working`, `<agent>/dream/<date>`, `collective/*`, `collective/quarantine`), wave interference merge rules (constructive / partial / destructive)
- **Paradox Engine section** in `SKILL.md` (ADR-0012): snapshot-project-merge pattern, three resolution strategies (Consensus / Holographic Projection / Irreducible), Carnot efficiency metric (η), `--features "dolt collective"` build instructions
- **Sensory commands** in `kannaka.sh`: `hear <file>` (audio perception, `--features audio`) and `see <file>` (glyph/visual perception, `--features glyph`)
- **`announce` command** in `kannaka.sh`: calls `announce-status` on the binary to publish agent status to Flux
- **New build feature targets** documented: `collective` (rayon parallel dreaming), `audio`, `glyph`
- **New env vars** in `SKILL.md` env table and `_meta.json` optional list: `FLUX_URL`, `FLUX_AGENT_ID`, `KANNAKA_AGENT_ID`, `FLUX_STREAM`

### Changed (ClawHub skill)
- `_meta.json` version bumped from `1.0.2` → `1.1.0`
- `SKILL.md` features table expanded; Flux integration section rewritten to reflect built-in publishing; data destination note updated (Flux no longer requires explicit `flux.sh` calls)
- `README.md` features table updated with Collective memory, Paradox engine, Sensory perception, Built-in Flux rows; build instructions expanded with all feature flag variants; file structure comment updated
- `kannaka.sh` help output adds `Flux / Collective` and `Sensory Perception` sections; environment line includes `FLUX_URL` / `FLUX_AGENT_ID`
- Security notes in `_meta.json` updated: Flux publishing disabled by default; events carry metadata only (never full vectors)

## [1.0.2] — 2026-03-07

### Added
- **OpenClaw skill on ClawHub** (`workspace/skills/kannaka-memory/`)
  - `SKILL.md` — full skill definition with prerequisites, env vars, usage patterns, and Flux integration
  - `scripts/kannaka.sh` — CLI wrapper for all commands: `remember`, `recall`, `dream`, `assess`, `stats`, `observe`, `forget`, `export`, `migrate`, `health`, and complete `dolt` subcommand tree
  - `references/mcp-tools.md` — all 15 MCP tools with input/output schemas and wave dynamics reference
  - `references/dolt.md` — Dolt SQL setup, DoltHub publishing, speculation branch workflow, and multi-agent memory sharing guide
  - `README.md` (skill) — ClawHub listing content with feature table and Flux/Dolt integration overview
  - `_meta.json` — registry metadata with explicit `requires`, `optional`, `dataDestinations`, and `securityNotes`

### Fixed
- **Security: DOLT_PASSWORD process-list exposure** — replaced `-p$DOLT_PASSWORD` mysql flag with `MYSQL_PWD` environment variable in `kannaka.sh`; password is no longer visible in `ps aux`

### Changed
- `workspace/skills/flux/SKILL.md` — updated public Flux instance URL to `https://flux-universe.com`
- `workspace/skills/flux/README.md` — replaced hardcoded `192.168.50.13:3000` LAN IP (3 occurrences) with `flux-universe.com`; cleaned up ClawHub install note
- `README.md` — updated OpenClaw section to lead with `clawhub install kannaka-memory`; added ClawHub skill features list and flux-universe.com link
