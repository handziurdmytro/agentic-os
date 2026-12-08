use e04::level::{LogLevel, ParseLevelError};
use std::str::FromStr;

#[test]
fn parses_all_levels_case_insensitively() {
    for (text, level) in [
        ("trace", LogLevel::Trace),
        ("DEBUG", LogLevel::Debug),
        ("Info", LogLevel::Info),
        ("wArN", LogLevel::Warn),
        ("ERROR", LogLevel::Error),
    ] {
        assert_eq!(LogLevel::from_str(text).unwrap(), level);
        assert_eq!(text.parse::<LogLevel>().unwrap(), level);
    }
}

#[test]
fn error_names_input() {
    let err: ParseLevelError = "loud".parse::<LogLevel>().unwrap_err();
    assert!(err.to_string().contains("loud"));
    let _: &dyn std::error::Error = &err;
}
