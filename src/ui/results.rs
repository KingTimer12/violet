//! The results pane: a grid per result set, command summaries, errors, and
//! the progress of a running query.

pub const FETCH_SIZES: [u64; 6] = [50, 100, 200, 500, 1_000, 5_000];

/// `just now`, `42 s ago`, `3 min ago`.
pub fn format_age(age: std::time::Duration) -> String {
    match age.as_secs() {
        0..=1 => "just now".to_owned(),
        seconds @ 2..=59 => format!("{seconds} s ago"),
        seconds => format!("{} min ago", seconds / 60),
    }
}
