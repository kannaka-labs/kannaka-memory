# The Kannaka link protocol, version 1

Status: normative. `src/link.rs` implements it; a second implementation lives in the pass service (`server/link.js` in ninja-portal). Both are tested against the bytes in [Test vectors](#test-vectors). If the two disagree with this text, this text is right.

## What it is for

A node's owner lets **one outside service** recall from the node's memory. The owner makes a secret (`kannaka link new`), hands the resulting link code to the service, and from then on `kannaka swarm serve` answers that service's recall requests. `kannaka link off` ends it.

The link is read-only. It carries a question to the node and recalled memories back. It cannot write to the node, and it reaches no other node.

## Why the open recall subject is not enough

On the swarm bus a seat may subscribe to `KANNAKA.recall.>` and to `_INBOX.>`. Any seat can therefore read a request sent to another node and the reply to it. The open recall subject accepts that: it is a commons. A link is private to an owner and one service, so every link frame is encrypted and authenticated end to end. The broker and the other seats learn that two parties are talking, when, and how many bytes. They do not learn the question or the memories.

## Parties and keys

- The **owner's node**, identified by its agent id: 1 to 64 characters from `A-Z a-z 0-9 - _`.
- The **caller**: the service holding the link code.
- The **secret** `S`: 32 random bytes from the operating system's generator, made on the node.

The link code is the text `klnk1.<agent id>.<S as 64 lower-case hex characters>`.

Four keys are derived from `S`, each `HMAC-SHA256(key = S, message = label)` with the label as ASCII bytes:

| Key | Label |
|---|---|
| `Ke_req` | `kannaka-link v1 request cipher` |
| `Km_req` | `kannaka-link v1 request tag` |
| `Ke_rep` | `kannaka-link v1 reply cipher` |
| `Km_rep` | `kannaka-link v1 reply tag` |

## Transport

The caller publishes a request frame to the subject `KANNAKA.recall.<agent id>.link` with a reply inbox, and waits for one message on that inbox. The node replies with one reply frame, or does not reply.

## Frame

Requests and replies share one layout. All integers are big-endian.

| Offset | Size | Field | Value |
|---|---|---|---|
| 0 | 4 | magic | `4b 4c 4e 4b` (`KLNK`) |
| 4 | 1 | version | `01` |
| 5 | 1 | kind | `01` request, `02` reply |
| 6 | 2 | reserved | `00 00` |
| 8 | 8 | time | sender's clock, seconds since 1970-01-01 UTC |
| 16 | 12 | nonce | random, new for every frame |
| 28 | 2 | n | length of the body in bytes |
| 30 | n | body | encrypted |
| 30 + n | 32 | tag | |

A frame is exactly `62 + n` bytes.

- **Encryption.** The body is the plaintext XORed with the ChaCha20 keystream (RFC 8439: 32-byte key, 12-byte nonce, block counter starting at 0) under `Ke_req` or `Ke_rep` and the frame's nonce.
- **Tag.** `HMAC-SHA256(Km_req or Km_rep, bytes 0 to 30 + n)`: everything before the tag, with the body in its encrypted form.

### Request plaintext

| Offset | Size | Field | Constraint |
|---|---|---|---|
| 0 | 1 | op | `01` (recall) |
| 1 | 1 | top_k | 1 to 16 |
| 2 | n − 2 | query | UTF-8, 1 to 1024 bytes |

### Reply plaintext

| Offset | Size | Field | Constraint |
|---|---|---|---|
| 0 | 12 | request nonce | the nonce of the request being answered |
| 12 | 1 | status | `00` ok, `01` the node could not recall |
| 13 | 1 | count | 0 to 16 |
| 14 | … | `count` hits | |

Each hit:

| Size | Field | Constraint |
|---|---|---|
| 2 | score | similarity in thousandths, 0 to 1000 |
| 4 | age in hours | saturating |
| 2 | m | 0 to 1024 |
| m | text | UTF-8, cut on a character boundary if longer |

The hits end exactly where the body ends.

## Receiving a request (the node)

The node accepts a frame only if every step holds, in this order:

1. It is at least 62 bytes, the magic and version match, the kind is `01`, the reserved bytes are zero, and its length is exactly `62 + n`.
2. The tag is correct, compared in constant time. **Nothing in the body is examined before this.**
3. The frame's time is within 120 seconds of the node's clock.
4. The plaintext satisfies the request constraints.
5. The nonce has not been accepted in the last 240 seconds. The node remembers accepted nonces for that long, up to 4096 of them; when the store is full it refuses new requests rather than forgetting old ones.

A request that fails any step gets **no reply**. The node does not say which step failed.

For an accepted request the node recalls up to `top_k` memories for the query and replies with a frame of kind `02` and a fresh nonce.

Three kinds of memory are never among the hits: a private message, a memory that has been retracted, and a row that a dream made (it quotes other memories, and the node does not keep which ones). They are taken out before the search, so they use no place, and a word found only in one of them gets the answer a word found nowhere gets. The caller is not told that anything was held back. `src/bus_rows.rs` decides which memories these are, here and for the open recall and neighbours subjects.

## Receiving a reply (the caller)

The caller accepts a frame only if the frame checks (step 1 with kind `02`, then step 2 with `Km_rep`) hold, the first 12 plaintext bytes equal the nonce of the request it sent, and the plaintext satisfies the reply constraints. Anything else is treated as no reply.

## What is claimed

These are the properties an implementation must have. They are written so that each can be stated and proved over the pure functions in `src/link.rs`, which take bytes, a time and a nonce and do no I/O.

1. **Totality.** Opening any byte string, of any length, returns a value or a refusal. It never panics and never reads outside the string.
2. **Round trip.** For every request the format can carry, opening its sealed frame with the same secret at a time within 120 seconds returns that request. Likewise for a reply and the request nonce it was built for.
3. **One frame, one meaning.** Sealing is injective: two different (kind, time, nonce, plaintext) never give the same frame. Opening accepts only frames that sealing can produce (no trailing bytes, no alternative encodings of a length or count).
4. **Authenticity.** Without `S`, producing a frame the other side accepts requires forging HMAC-SHA256.
5. **Direction.** No request frame is accepted as a reply and no reply frame as a request, even by a party that holds `S`: the kind is under the tag and the keys differ.
6. **Binding.** A caller accepts a reply only for the request it sent.
7. **No replay.** A node acts on a given request frame at most once: a repeat inside the window is refused by step 5 and a repeat after it by step 3.
8. **Bounded work.** A request the node acts on is at most 1088 bytes and asks for at most 16 results; a reply is at most 16,542 bytes. A frame without a correct tag costs one HMAC over at most its own length.
9. **Confidentiality.** The query and the hits appear on the wire only under the ChaCha20 keystream. This rests on a nonce never being reused under one key, which 96 random bits per frame gives with overwhelming probability at a link's traffic.

Properties 1, 2, 3, 5, 6, 7 and 8 are properties of this format alone and are the candidates for a machine-checked proof. Properties 4 and 9 reduce to the standard assumptions on HMAC-SHA256 and ChaCha20.

## What is not claimed

- **Traffic analysis.** Who talks to whom, when, and how much is visible to the broker and to other seats.
- **A stolen code.** Whoever holds the link code can recall from the node until the owner runs `kannaka link off` or `kannaka link new --replace`. There is no forward secrecy: a recorded exchange can be read by someone who later obtains the code.
- **Private words told elsewhere.** The node knows a private message by the label at the start of the memory. A memory without that label that repeats what was said in private is sent like any other.
- **What the caller does next.** The caller reads the recalled memories in the clear. The owner is trusting the service, as with any password.
- **Availability.** Another seat can flood the subject. The node's cost for each bad frame is one HMAC.
- **Clocks.** A node or caller whose clock is more than 120 seconds off cannot use a link.

## Test vectors

Secret: 32 bytes of `07`. Request: time 1800000000, nonce `01 02 … 0c`, top_k 5, query `where does the navigation go`.

```
4b4c4e4b01010000000000006b49d2000102030405060708090a0b0c001edb4a6c6dfd80f944066a475862e4e5fa07684611f43349031ddfde4b622df6b594e2ecb7503a78b9f1cbc01f8f95a446bf14c680e0d3e7ea86323fe58422
```

Reply to it: time 1800000001, nonce twelve bytes of `09`, status ok, one hit with score 821, age 26 hours, text `The navigation is on the left.`

```
4b4c4e4b01020000000000006b49d201090909090909090909090909003437e9226e35d4c576e53ab3292769abc5c3be36b795f0ffc2d5aae09ccebbd253cc6b49671546129a14afe3156477d5f8f44ab9cb99ed4ab454264e1de0ea1575bea97345b341e8821b3eb101e5363edc7558fc04
```
