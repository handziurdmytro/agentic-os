use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Debug, Default)]
struct Inner {
    ids: HashMap<String, u64>,
    next: u64,
    registrations: u64,
}

#[derive(Debug, Default)]
pub struct Registry {
    inner: RefCell<Inner>,
}

impl Registry {
    pub fn new() -> Self {
        Registry::default()
    }

    pub async fn register(&self, name: &str) -> u64 {
        let mut inner = self.inner.borrow_mut();
        let next = inner.next;
        let id = *inner.ids.entry(name.to_string()).or_insert(next);
        if id == next {
            inner.next += 1;
        }
        tokio::task::yield_now().await;
        inner.registrations += 1;
        id
    }

    pub fn get(&self, name: &str) -> Option<u64> {
        self.inner.borrow().ids.get(name).copied()
    }

    pub fn len(&self) -> usize {
        self.inner.borrow().ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn registrations(&self) -> u64 {
        self.inner.borrow().registrations
    }
}
