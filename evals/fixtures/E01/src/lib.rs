use std::collections::BTreeMap;

pub fn parse_cfg(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (key, value) = line.split_once('=')?;
            Some((key.trim().to_string(), value.trim().to_string()))
        })
        .collect()
}

pub fn get_or<'a>(text: &'a str, key: &str, default: &'a str) -> String {
    parse_cfg(text)
        .get(key)
        .cloned()
        .unwrap_or_else(|| default.to_string())
}
