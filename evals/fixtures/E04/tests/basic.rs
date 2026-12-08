use e04::level::LogLevel;

#[test]
fn ordering() {
    assert!(LogLevel::Trace < LogLevel::Error);
    assert_eq!(LogLevel::Warn.as_str(), "warn");
}
