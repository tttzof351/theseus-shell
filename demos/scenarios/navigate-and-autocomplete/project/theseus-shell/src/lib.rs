pub fn username(email: &str) -> Option<&str> {
    email.split_once('@').map(|(name, _)| name)
}

#[test]
fn login_name() {
    assert_eq!(username("alex@example.org"), Some("alex"));
}
