//! Which clicks the recorder drops before doing any work for them.

/// True when a click on a window of process `window_pid` must be ignored
/// because the recording was asked to skip `ignore`'s windows.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn ignored(window_pid: u32, ignore: Option<u32>) -> bool {
    ignore == Some(window_pid)
}

#[cfg(test)]
mod tests {
    use super::ignored;

    #[test]
    fn own_process_clicks_are_ignored() {
        assert!(ignored(42, Some(42)));
        assert!(!ignored(42, Some(7)));
        assert!(!ignored(42, None));
    }
}
