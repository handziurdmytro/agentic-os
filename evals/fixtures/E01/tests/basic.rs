use e01::{get_or, parse_cfg};

#[test]
fn parses_pairs_and_skips_comments() {
    let cfg = parse_cfg("# c\na = 1\n\nb=two\n");
    assert_eq!(cfg.len(), 2);
    assert_eq!(cfg["a"], "1");
    assert_eq!(cfg["b"], "two");
}

#[test]
fn default_when_missing() {
    assert_eq!(get_or("a=1", "z", "d"), "d");
}
