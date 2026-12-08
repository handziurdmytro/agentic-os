Replace every unwrap() in src/store.rs with a thiserror-based StoreError returned to the caller. Behaviour on valid input must not change.
