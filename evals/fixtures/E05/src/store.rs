use std::collections::BTreeMap;

#[derive(Debug, Clone, Default)]
pub struct Store {
    items: BTreeMap<String, String>,
}

impl Store {
    pub fn load(text: &str) -> Result<Store, String> {
        let mut items = BTreeMap::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line.split_once('=').unwrap();
            items.insert(key.trim().to_string(), value.trim().to_string());
        }
        Ok(Store { items })
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn get_int(&self, key: &str) -> Result<i64, String> {
        let raw = self.items.get(key).unwrap();
        Ok(raw.parse::<i64>().unwrap())
    }

    pub fn sum(&self, keys: &[&str]) -> Result<i64, String> {
        let mut total = 0;
        for key in keys {
            total += self.get_int(key)?;
        }
        Ok(total)
    }

    pub fn first_key(&self) -> Result<&str, String> {
        Ok(self.items.keys().next().unwrap().as_str())
    }
}
