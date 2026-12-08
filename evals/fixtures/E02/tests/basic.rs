use e02::settings::Settings;

#[test]
fn defaults() {
    let s = Settings::default();
    assert_eq!(s.retries, 3);
    assert!(!s.verbose);
}
