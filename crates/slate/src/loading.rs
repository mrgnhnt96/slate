//! What the app says it's still loading, so Slate doesn't call the window
//! idle while work it spawned hasn't come back yet. A window can be still,
//! with nothing to draw, while a fetch is on its way; only the app knows.
//!
//! ```ignore
//! cx.spawn(async move |this, cx| {
//!     let _loading = slate::loading("the inbox");
//!     let messages = fetch_inbox().await;
//!     this.update(cx, |inbox, cx| inbox.show(messages, cx))
//! })
//! .detach();
//! ```
//!
//! The mark holds until the [`Loading`] is dropped. It's cheap, and does
//! nothing visible to the app; outside Slate nothing reads it. No GPUI in
//! here, so a crate of the app's that doesn't use GPUI can mark its work
//! too.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

static MARKS: Mutex<BTreeMap<u64, String>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicU64 = AtomicU64::new(0);

/// Marks the app as loading `what` until the mark is dropped: `"the inbox"`
/// reads "the app is loading the inbox" when Slate says what's still busy.
/// Hold it in the task that does the loading.
#[must_use = "the app counts as loading only while the mark is held"]
pub fn loading(what: impl Into<String>) -> Loading {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    marks().insert(id, what.into());
    Loading { id }
}

/// Held while the app loads something ([`loading`]). Dropping it ends the
/// mark. It can move into a spawned task, on any thread.
#[derive(Debug)]
pub struct Loading {
    id: u64,
}

impl Drop for Loading {
    fn drop(&mut self) {
        marks().remove(&self.id);
    }
}

/// What the app is loading now, oldest mark first.
pub fn now() -> Vec<String> {
    marks().values().cloned().collect()
}

fn marks() -> std::sync::MutexGuard<'static, BTreeMap<u64, String>> {
    // A panic while the lock was held leaves the map whole.
    MARKS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_holds_until_it_is_dropped() {
        let inbox = loading("the test inbox");
        let avatars = loading("the test avatars");
        let ours = || now().into_iter().filter(|what| what.starts_with("the test ")).collect::<Vec<_>>();
        assert_eq!(ours(), ["the test inbox", "the test avatars"]);
        drop(inbox);
        assert_eq!(ours(), ["the test avatars"]);
        let moved = std::thread::spawn(move || drop(avatars));
        moved.join().unwrap();
        assert!(ours().is_empty());
    }
}
