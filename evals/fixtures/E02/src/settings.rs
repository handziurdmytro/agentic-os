#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub name: String,
    pub retries: u32,
    pub verbose: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            name: "default".to_string(),
            retries: 3,
            verbose: false,
        }
    }
}
