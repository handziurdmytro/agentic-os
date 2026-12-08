use std::collections::HashMap;
use std::time::{Duration, SystemTime};

#[derive(Debug)]
pub struct Cache {
    ttl: Duration,
    entries: HashMap<String, (String, SystemTime)>,
}

impl Cache {
    pub fn new(ttl: Duration) -> Self {
        Cache {
            ttl,
            entries: HashMap::new(),
        }
    }

    pub fn put(&mut self, key: &str, value: &str) {
        self.entries
            .insert(key.to_string(), (value.to_string(), SystemTime::now()));
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        let (value, stored_at) = self.entries.get(key)?;
        let age = SystemTime::now()
            .duration_since(*stored_at)
            .unwrap_or_default();
        (age < self.ttl).then_some(value.as_str())
    }

    pub fn purge_expired(&mut self) -> usize {
        let now = SystemTime::now();
        let ttl = self.ttl;
        let before = self.entries.len();
        self.entries
            .retain(|_, (_, stored_at)| now.duration_since(*stored_at).unwrap_or_default() < ttl);
        before - self.entries.len()
    }
}
