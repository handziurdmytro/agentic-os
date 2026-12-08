use e03::ring::RingBuffer;

fn contents(ring: &RingBuffer<u32>) -> Vec<u32> {
    ring.iter().copied().collect()
}

#[test]
fn wraps_around_many_times() {
    let mut ring = RingBuffer::new(4).unwrap();
    let mut evicted = Vec::new();
    for n in 0..23u32 {
        if let Some(old) = ring.push(n) {
            evicted.push(old);
        }
        let lo = (n + 1).saturating_sub(4);
        assert_eq!(contents(&ring), (lo..=n).collect::<Vec<_>>());
        assert_eq!(ring.len(), (n as usize + 1).min(4));
    }
    assert_eq!(evicted, (0..19).collect::<Vec<_>>());
}

#[test]
fn capacity_one_keeps_latest() {
    let mut ring = RingBuffer::new(1).unwrap();
    assert_eq!(ring.push(10u32), None);
    assert_eq!(ring.push(11), Some(10));
    assert_eq!(ring.push(12), Some(11));
    assert_eq!(contents(&ring), vec![12]);
    assert_eq!(ring.pop(), Some(12));
    assert!(ring.is_empty());
}

#[test]
fn capacity_zero_is_an_error() {
    let err = RingBuffer::<u32>::new(0).unwrap_err();
    assert!(!err.to_string().is_empty());
}

#[test]
fn pop_and_push_interleave_when_full() {
    let mut ring = RingBuffer::new(3).unwrap();
    for n in 1..=5u32 {
        ring.push(n);
    }
    assert_eq!(ring.pop(), Some(3));
    assert_eq!(ring.push(6), None);
    assert_eq!(ring.push(7), Some(4));
    assert_eq!(contents(&ring), vec![5, 6, 7]);
    assert_eq!(ring.capacity(), 3);
}
