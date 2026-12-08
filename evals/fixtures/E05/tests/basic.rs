use e05::store::Store;

#[test]
fn loads_pairs_and_skips_comments() {
    let store = Store::load("# c\na = 1\n\nb=2\n").unwrap();
    assert_eq!(store.len(), 2);
    assert!(!store.is_empty());
}

#[test]
fn reads_numbers() {
    let store = Store::load("a=1\nb=-20\nc=300").unwrap();
    assert_eq!(store.get_int("b").unwrap(), -20);
    assert_eq!(store.sum(&["a", "b", "c"]).unwrap(), 281);
}

#[test]
fn first_key_is_smallest() {
    let store = Store::load("z=1\nm=2").unwrap();
    assert_eq!(store.first_key().unwrap(), "m");
}
