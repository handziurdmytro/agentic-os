Registry is used from many tokio tasks and currently panics with a BorrowMutError. Make it safe to share across threads and tasks without holding a lock across an .await.
