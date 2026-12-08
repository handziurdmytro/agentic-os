use e03::ring::RingBuffer;

#[test]
fn push_below_capacity() {
    let mut ring = RingBuffer::new(3).unwrap();
    assert_eq!(ring.push(1), None);
    assert_eq!(ring.push(2), None);
    assert_eq!(ring.len(), 2);
    assert_eq!(ring.iter().copied().collect::<Vec<_>>(), vec![1, 2]);
}

#[test]
fn push_when_full() {
    let mut ring = RingBuffer::new(3).unwrap();
    for n in 1..=3 {
        ring.push(n);
    }
    assert_eq!(ring.push(4), Some(1));
    assert_eq!(ring.iter().copied().collect::<Vec<_>>(), vec![2, 3, 4]);
}

#[test]
fn pop_returns_oldest() {
    let mut ring = RingBuffer::new(2).unwrap();
    ring.push("a");
    ring.push("b");
    assert_eq!(ring.pop(), Some("a"));
    assert_eq!(ring.len(), 1);
}
