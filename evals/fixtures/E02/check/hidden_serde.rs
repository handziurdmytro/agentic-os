use e02::settings::Settings;

#[test]
fn ignores_unknown_fields() {
    let s: Settings =
        serde_json::from_str(r#"{"name":"x","retries":5,"verbose":true,"extra":[1,2]}"#).unwrap();
    assert_eq!(s.name, "x");
    assert_eq!(s.retries, 5);
    assert!(s.verbose);
}

#[test]
fn round_trip() {
    let s = Settings {
        name: "rt".to_string(),
        retries: 9,
        verbose: true,
    };
    let json = serde_json::to_string(&s).unwrap();
    let back: Settings = serde_json::from_str(&json).unwrap();
    assert_eq!(s, back);
}
