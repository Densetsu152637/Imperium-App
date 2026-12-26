//! The thinking blocks of recent replies, kept in this process's memory only so that they can
//! be sent back byte for byte: never journalled, exported or logged. After a restart, or once a
//! reply is evicted, a later request goes without them. Facts from platform.claude.com/docs/en,
//! read on 2026-12-27: build-with-claude/thinking/reference/blocks and
//! build-with-claude/preserved-thinking.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use imperium_api::ChatMessage;
use serde_json::Value;

/// The most replies kept, and the most bytes of their blocks.
const MAX_ENTRIES: usize = 512;
const MAX_BYTES: usize = 16 * 1024 * 1024;

/// One block, and where it stood in its reply.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Placed {
    pub(super) after_text: bool,
    pub(super) calls_before: usize,
    pub(super) block: Value,
}

/// The blocks of one reply, none when it had none.
#[derive(Debug)]
pub(super) struct Kept {
    pub(super) model: String,
    pub(super) blocks: Vec<Placed>,
}

/// Which reply: by its first tool call, or, for text alone, by the history before it and the
/// text, so that two conversations saying the same words do not share reasoning.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Key {
    base_url: String,
    reply: Reply,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Reply {
    Call(String),
    Text(u64),
}

impl Key {
    pub(super) fn call(base_url: &str, id: &str) -> Key {
        Key {
            base_url: base_url.to_owned(),
            reply: Reply::Call(id.to_owned()),
        }
    }

    pub(super) fn text(base_url: &str, history: &History, text: &str) -> Key {
        let mut hasher = history.0.clone();
        text.hash(&mut hasher);
        Key {
            base_url: base_url.to_owned(),
            reply: Reply::Text(hasher.finish()),
        }
    }
}

/// A running hash of the messages of a conversation.
#[derive(Default)]
pub(super) struct History(DefaultHasher);

impl History {
    pub(super) fn add(&mut self, message: &ChatMessage) {
        message.to_wire().to_string().hash(&mut self.0);
    }
}

#[derive(Default)]
struct Cache {
    entries: HashMap<Key, (Arc<Kept>, usize, u64)>,
    bytes: usize,
    clock: u64,
}

impl Cache {
    fn remove(&mut self, key: &Key) {
        if let Some((_, size, _)) = self.entries.remove(key) {
            self.bytes -= size;
        }
    }

    fn put(&mut self, key: Key, kept: Kept) {
        self.remove(&key);
        let size = kept
            .blocks
            .iter()
            .map(|placed| placed.block.to_string().len())
            .sum::<usize>();
        if size > MAX_BYTES {
            return;
        }
        self.clock += 1;
        self.bytes += size;
        self.entries.insert(key, (Arc::new(kept), size, self.clock));
        while self.entries.len() > MAX_ENTRIES || self.bytes > MAX_BYTES {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, _, used))| *used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.remove(&oldest);
        }
    }

    fn get(&mut self, key: &Key) -> Option<Arc<Kept>> {
        self.clock += 1;
        let (kept, _, used) = self.entries.get_mut(key)?;
        *used = self.clock;
        Some(Arc::clone(kept))
    }
}

/// One cache for the process: a client is built anew for calls of the same conversation.
static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

fn cache() -> std::sync::MutexGuard<'static, Cache> {
    CACHE.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn keep(key: Key, kept: Kept) {
    cache().put(key, kept);
}

pub(super) fn kept(key: &Key) -> Option<Arc<Kept>> {
    cache().get(key)
}

/// Drops replies whose blocks the API refused.
pub(super) fn forget(keys: &[Key]) {
    let mut cache = cache();
    for key in keys {
        cache.remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn kept_of(data: &str) -> Kept {
        Kept {
            model: "m".into(),
            blocks: vec![Placed {
                after_text: false,
                calls_before: 0,
                block: json!({ "type": "redacted_thinking", "data": data }),
            }],
        }
    }

    #[test]
    fn the_oldest_unused_reply_goes_first_at_either_bound() {
        let mut cache = Cache::default();
        let key = |n: usize| Key::call("u", &n.to_string());
        for n in 0..MAX_ENTRIES {
            cache.put(key(n), kept_of("x"));
        }
        assert!(cache.get(&key(0)).is_some());
        cache.put(key(MAX_ENTRIES), kept_of("x"));
        assert!(cache.get(&key(0)).is_some());
        assert!(cache.get(&key(1)).is_none());
        cache.put(key(1), kept_of(&"y".repeat(MAX_BYTES - 100)));
        assert!(cache.bytes <= MAX_BYTES);
        assert!(cache.get(&key(1)).is_some());
        cache.put(key(2), kept_of(&"y".repeat(MAX_BYTES + 1)));
        assert!(cache.get(&key(2)).is_none());
    }
}
