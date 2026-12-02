use std::collections::HashMap;
use std::sync::Mutex;

static DROPS: Mutex<DropCounts> = Mutex::new(DropCounts {
    reasons: None,
    keys: None,
});

#[derive(Default)]
pub(crate) struct DropCounts {
    reasons: Option<HashMap<&'static str, u64>>,
    keys: Option<HashMap<String, u64>>,
}

impl DropCounts {
    fn record(&mut self, reason: &'static str, key: Option<&str>) {
        *self
            .reasons
            .get_or_insert_with(HashMap::new)
            .entry(reason)
            .or_default() += 1;
        if let Some(key) = key {
            let keys = self.keys.get_or_insert_with(HashMap::new);
            if let Some(count) = keys.get_mut(key) {
                *count += 1;
            } else {
                keys.insert(key.to_owned(), 1);
            }
        }
    }

    pub(crate) fn log(self) {
        let reasons = ranked(self.reasons, usize::MAX);
        let top_keys = ranked(self.keys, 10);
        tracing::info!(
            ?reasons,
            ?top_keys,
            "draws and dispatches dropped at pipeline selection in the last meter interval"
        );
    }
}

fn ranked<K: Ord>(counts: Option<HashMap<K, u64>>, limit: usize) -> Vec<(K, u64)> {
    let mut entries: Vec<_> = counts.into_iter().flatten().collect();
    entries.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    entries.truncate(limit);
    entries
}

pub(super) fn record(reason: &'static str, key: Option<&str>) {
    DROPS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .record(reason, key);
}

pub(crate) fn take() -> DropCounts {
    std::mem::take(&mut *DROPS.lock().unwrap_or_else(|e| e.into_inner()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_per_interval_with_top_ten_keys() {
        let mut counts = DropCounts::default();
        for i in (0..11).rev() {
            counts.record("queued or compiling", Some(&format!("key{i:02}")));
        }
        counts.record("pipeline creation failed", Some("key10"));
        counts.record("no pipeline set", None);

        let interval = std::mem::take(&mut counts);
        assert_eq!(
            ranked(interval.reasons, usize::MAX),
            [
                ("queued or compiling", 11),
                ("no pipeline set", 1),
                ("pipeline creation failed", 1)
            ]
        );
        let top = ranked(interval.keys, 10);
        assert_eq!(top.len(), 10);
        assert_eq!(top[0], ("key10".to_owned(), 2));
        assert_eq!(top[9], ("key08".to_owned(), 1));

        counts.record("queued or compiling", Some("key10"));
        assert_eq!(
            ranked(counts.reasons, usize::MAX),
            [("queued or compiling", 1)]
        );
        assert_eq!(ranked(counts.keys, 10), [("key10".to_owned(), 1)]);
    }
}
