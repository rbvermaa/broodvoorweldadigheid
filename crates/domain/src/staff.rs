/// The name to show for a staff member: empty when the stored name is an email address,
/// as the bootstrap owner's is (ADR 0062).
#[must_use]
pub fn shown_staff_name(name: &str) -> &str {
    if name.contains('@') { "" } else { name }
}

#[cfg(test)]
mod tests {
    use super::shown_staff_name;

    #[test]
    fn an_address_is_not_shown() {
        assert_eq!(shown_staff_name("Anna"), "Anna");
        assert_eq!(shown_staff_name("owner@example.org"), "");
    }
}
