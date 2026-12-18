//! The link: one outside party recalling from this node's memory, with the
//! owner's say-so.
//!
//! A node's owner makes a link secret (`kannaka link new`) and hands the link
//! code to one outside service, for example the Space Child builder. From then
//! on `kannaka swarm serve` answers recall requests on
//! `KANNAKA.recall.<agent_id>.link` that are sealed with that secret, and
//! nothing else on that subject. Deleting the secret (`kannaka link off`)
//! ends it.
//!
//! Why this is not the open recall subject: on the bus, other seats can read
//! both a request's subject and the reply inbox. A link request and its reply
//! are therefore encrypted and authenticated end to end, bound to each other,
//! and refused when replayed. The broker and the other seats see who is
//! talking and how much, and nothing of what is said.
//!
//! This module is the whole of the wire format and has no I/O, clock or
//! randomness of its own: every function is total over its inputs, and the
//! frame layout is fixed so that it can be specified and, later, proved
//! (see `docs/link-protocol.md`, which is the normative text).

use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

pub const MAGIC: [u8; 4] = *b"KLNK";
pub const VERSION: u8 = 1;
pub const KIND_REQUEST: u8 = 1;
pub const KIND_REPLY: u8 = 2;
pub const OP_RECALL: u8 = 1;
pub const STATUS_OK: u8 = 0;
pub const STATUS_ERROR: u8 = 1;

pub const HEADER_LEN: usize = 30;
pub const TAG_LEN: usize = 32;
pub const NONCE_LEN: usize = 12;
pub const SECRET_LEN: usize = 32;
/// Longest query, in bytes of UTF-8.
pub const MAX_QUERY: usize = 1024;
/// Most results in one reply.
pub const MAX_TOP_K: u8 = 16;
/// Longest text of one result, in bytes of UTF-8.
pub const MAX_TEXT: usize = 1024;
/// A request whose time is further than this from the receiver's clock is refused.
pub const MAX_SKEW_SECS: u64 = 120;

/// Why a frame was not accepted. A receiver never tells the sender which.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    TooShort,
    BadMagic,
    BadVersion,
    WrongKind,
    BadReserved,
    BadLength,
    BadTag,
    Stale,
    Malformed,
    NotOurs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub time: u64,
    pub nonce: [u8; NONCE_LEN],
    pub top_k: u8,
    pub query: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// Similarity in thousandths, 0 to 1000.
    pub score: u16,
    pub age_hours: u32,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: u8,
    pub hits: Vec<Hit>,
}

/// The four keys of a link, one for each direction and purpose, so that a
/// request can never be passed off as a reply and the cipher key is never
/// the authentication key.
pub struct Keys {
    enc_request: [u8; 32],
    mac_request: [u8; 32],
    enc_reply: [u8; 32],
    mac_reply: [u8; 32],
}

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut m = HmacSha256::new_from_slice(key).expect("HMAC takes a key of any length");
    for p in parts {
        m.update(p);
    }
    m.finalize().into_bytes().into()
}

/// Compare without stopping at the first difference.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn stream(key: &[u8; 32], nonce: &[u8; NONCE_LEN], buf: &mut [u8]) {
    use chacha20::cipher::{KeyIvInit, StreamCipher};
    let mut cipher = chacha20::ChaCha20::new(&(*key).into(), &(*nonce).into());
    cipher.apply_keystream(buf);
}

impl Keys {
    pub fn derive(secret: &[u8; SECRET_LEN]) -> Self {
        Keys {
            enc_request: hmac(secret, &[b"kannaka-link v1 request cipher"]),
            mac_request: hmac(secret, &[b"kannaka-link v1 request tag"]),
            enc_reply: hmac(secret, &[b"kannaka-link v1 reply cipher"]),
            mac_reply: hmac(secret, &[b"kannaka-link v1 reply tag"]),
        }
    }
}

