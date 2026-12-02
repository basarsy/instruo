//! Deciding whether an editable field's value changed while it was active.
//! Kept free of UIA so the rules can be unit-tested.

/// Value history of the field the user last clicked.
#[derive(Debug)]
pub struct FieldValue {
    /// Value before the user could type. `None` = unknown: the first read
    /// came too late (keys were pressed between the click and the read).
    baseline: Option<String>,
    last_seen: String,
}

impl FieldValue {
    /// `first_read` is the value read while handling the click.
    /// `typed_before_read` is whether any key went down between the click
    /// and that read. Handling can lag the real click (cold UIA, slow
    /// machine), and without this check text typed in that gap would
    /// count as the field's original value and never be reported.
    pub fn new(first_read: String, typed_before_read: bool) -> Self {
        Self {
            baseline: (!typed_before_read).then(|| first_read.clone()),
            last_seen: first_read,
        }
    }

    pub fn observe(&mut self, value: String) {
        self.last_seen = value;
    }

    /// The final value if the user changed it (empty = cleared).
    ///
    /// With an unknown baseline, any non-empty value counts as typed. A
    /// prefilled field that only got e.g. Tab during the gap is reported
    /// too; that is preferable to dropping real input.
    pub fn change(&self) -> Option<&str> {
        let changed = match &self.baseline {
            Some(b) => self.last_seen != *b,
            None => !self.last_seen.is_empty(),
        };
        changed.then_some(self.last_seen.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::FieldValue;

    #[test]
    fn untouched_field_reports_nothing() {
        let f = FieldValue::new("abc".into(), false);
        assert_eq!(f.change(), None);
    }

    #[test]
    fn typed_text_is_reported() {
        let mut f = FieldValue::new(String::new(), false);
        f.observe("PN-1234".into());
        assert_eq!(f.change(), Some("PN-1234"));
    }

    #[test]
    fn clearing_a_field_is_reported_as_empty() {
        let mut f = FieldValue::new("old".into(), false);
        f.observe(String::new());
        assert_eq!(f.change(), Some(""));
    }

    #[test]
    fn restoring_the_original_value_reports_nothing() {
        let mut f = FieldValue::new("abc".into(), false);
        f.observe("abcd".into());
        f.observe("abc".into());
        assert_eq!(f.change(), None);
    }

    #[test]
    fn text_typed_before_a_late_first_read_is_reported() {
        // The click was handled after the user had already typed.
        let f = FieldValue::new("PN-1234".into(), true);
        assert_eq!(f.change(), Some("PN-1234"));
    }

    #[test]
    fn late_first_read_of_an_empty_field_reports_nothing() {
        let f = FieldValue::new(String::new(), true);
        assert_eq!(f.change(), None);
    }

    #[test]
    fn late_first_read_then_more_typing_reports_the_final_value() {
        let mut f = FieldValue::new("PN".into(), true);
        f.observe("PN-1234".into());
        assert_eq!(f.change(), Some("PN-1234"));
    }
}
