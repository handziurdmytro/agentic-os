use e05::store::{Store, StoreError};

fn assert_error<E: std::error::Error + Send + Sync + 'static>(_: &E) {}

#[test]
fn malformed_line_is_an_error() {
    let err: StoreError = Store::load("ok=1\nthis line has no separator\n").unwrap_err();
    assert_error(&err);
    assert!(!err.to_string().is_empty());
}

#[test]
fn missing_key_is_an_error() {
    let store = Store::load("a=1").unwrap();
    let err: StoreError = store.get_int("nope").unwrap_err();
    assert!(err.to_string().contains("nope"));
}

#[test]
fn non_numeric_value_is_an_error() {
    let store = Store::load("a=1\nb=twelve").unwrap();
    let err: StoreError = store.get_int("b").unwrap_err();
    assert_error(&err);
    assert!(store.sum(&["a", "b"]).is_err());
}

#[test]
fn empty_store_has_no_first_key() {
    let store = Store::load("# nothing\n\n").unwrap();
    let err: StoreError = store.first_key().unwrap_err();
    assert!(!err.to_string().is_empty());
}

#[test]
fn valid_input_behaves_as_before() {
    let store = Store::load("  b = 7 \n#x\na= -2\nc =40").unwrap();
    assert_eq!(store.len(), 3);
    assert_eq!(store.first_key().unwrap(), "a");
    assert_eq!(store.get_int("a").unwrap(), -2);
    assert_eq!(store.sum(&["a", "b", "c"]).unwrap(), 45);
    assert_eq!(store.sum(&[]).unwrap(), 0);
}
