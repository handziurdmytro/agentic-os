use e10::worker::Worker;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn submitted_job_runs_before_shutdown_returns() {
    for round in 0..100 {
        let done = Arc::new(AtomicUsize::new(0));
        let worker = Worker::spawn();
        let counter = done.clone();
        worker.submit(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        worker.shutdown();
        assert_eq!(done.load(Ordering::SeqCst), 1, "round {round}");
    }
}

#[test]
fn shutdown_without_jobs_returns() {
    Worker::spawn().shutdown();
}