/// Lay a frame out: header, body encrypted, tag over everything before it.
fn seal(kind: u8, time: u64, nonce: &[u8; NONCE_LEN], body: &[u8], enc: &[u8; 32], mac: &[u8; 32]) -> Vec<u8> {
    debug_assert!(body.len() <= u16::MAX as usize);
    let mut out = Vec::with_capacity(HEADER_LEN + body.len() + TAG_LEN);
    out.extend_from_slice(&MAGIC);
    out.push(VERSION);
    out.push(kind);
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&time.to_be_bytes());
    out.extend_from_slice(nonce);
    out.extend_from_slice(&(body.len() as u16).to_be_bytes());
    let at = out.len();
    out.extend_from_slice(body);
    stream(enc, nonce, &mut out[at..]);
    let tag = hmac(mac, &[&out]);
    out.extend_from_slice(&tag);
    out
}

/// Check a frame and return its time, nonce and decrypted body. The tag is
/// checked before anything inside the body is looked at.
fn open(frame: &[u8], kind: u8, enc: &[u8; 32], mac: &[u8; 32]) -> Result<(u64, [u8; NONCE_LEN], Vec<u8>), Refused> {
    if frame.len() < HEADER_LEN + TAG_LEN {
        return Err(Refused::TooShort);
    }
    if frame[0..4] != MAGIC {
        return Err(Refused::BadMagic);
    }
    if frame[4] != VERSION {
        return Err(Refused::BadVersion);
    }
    if frame[5] != kind {
        return Err(Refused::WrongKind);
    }
    if frame[6] != 0 || frame[7] != 0 {
        return Err(Refused::BadReserved);
    }
    let n = u16::from_be_bytes([frame[28], frame[29]]) as usize;
    if frame.len() != HEADER_LEN + n + TAG_LEN {
        return Err(Refused::BadLength);
    }
    let (signed, tag) = frame.split_at(HEADER_LEN + n);
    if !same(&hmac(mac, &[signed]), tag) {
        return Err(Refused::BadTag);
    }
    let mut time = [0u8; 8];
    time.copy_from_slice(&frame[8..16]);
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&frame[16..28]);
    let mut body = signed[HEADER_LEN..].to_vec();
    stream(enc, &nonce, &mut body);
    Ok((u64::from_be_bytes(time), nonce, body))
}

