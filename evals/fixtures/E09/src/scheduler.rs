use std::time::{Duration, SystemTime};

#[derive(Debug, Default)]
pub struct Scheduler {
    jobs: Vec<(String, SystemTime)>,
}

impl Scheduler {
    pub fn new() -> Self {
        Scheduler::default()
    }

    pub fn schedule(&mut self, name: &str, delay: Duration) {
        self.jobs
            .push((name.to_string(), SystemTime::now() + delay));
    }

    pub fn pending(&self) -> usize {
        self.jobs.len()
    }

    pub fn take_due(&mut self) -> Vec<String> {
        let now = SystemTime::now();
        let (mut due, later): (Vec<_>, Vec<_>) =
            self.jobs.drain(..).partition(|(_, at)| *at <= now);
        self.jobs = later;
        due.sort_by_key(|(_, at)| *at);
        due.into_iter().map(|(name, _)| name).collect()
    }
}
