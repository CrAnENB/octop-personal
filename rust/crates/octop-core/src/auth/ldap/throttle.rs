//! Port of `octop.infra.auth.ldap.throttle`: in-process backoff for LDAP binds.
//!
//! State is per-process: failures are counted per `(identifier, client ip)`
//! pair, plus a coarser per-IP total that stops one source from spraying many
//! usernames. A successful login clears the identifier bucket only.

use std::collections::HashMap;
use std::time::Instant;

pub const UNKNOWN_CLIENT: &str = "unknown";
const DEFAULT_MAX_KEYS: usize = 4096;
/// A single IP may fail this many times more than one identifier before the
/// per-IP rule blocks it, so shared NAT is not blocked by one user's typos.
const IP_ATTEMPT_MULTIPLIER: i64 = 6;

#[derive(Clone, Copy)]
struct Bucket {
    failures: i64,
    last_seen: f64,
    blocked_until: f64,
}

/// Sliding-window failure counter with a fixed block once the limit is hit.
pub struct LdapBindThrottle {
    max_attempts: i64,
    window: f64,
    block: f64,
    max_keys: usize,
    buckets: HashMap<Vec<String>, Bucket>,
}

fn normalize(identifier: &str) -> String {
    identifier.trim().to_lowercase()
}

impl LdapBindThrottle {
    pub fn new(max_attempts: i64, window_seconds: i64, block_seconds: i64, max_keys: usize) -> Self {
        LdapBindThrottle {
            max_attempts: max_attempts.max(1),
            window: window_seconds.max(1) as f64,
            block: block_seconds.max(1) as f64,
            max_keys: max_keys.max(16),
            buckets: HashMap::new(),
        }
    }

    pub fn with_defaults(max_attempts: i64, window_seconds: i64, block_seconds: i64) -> Self {
        Self::new(max_attempts, window_seconds, block_seconds, DEFAULT_MAX_KEYS)
    }

    fn id_key(&self, identifier: &str, client_ip: &str) -> Vec<String> {
        vec![
            "id".to_string(),
            normalize(identifier),
            if client_ip.is_empty() {
                UNKNOWN_CLIENT.to_string()
            } else {
                client_ip.to_string()
            },
        ]
    }

    fn ip_key(&self, client_ip: &str) -> Vec<String> {
        vec![
            "ip".to_string(),
            if client_ip.is_empty() {
                UNKNOWN_CLIENT.to_string()
            } else {
                client_ip.to_string()
            },
        ]
    }

    fn retry_after_key(&self, key: &[String], now: f64) -> i64 {
        match self.buckets.get(key) {
            Some(b) if b.blocked_until > now => ((b.blocked_until - now) as i64) + 1,
            _ => 0,
        }
    }

    fn bump(&mut self, key: Vec<String>, now: f64, limit: i64) {
        let bucket = match self.buckets.get(&key) {
            Some(b) if now - b.last_seen <= self.window => *b,
            _ => Bucket {
                failures: 0,
                last_seen: now,
                blocked_until: 0.0,
            },
        };
        let mut bucket = bucket;
        bucket.failures += 1;
        bucket.last_seen = now;
        if bucket.failures >= limit {
            bucket.blocked_until = now + self.block;
            bucket.failures = 0;
        }
        self.buckets.insert(key, bucket);
        self.evict_if_needed(now);
    }

    fn evict_if_needed(&mut self, now: f64) {
        if self.buckets.len() <= self.max_keys {
            return;
        }
        let excess = self.buckets.len() - self.max_keys;
        let mut items: Vec<(Vec<String>, f64)> = self
            .buckets
            .iter()
            .map(|(k, b)| (k.clone(), b.last_seen))
            .collect();
        items.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        for (key, _) in items.into_iter().take(excess) {
            if let Some(b) = self.buckets.get(&key) {
                if b.blocked_until <= now {
                    self.buckets.remove(&key);
                }
            }
        }
    }

    /// Seconds the caller must wait; 0 means the attempt may proceed.
    pub fn retry_after_at(&self, identifier: &str, client_ip: &str, now: f64) -> i64 {
        let id_wait = self.retry_after_key(&self.id_key(identifier, client_ip), now);
        let ip_wait = self.retry_after_key(&self.ip_key(client_ip), now);
        id_wait.max(ip_wait)
    }

    /// Count a failed bind; returns seconds to wait when now blocked.
    pub fn record_failure_at(&mut self, identifier: &str, client_ip: &str, now: f64) -> i64 {
        let id_key = self.id_key(identifier, client_ip);
        let ip_key = self.ip_key(client_ip);
        self.bump(id_key, now, self.max_attempts);
        self.bump(ip_key, now, self.max_attempts * IP_ATTEMPT_MULTIPLIER);
        self.retry_after_at(identifier, client_ip, now)
    }

    /// Forget this identifier's counter after a success (the per-IP spray
    /// counter is deliberately left alone).
    pub fn clear(&mut self, identifier: &str, client_ip: &str) {
        let key = self.id_key(identifier, client_ip);
        self.buckets.remove(&key);
    }

    // ── wall-clock convenience wrappers (`time.monotonic()` equivalents) ──

    /// `time.monotonic()`-relative seconds for this process.
    pub fn monotonic_now() -> f64 {
        use std::sync::OnceLock;
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_secs_f64()
    }

    pub fn retry_after(&self, identifier: &str, client_ip: &str) -> i64 {
        self.retry_after_at(identifier, client_ip, Self::monotonic_now())
    }

    pub fn record_failure(&mut self, identifier: &str, client_ip: &str) -> i64 {
        self.record_failure_at(identifier, client_ip, Self::monotonic_now())
    }
}
