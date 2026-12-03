//! Deciding whether an editable field's value changed while it was active.
//! Kept free of UIA so the rules can be unit-tested.

/// Value history of the field the user last clicked.
#[derive(Debug)]
pub struct FieldValue {
    /// Value before the user could type. `None` = unknown: the click was
    /// handled so late that the user may already have typed (see
    /// [`FieldValue::new`]).
    baseline: Option<String>,
    last_seen: String,
}

impl FieldValue {
    /// `first_read` is the value read while handling the click.
    /// `read_was_late` means the click was handled long enough after it
    /// happened (cold UIA, slow machine) that typed text may already be in
    /// `first_read`; it must then not be trusted as the original value.
    pub fn new(first_read: String, read_was_late: bool) -> Self {
        Self {
            baseline: (!read_was_late).then(|| first_read.clone()),
            last_seen: first_read,
        }
    }

    /// For a repeat click on the field already being tracked: `baseline` is
    /// its last value read before this click went down (the sampler stops at
    /// each press), which stays trustworthy however late the click itself is
    /// handled.
    pub fn with_baseline(baseline: String, current: String) -> Self {
        Self {
            baseline: Some(baseline),
            last_seen: current,
        }
    }

    pub fn observe(&mut self, value: String) {
        self.last_seen = value;
    }

    /// Latest observed value.
    pub fn last_seen(&self) -> &str {
        &self.last_seen
    }

    /// The final value if the user changed it (empty = cleared).
    ///
    /// With an unknown baseline, any non-empty value counts as typed. That
    /// misreports a prefilled field that was clicked but not edited, and
    /// misses a field cleared during the gap; both only happen when click
    /// handling lagged, and dropping real input would be worse.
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
    fn text_typed_before_a_late_read_is_reported() {
        // The click was handled after the user had already typed.
        let f = FieldValue::new("PN-1234".into(), true);
        assert_eq!(f.change(), Some("PN-1234"));
    }

    #[test]
    fn late_read_of_an_empty_field_reports_nothing() {
        let f = FieldValue::new(String::new(), true);
        assert_eq!(f.change(), None);
    }

    #[test]
    fn late_read_then_more_typing_reports_the_final_value() {
        let mut f = FieldValue::new("PN".into(), true);
        f.observe("PN-1234".into());
        assert_eq!(f.change(), Some("PN-1234"));
    }

    #[test]
    fn repeat_click_keeps_the_known_baseline() {
        // Double-click on a prefilled field, second click handled late.
        let f = FieldValue::with_baseline("abc".into(), "abc".into());
        assert_eq!(f.change(), None);
        let mut f = FieldValue::with_baseline("abc".into(), "abc".into());
        f.observe("abcd".into());
        assert_eq!(f.change(), Some("abcd"));
    }
}
