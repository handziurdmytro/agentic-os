use e10::worker::Worker;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

#[test]
fn single_job_is_never_lost() {
    for round in 0..1500 {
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
fn every_queued_job_runs_in_order() {
    for round in 0..800 {
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let worker = Worker::spawn();
        for n in 0..3 {
            let log = log.clone();
            worker.submit(move || log.lock().unwrap().push(n));
        }
        worker.shutdown();
        assert_eq!(*log.lock().unwrap(), vec![0, 1, 2], "round {round}");
    }
}

#[test]
fn jobs_from_other_threads_are_never_lost() {
    for round in 0..300 {
        let done = Arc::new(AtomicUsize::new(0));
        let worker = Arc::new(Worker::spawn());
        let mut producers = Vec::new();
        for _ in 0..3 {
            let worker = worker.clone();
            let done = done.clone();
            producers.push(thread::spawn(move || {
                for _ in 0..4 {
                    let done = done.clone();
                    worker.submit(move || {
                        done.fetch_add(1, Ordering::SeqCst);
                    });
                }
            }));
        }
        for producer in producers {
            producer.join().unwrap();
        }
        let worker = Arc::into_inner(worker).expect("producers finished");
        worker.shutdown();
        assert_eq!(done.load(Ordering::SeqCst), 12, "round {round}");
    }
}

#[test]
fn idle_worker_shuts_down() {
    for _ in 0..300 {
        Worker::spawn().shutdown();
    }
}
