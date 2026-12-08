use e08::registry::Registry;

#[tokio::test]
async fn registers_in_order() {
    let registry = Registry::new();
    assert_eq!(registry.register("a").await, 0);
    assert_eq!(registry.register("b").await, 1);
    assert_eq!(registry.register("a").await, 0);
    assert_eq!(registry.len(), 2);
    assert_eq!(registry.registrations(), 3);
    assert_eq!(registry.get("b"), Some(1));
    assert_eq!(registry.get("c"), None);
}

#[tokio::test]
async fn concurrent_registration_on_one_task() {
    let registry = Registry::new();
    let (a, b) = tokio::join!(registry.register("x"), registry.register("y"));
    assert_ne!(a, b);
    assert_eq!(registry.len(), 2);
}
