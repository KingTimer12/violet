//! The window's frame: title bar, tab strip, editor toolbar, status bar and
//! the welcome page.

use super::workspace::format_duration;

/// Intervals offered for reading a tab's rows again on their own.
pub const AUTO_REFRESH: [(u64, &str); 7] = [
    (5, "5 seconds"),
    (10, "10 seconds"),
    (30, "30 seconds"),
    (60, "1 minute"),
    (300, "5 minutes"),
    (900, "15 minutes"),
    (3600, "1 hour"),
];

/// What the status bar's round trip stands for.
pub fn health_card(metrics: &crate::metrics::Metrics, sessions: usize) -> String {
    let ms = |duration: Option<std::time::Duration>| {
        duration.map_or_else(
            || "-".to_owned(),
            |d| format!("{:.1} ms", d.as_secs_f64() * 1000.0),
        )
    };
    let latency = &metrics.latency;
    let mut lines = vec![
        format!(
            "Round trip: last {}, average {}, best {}, worst {}",
            ms(latency.last()),
            ms(latency.average()),
            ms(latency.min()),
            ms(latency.max())
        ),
        format!("Jitter: {}", ms(latency.jitter())),
    ];
    if let Some(connect) = metrics.connect_time {
        lines.push(format!("Connected in {}", format_duration(connect)));
    }
    if let Some(online) = metrics.online_for(std::time::Instant::now()) {
        lines.push(format!("Online for {}", format_duration(online)));
    }
    lines.push(format!(
        "{} reconnects, {} lost connections this run",
        metrics.reconnects(),
        metrics.drops
    ));
    lines.push(format!(
        "{sessions} open session{}; Violet keeps one per database and no pool",
        if sessions == 1 { "" } else { "s" }
    ));
    lines.join("\n")
}
