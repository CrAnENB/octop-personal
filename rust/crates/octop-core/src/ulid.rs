//! Port of `octop.infra.utils.ulid` (Crockford base32, monotonic within process).

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

fn random_bytes(buf: &mut [u8]) {
    getrandom::getrandom(buf).expect("OS random source unavailable");
}

fn encode(mut value: u128, length: usize) -> String {
    let mut out = vec![b'0'; length];
    for slot in out.iter_mut().rev() {
        *slot = ALPHABET[(value & 0x1F) as usize];
        value >>= 5;
    }
    String::from_utf8(out).expect("alphabet is ASCII")
}

/// Random Crockford base32 id (default 6 chars, ~1B combinations).
pub fn new_short_id(length: usize) -> String {
    let mut bytes = vec![0u8; length];
    random_bytes(&mut bytes);
    bytes
        .iter()
        .map(|b| ALPHABET[(b & 0x1F) as usize] as char)
        .collect()
}

/// Short human-friendly cron job id, e.g. `cA1B2C3`.
pub fn new_cron_id() -> String {
    format!("c{}", new_short_id(6))
}

struct State {
    last_ms: u128,
    last_rand: u128,
}

static STATE: Mutex<State> = Mutex::new(State {
    last_ms: 0,
    last_rand: 0,
});

/// 26-char ULID: 48-bit millisecond timestamp + 80-bit random, incrementing the
/// random part when two calls fall in the same millisecond (same as Python).
pub fn new_ulid() -> String {
    let mut state = STATE.lock().expect("ulid mutex poisoned");
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let rand_val: u128 = if ms == state.last_ms {
        state.last_rand += 1;
        state.last_rand
    } else {
        let mut buf = [0u8; 10];
        random_bytes(&mut buf);
        let r = buf.iter().fold(0u128, |acc, b| (acc << 8) | (*b as u128));
        state.last_ms = ms;
        state.last_rand = r;
        r
    };
    // Python encodes rand as a 10-byte big-endian integer; the low 80 bits are
    // what `_encode(rand, 16)` keeps. Mask identically.
    format!(
        "{}{}",
        encode(ms & ((1u128 << 50) - 1), 10),
        encode(rand_val & ((1u128 << 80) - 1), 16)
    )
}
