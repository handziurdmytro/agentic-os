use e08::registry::Registry;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

fn assert_send_sync<T: Send + Sync + 'static>() {}

#[test]
fn registry_is_send_and_sync() {
    assert_send_sync::<Registry>();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stress_distinct_names() {
    let registry = Arc::new(Registry::new());
    let mut handles = Vec::new();
    for worker in 0..8 {
        let registry = registry.clone();
        handles.push(tokio::spawn(async move {
            let mut got = Vec::new();
            for n in 0..250 {
                let name = format!("w{worker}-{n}");
                let id = registry.register(&name).await;
                got.push((name, id));
            }
            got
        }));
    }
    let mut all = Vec::new();
    for handle in handles {
        all.extend(handle.await.unwrap());
    }
    assert_eq!(all.len(), 2000);
    let ids: HashSet<u64> = all.iter().map(|(_, id)| *id).collect();
    assert_eq!(ids.len(), 2000);
    assert!(ids.iter().all(|id| *id < 2000));
    assert_eq!(registry.len(), 2000);
    assert_eq!(registry.registrations(), 2000);
    for (name, id) in all {
        assert_eq!(registry.get(&name), Some(id));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stress_shared_names_get_one_id() {
    let registry = Arc::new(Registry::new());
    let mut handles = Vec::new();
    for _ in 0..16 {
        let registry = registry.clone();
        handles.push(tokio::spawn(async move {
            let mut got = Vec::new();
            for n in 0..100 {
                let name = format!("shared-{}", n % 40);
                let id = registry.register(&name).await;
                got.push((name, id));
            }
            got
        }));
    }
    let mut seen: HashMap<String, u64> = HashMap::new();
    for handle in handles {
        for (name, id) in handle.await.unwrap() {
            assert_eq!(*seen.entry(name).or_insert(id), id);
        }
    }
    assert_eq!(seen.len(), 40);
    assert_eq!(registry.len(), 40);
    assert_eq!(registry.registrations(), 1600);
    let ids: HashSet<u64> = seen.values().copied().collect();
    assert_eq!(ids, (0..40).collect::<HashSet<u64>>());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn readers_run_alongside_writers() {
    let registry = Arc::new(Registry::new());
    let writer = {
        let registry = registry.clone();
        tokio::spawn(async move {
            for n in 0..500 {
                registry.register(&format!("n{n}")).await;
            }
        })
    };
    let reader = {
        let registry = registry.clone();
        tokio::spawn(async move {
            let mut last = 0;
            for _ in 0..500 {
                let len = registry.len();
                assert!(len >= last);
                last = len;
                tokio::task::yield_now().await;
            }
        })
    };
    writer.await.unwrap();
    reader.await.unwrap();
    assert_eq!(registry.len(), 500);
}