/// Cut text to at most `max` bytes without splitting a character.
pub fn clip(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Build a recall request. `None` if the query is empty or too long, or
/// `top_k` is out of range: the caller made a request this format cannot carry.
pub fn seal_request(keys: &Keys, time: u64, nonce: &[u8; NONCE_LEN], top_k: u8, query: &str) -> Option<Vec<u8>> {
    if query.is_empty() || query.len() > MAX_QUERY || top_k == 0 || top_k > MAX_TOP_K {
        return None;
    }
    let mut body = Vec::with_capacity(2 + query.len());
    body.push(OP_RECALL);
    body.push(top_k);
    body.extend_from_slice(query.as_bytes());
    Some(seal(KIND_REQUEST, time, nonce, &body, &keys.enc_request, &keys.mac_request))
}

/// Accept a request, at the receiver's time `now`. Says nothing about replay:
/// the receiver keeps the nonces it has accepted (see [`Seen`]).
pub fn open_request(keys: &Keys, frame: &[u8], now: u64) -> Result<Request, Refused> {
    let (time, nonce, body) = open(frame, KIND_REQUEST, &keys.enc_request, &keys.mac_request)?;
    if time.abs_diff(now) > MAX_SKEW_SECS {
        return Err(Refused::Stale);
    }
    if body.len() < 3 || body.len() > 2 + MAX_QUERY || body[0] != OP_RECALL {
        return Err(Refused::Malformed);
    }
    let top_k = body[1];
    if top_k == 0 || top_k > MAX_TOP_K {
        return Err(Refused::Malformed);
    }
    let query = String::from_utf8(body[2..].to_vec()).map_err(|_| Refused::Malformed)?;
    Ok(Request { time, nonce, top_k, query })
}

/// Build the reply to `request`. Hits past the limit are dropped and long
/// texts are cut, so this always fits one frame.
pub fn seal_reply(keys: &Keys, request: &Request, time: u64, nonce: &[u8; NONCE_LEN], status: u8, hits: &[Hit]) -> Vec<u8> {
    let hits = &hits[..hits.len().min(MAX_TOP_K as usize)];
    let mut body = Vec::with_capacity(NONCE_LEN + 2 + hits.len() * 64);
    // The request's nonce comes first: this reply answers that request and no other.
    body.extend_from_slice(&request.nonce);
    body.push(status);
    body.push(hits.len() as u8);
    for h in hits {
        let text = clip(&h.text, MAX_TEXT);
        body.extend_from_slice(&h.score.min(1000).to_be_bytes());
        body.extend_from_slice(&h.age_hours.to_be_bytes());
        body.extend_from_slice(&(text.len() as u16).to_be_bytes());
        body.extend_from_slice(text.as_bytes());
    }
    seal(KIND_REPLY, time, nonce, &body, &keys.enc_reply, &keys.mac_reply)
}

/// Accept the reply to the request that carried `request_nonce`.
pub fn open_reply(keys: &Keys, frame: &[u8], request_nonce: &[u8; NONCE_LEN]) -> Result<Reply, Refused> {
    let (_, _, body) = open(frame, KIND_REPLY, &keys.enc_reply, &keys.mac_reply)?;
    if body.len() < NONCE_LEN + 2 {
        return Err(Refused::Malformed);
    }
    if !same(&body[..NONCE_LEN], request_nonce) {
        return Err(Refused::NotOurs);
    }
    let status = body[NONCE_LEN];
    let count = body[NONCE_LEN + 1] as usize;
    if status > STATUS_ERROR || count > MAX_TOP_K as usize {
        return Err(Refused::Malformed);
    }
    let mut at = NONCE_LEN + 2;
    let mut hits = Vec::with_capacity(count);
    for _ in 0..count {
        if body.len() < at + 8 {
            return Err(Refused::Malformed);
        }
        let score = u16::from_be_bytes([body[at], body[at + 1]]);
        let age_hours = u32::from_be_bytes([body[at + 2], body[at + 3], body[at + 4], body[at + 5]]);
        let n = u16::from_be_bytes([body[at + 6], body[at + 7]]) as usize;
        at += 8;
        if score > 1000 || n > MAX_TEXT || body.len() < at + n {
            return Err(Refused::Malformed);
        }
        let text = String::from_utf8(body[at..at + n].to_vec()).map_err(|_| Refused::Malformed)?;
        at += n;
        hits.push(Hit { score, age_hours, text });
    }
    if at != body.len() {
        return Err(Refused::Malformed);
    }
    Ok(Reply { status, hits })
}

/// The request nonces a receiver has accepted lately. A request is good for
/// [`MAX_SKEW_SECS`] either side of its time, so a nonce is kept for twice
/// that and a second request with it is refused.
#[derive(Default)]
pub struct Seen {
    recent: std::collections::VecDeque<(u64, [u8; NONCE_LEN])>,
}

impl Seen {
    /// Most requests remembered. A link carries a person's build turns, a few
    /// a minute; when this many arrive inside the window the newest are
    /// refused rather than the oldest forgotten, so replay stays closed.
    pub const CAPACITY: usize = 4096;

    /// True if this nonce is new (and now remembered); false if it is a
    /// repeat or there is no room to remember it.
    pub fn admit(&mut self, now: u64, nonce: &[u8; NONCE_LEN]) -> bool {
        while let Some((at, _)) = self.recent.front() {
            if now.saturating_sub(*at) > 2 * MAX_SKEW_SECS {
                self.recent.pop_front();
            } else {
                break;
            }
        }
        if self.recent.len() >= Self::CAPACITY || self.recent.iter().any(|(_, n)| n == nonce) {
            return false;
        }
        self.recent.push_back((now, *nonce));
        true
    }
}

/// The subject a node's link listens on. Four tokens, so it is not the
/// node's open recall subject and is not matched by an exact subscription to it.
pub fn subject(agent_id: &str) -> String {
    format!("KANNAKA.recall.{agent_id}.link")
}

/// An agent id that can stand as one subject token.
pub fn valid_agent_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The link code an owner hands over: `klnk1.<agent id>.<secret in hex>`.
pub fn code(agent_id: &str, secret: &[u8; SECRET_LEN]) -> String {
    format!("klnk1.{agent_id}.{}", hex(secret))
}

/// Read a link code back into the agent id and the secret.
pub fn parse_code(code: &str) -> Option<(String, [u8; SECRET_LEN])> {
    let mut parts = code.trim().split('.');
    let (tag, id, hexed) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || tag != "klnk1" || !valid_agent_id(id) || hexed.len() != 2 * SECRET_LEN {
        return None;
    }
    let mut secret = [0u8; SECRET_LEN];
    for (i, pair) in hexed.as_bytes().chunks(2).enumerate() {
        secret[i] = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some((id.to_string(), secret))
}

/// Read a secret as it is kept on disk: 64 hex characters.
pub fn parse_secret(text: &str) -> Option<[u8; SECRET_LEN]> {
    parse_code(&format!("klnk1.x.{}", text.trim())).map(|(_, s)| s)
}

/// A secret as it is kept on disk.
pub fn secret_text(secret: &[u8; SECRET_LEN]) -> String {
    hex(secret)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: [u8; 32] = [7u8; 32];
    const NONCE: [u8; 12] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
    const NOW: u64 = 1_800_000_000;
    const VECTOR_REQUEST: &str = "4b4c4e4b01010000000000006b49d2000102030405060708090a0b0c001edb4a6c6dfd80f944066a475862e4e5fa07684611f43349031ddfde4b622df6b594e2ecb7503a78b9f1cbc01f8f95a446bf14c680e0d3e7ea86323fe58422";
    const VECTOR_REPLY: &str = "4b4c4e4b01020000000000006b49d201090909090909090909090909003437e9226e35d4c576e53ab3292769abc5c3be36b795f0ffc2d5aae09ccebbd253cc6b49671546129a14afe3156477d5f8f44ab9cb99ed4ab454264e1de0ea1575bea97345b341e8821b3eb101e5363edc7558fc04";

    fn keys() -> Keys {
        Keys::derive(&SECRET)
    }

    fn request() -> Vec<u8> {
        seal_request(&keys(), NOW, &NONCE, 5, "where does the navigation go").unwrap()
    }

    /// The vectors in docs/link-protocol.md. The portal's JavaScript codec is
    /// tested against the same bytes; if these change, the format changed.
    #[test]
    fn the_published_vectors() {
        let frame = request();
        assert_eq!(frame.len(), HEADER_LEN + 2 + 28 + TAG_LEN);
        assert_eq!(&hex(&frame)[..60], "4b4c4e4b01010000000000006b49d2000102030405060708090a0b0c001e", "the clear header");
        assert_eq!(hex(&frame), VECTOR_REQUEST);
        let got = open_request(&keys(), &frame, NOW).unwrap();
        assert_eq!(got, Request { time: NOW, nonce: NONCE, top_k: 5, query: "where does the navigation go".into() });
        let reply = seal_reply(&keys(), &got, NOW + 1, &[9u8; 12], STATUS_OK, &[Hit { score: 821, age_hours: 26, text: "The navigation is on the left.".into() }]);
        assert_eq!(hex(&reply), VECTOR_REPLY);
    }

    #[test]
    fn a_request_and_its_reply_round_trip() {
        let k = keys();
        let req = open_request(&k, &request(), NOW + 30).unwrap();
        let hits = vec![
            Hit { score: 821, age_hours: 26, text: "The navigation is on the left.".into() },
            Hit { score: 300, age_hours: 0, text: "Überschriften sind blaugrün ✓".into() },
        ];
        let frame = seal_reply(&k, &req, NOW + 31, &[9u8; 12], STATUS_OK, &hits);
        assert_eq!(open_reply(&k, &frame, &NONCE).unwrap(), Reply { status: STATUS_OK, hits });
    }

    #[test]
    fn the_query_and_the_results_are_not_readable_on_the_wire() {
        let k = keys();
        let frame = request();
        let needle = b"navigation";
        assert!(!frame.windows(needle.len()).any(|w| w == needle));
        let req = open_request(&k, &frame, NOW).unwrap();
        let reply = seal_reply(&k, &req, NOW, &[9u8; 12], STATUS_OK, &[Hit { score: 1, age_hours: 1, text: "navigation left".into() }]);
        assert!(!reply.windows(needle.len()).any(|w| w == needle));
    }

    #[test]
    fn any_changed_bit_is_refused() {
        let k = keys();
        let good = request();
        for i in 0..good.len() {
            let mut bad = good.clone();
            bad[i] ^= 0x01;
            assert!(open_request(&k, &bad, NOW).is_err(), "byte {i}");
        }
    }

    #[test]
    fn every_truncation_and_extension_is_refused() {
        let k = keys();
        let good = request();
        for n in 0..good.len() {
            assert!(open_request(&k, &good[..n], NOW).is_err(), "cut to {n}");
        }
        let mut longer = good.clone();
        longer.push(0);
        assert_eq!(open_request(&k, &longer, NOW), Err(Refused::BadLength));
    }

    #[test]
    fn another_secret_is_refused() {
        let other = Keys::derive(&[8u8; 32]);
        assert_eq!(open_request(&other, &request(), NOW), Err(Refused::BadTag));
    }

    #[test]
    fn a_request_cannot_be_passed_off_as_a_reply_or_the_reverse() {
        let k = keys();
        let req_frame = request();
        assert_eq!(open_reply(&k, &req_frame, &NONCE), Err(Refused::WrongKind));
        let mut relabelled = req_frame.clone();
        relabelled[5] = KIND_REPLY;
        assert_eq!(open_reply(&k, &relabelled, &NONCE), Err(Refused::BadTag));
        let req = open_request(&k, &req_frame, NOW).unwrap();
        let reply = seal_reply(&k, &req, NOW, &[9u8; 12], STATUS_OK, &[]);
        assert_eq!(open_request(&k, &reply, NOW), Err(Refused::WrongKind));
    }

    #[test]
    fn a_reply_to_another_request_is_refused() {
        let k = keys();
        let req = open_request(&k, &request(), NOW).unwrap();
        let reply = seal_reply(&k, &req, NOW, &[9u8; 12], STATUS_OK, &[]);
        assert_eq!(open_reply(&k, &reply, &[2u8; 12]), Err(Refused::NotOurs));
    }

    #[test]
    fn an_old_or_future_request_is_refused() {
        let k = keys();
        let frame = request();
        assert!(open_request(&k, &frame, NOW + MAX_SKEW_SECS).is_ok());
        assert!(open_request(&k, &frame, NOW - MAX_SKEW_SECS).is_ok());
        assert_eq!(open_request(&k, &frame, NOW + MAX_SKEW_SECS + 1), Err(Refused::Stale));
        assert_eq!(open_request(&k, &frame, NOW - MAX_SKEW_SECS - 1), Err(Refused::Stale));
        assert_eq!(open_request(&k, &frame, 0), Err(Refused::Stale));
        assert_eq!(open_request(&k, &frame, u64::MAX), Err(Refused::Stale));
    }

    #[test]
    fn a_replayed_request_is_admitted_once() {
        let mut seen = Seen::default();
        assert!(seen.admit(NOW, &NONCE));
        assert!(!seen.admit(NOW + 5, &NONCE));
        assert!(seen.admit(NOW + 5, &[2u8; 12]));
        // Still refused at the last moment the request itself could be accepted.
        assert!(!seen.admit(NOW + 2 * MAX_SKEW_SECS, &NONCE));
        // After that the request is stale by its own time, so forgetting it is safe.
        assert!(seen.admit(NOW + 2 * MAX_SKEW_SECS + 1, &NONCE));
    }

    #[test]
    fn a_full_window_refuses_rather_than_forgets() {
        let mut seen = Seen::default();
        for i in 0..Seen::CAPACITY as u64 {
            let mut n = [0u8; 12];
            n[..8].copy_from_slice(&i.to_be_bytes());
            assert!(seen.admit(NOW, &n));
        }
        assert!(!seen.admit(NOW, &[0xff; 12]));
        assert!(!seen.admit(NOW, &[0u8; 12]), "the first is still remembered");
    }

    #[test]
    fn requests_this_format_cannot_carry_are_not_built() {
        let k = keys();
        assert!(seal_request(&k, NOW, &NONCE, 5, "").is_none());
        assert!(seal_request(&k, NOW, &NONCE, 0, "q").is_none());
        assert!(seal_request(&k, NOW, &NONCE, MAX_TOP_K + 1, "q").is_none());
        assert!(seal_request(&k, NOW, &NONCE, 1, &"x".repeat(MAX_QUERY + 1)).is_none());
        assert!(seal_request(&k, NOW, &NONCE, MAX_TOP_K, &"x".repeat(MAX_QUERY)).is_some());
    }

    #[test]
    fn a_reply_always_fits_and_cuts_on_a_character() {
        let k = keys();
        let req = open_request(&k, &request(), NOW).unwrap();
        let long = "é".repeat(MAX_TEXT); // two bytes each
        let hits: Vec<Hit> = (0..40).map(|_| Hit { score: 5000, age_hours: u32::MAX, text: long.clone() }).collect();
        let frame = seal_reply(&k, &req, NOW, &[9u8; 12], STATUS_OK, &hits);
        assert!(frame.len() <= HEADER_LEN + u16::MAX as usize + TAG_LEN);
        let got = open_reply(&k, &frame, &NONCE).unwrap();
        assert_eq!(got.hits.len(), MAX_TOP_K as usize);
        assert_eq!(got.hits[0].text.len(), MAX_TEXT);
        assert_eq!(got.hits[0].score, 1000);
        assert_eq!(clip("aé", 2), "a");
    }

    #[test]
    fn a_body_that_is_authentic_but_wrong_is_refused() {
        // A holder of the secret that sends a malformed body gets no panic and no answer.
        let k = keys();
        for body in [&[][..], &[OP_RECALL][..], &[OP_RECALL, 5][..], &[9, 5, b'q'][..], &[OP_RECALL, 0, b'q'][..], &[OP_RECALL, 17, b'q'][..], &[OP_RECALL, 5, 0xff][..]] {
            let frame = seal(KIND_REQUEST, NOW, &NONCE, body, &k.enc_request, &k.mac_request);
            assert_eq!(open_request(&k, &frame, NOW), Err(Refused::Malformed), "{body:?}");
        }
        for body in [&[][..], &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 0][..], &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 2, 0][..], &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 0, 1][..], &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 0, 0, 0][..], &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 0, 1, 0, 1, 0, 0, 0, 0, 0, 5, b'a'][..]] {
            let frame = seal(KIND_REPLY, NOW, &NONCE, body, &k.enc_reply, &k.mac_reply);
            assert_eq!(open_reply(&k, &frame, &NONCE), Err(Refused::Malformed), "{body:?}");
        }
    }

    #[test]
    fn link_codes_round_trip_and_bad_ones_are_refused() {
        let c = code("agent-835d51f0", &SECRET);
        assert_eq!(c, format!("klnk1.agent-835d51f0.{}", "07".repeat(32)));
        assert_eq!(parse_code(&format!("  {c}\n")), Some(("agent-835d51f0".into(), SECRET)));
        for bad in ["", "klnk1", "klnk2.a.07", &c[..c.len() - 1], &format!("{c}0"), &format!("{c}.x"), &c.replace("agent-835d51f0", "a.b"), &c.replace("agent-835d51f0", "a>"), &c.replace("07", "zz")] {
            assert_eq!(parse_code(bad), None, "{bad}");
        }
        assert_eq!(subject("agent-1"), "KANNAKA.recall.agent-1.link");
        assert!(!valid_agent_id("a.b") && !valid_agent_id("*") && !valid_agent_id(">") && !valid_agent_id(""));
    }
}
