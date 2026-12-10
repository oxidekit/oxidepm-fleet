use fleet_types::time::{utc_to_the_minute, utc_to_the_second, Rfc3339};

#[test]
fn timestamps_name_the_pinned_instants_or_are_refused() {
    let rows: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/rfc3339.json")).unwrap();
    for row in rows.as_array().unwrap() {
        let input = row["input"].as_str().unwrap();
        let expected: Option<(i64, u32)> = serde_json::from_value(row["instant"].clone()).unwrap();
        let read = Rfc3339::parse(input).map(|at| (at.unix_seconds(), at.subsec_nanos()));
        assert_eq!(read, expected, "{input:?}");
    }
}

#[test]
fn utc_times_are_written_through_the_year_9999() {
    for (seconds, minute, second) in [
        (-1, "1969-12-31 23:59 UTC", "1969-12-31 23:59:59 UTC"),
        (0, "1970-01-01 00:00 UTC", "1970-01-01 00:00:00 UTC"),
        (
            253_402_300_799,
            "9999-12-31 23:59 UTC",
            "9999-12-31 23:59:59 UTC",
        ),
    ] {
        assert_eq!(utc_to_the_minute(seconds).as_deref(), Some(minute));
        assert_eq!(utc_to_the_second(seconds).as_deref(), Some(second));
    }
    for seconds in [i64::MIN, 253_402_300_800, i64::MAX] {
        assert_eq!(utc_to_the_minute(seconds), None, "{seconds}");
        assert_eq!(utc_to_the_second(seconds), None, "{seconds}");
    }
}
