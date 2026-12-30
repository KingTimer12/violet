//! The query history: every query run from an editor, searchable, to run
//! again or bring back into an editor.

/// `14:03` today, `Yesterday 14:03`, `Oct 12 14:03` this year, else the
/// full date; in the local time zone.
pub fn when(at: u64, now: &jiff::Zoned) -> String {
    let Ok(timestamp) = jiff::Timestamp::from_millisecond(i64::try_from(at).unwrap_or(i64::MAX))
    else {
        return String::new();
    };
    let time = timestamp.to_zoned(now.time_zone().clone());
    let (date, today) = (time.date(), now.date());
    if date == today {
        time.strftime("%H:%M").to_string()
    } else if today.yesterday().is_ok_and(|yesterday| yesterday == date) {
        time.strftime("Yesterday %H:%M").to_string()
    } else if date.year() == today.year() {
        time.strftime("%b %-d %H:%M").to_string()
    } else {
        time.strftime("%Y-%m-%d %H:%M").to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_relative_to_today() {
        let now: jiff::Zoned = "2026-10-14T15:30:00-03:00[America/Sao_Paulo]"
            .parse()
            .expect("time");
        let at = |text: &str| {
            let zoned: jiff::Zoned = text.parse().expect("time");
            u64::try_from(zoned.timestamp().as_millisecond()).expect("positive")
        };
        assert_eq!(
            when(at("2026-10-14T09:05:00-03:00[America/Sao_Paulo]"), &now),
            "09:05"
        );
        assert_eq!(
            when(at("2026-10-13T23:59:00-03:00[America/Sao_Paulo]"), &now),
            "Yesterday 23:59"
        );
        assert_eq!(
            when(at("2026-02-01T08:00:00-03:00[America/Sao_Paulo]"), &now),
            "Feb 1 08:00"
        );
        assert_eq!(
            when(at("2025-12-31T08:00:00-03:00[America/Sao_Paulo]"), &now),
            "2025-12-31 08:00"
        );
    }
}
