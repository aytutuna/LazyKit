mod common;

use lazy_scan::document_date::{DocumentDate, combined_date, parse_date};
use lazy_scan::receipt_date::{
    dates_in, find_date, fold, month_alternation, month_names, prefers_day_first,
    prefers_year_first,
};
use serde_json::Value;

// Lazy Scan's date table (ReceiptDateCases) and extra lines through the date reader. testdata/scan/receipt.json holds what the C#
// reader makes of each, for the day-first and year-first readings.

const TODAY: DocumentDate = DocumentDate {
    year: 2026,
    month: 10,
    day: 19,
};

fn lines(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap().to_string())
        .collect()
}

fn date(s: &str) -> DocumentDate {
    parse_date(s).unwrap()
}

#[test]
fn every_line_is_read_as_in_c_sharp() {
    let vectors = common::json("receipt.json");
    let all = vectors["dates"].as_array().unwrap();
    assert!(all.len() > 300);
    for case in all {
        let text = lines(&case["lines"]);
        let got = find_date(
            &text,
            TODAY,
            case["day_first"].as_bool().unwrap(),
            case["year_first"].as_bool().unwrap(),
        );
        assert_eq!(
            got.map(|d| d.to_string()),
            case["got"].as_str().map(String::from),
            "{case}"
        );
    }
}

#[test]
fn every_line_gives_the_dates_c_sharp_finds() {
    let vectors = common::json("receipt.json");
    let all = vectors["dates_in"].as_array().unwrap();
    assert!(all.len() > 100);
    let earliest = TODAY.adding_years(-10).day_number();
    for case in all {
        let line = case["line"].as_str().unwrap();
        let folded = fold(line);
        assert_eq!(folded, case["folded"].as_str().unwrap(), "{line}");
        let got = dates_in(
            &folded,
            case["day_first"].as_bool().unwrap(),
            case["year_first"].as_bool().unwrap(),
            earliest,
            TODAY.day_number() + 1,
        );
        let want: Vec<String> = case["dates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d.as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            got.iter().map(|d| d.to_string()).collect::<Vec<_>>(),
            want,
            "{case}"
        );
    }
}

#[test]
fn folding_matches_c_sharp() {
    let vectors = common::json("receipt.json");
    for pair in vectors["fold"].as_array().unwrap() {
        assert_eq!(fold(pair[0].as_str().unwrap()), pair[1].as_str().unwrap());
    }
    assert_eq!(
        fold("TARİH 12 Mart 2026 Perşembe"),
        "tarih 12 mart 2026 persembe"
    );
    assert_eq!(fold("٢٠٢٦ ۱۲"), "2026 12");
}

#[test]
fn short_date_patterns_say_which_way_round_a_region_writes_them() {
    let vectors = common::json("receipt.json");
    for p in vectors["patterns"]["short_dates"].as_array().unwrap() {
        let pattern = p[0].as_str().unwrap();
        assert_eq!(
            prefers_day_first(pattern),
            p[1].as_bool().unwrap(),
            "{pattern}"
        );
        assert_eq!(
            prefers_year_first(pattern),
            p[2].as_bool().unwrap(),
            "{pattern}"
        );
    }
}

#[test]
fn the_month_pattern_takes_every_name_longest_first() {
    let vectors = common::json("receipt.json");
    assert_eq!(
        month_alternation(),
        vectors["patterns"]["months"].as_str().unwrap()
    );
    let names: Vec<&str> = month_alternation().split('|').collect();
    assert_eq!(names.len(), month_names().len());
    assert!(names.windows(2).all(|w| w[0].len() >= w[1].len()));
}

#[test]
fn the_swift_cases_hold() {
    let find = |text: &str, day_first: bool, year_first: bool| {
        let text: Vec<String> = text.split('\n').map(String::from).collect();
        find_date(&text, TODAY, day_first, year_first).map(|d| d.to_string())
    };
    assert_eq!(
        find("12/03/2025", true, false).as_deref(),
        Some("2025-03-12")
    );
    assert_eq!(
        find("12/03/2569", true, false).as_deref(),
        Some("2026-03-12")
    );
    assert_eq!(
        find("令和元年5月1日", false, false).as_deref(),
        Some("2019-05-01")
    );
    assert_eq!(
        find("20.10.2026", true, false).as_deref(),
        Some("2026-10-20")
    );
    assert_eq!(find("21.10.2026", true, false), None);
    assert_eq!(
        find("19.10.2016", true, false).as_deref(),
        Some("2016-10-19")
    );
    assert_eq!(find("18.10.2016", true, false), None);
    assert_eq!(find("29.02.2026", true, false), None);
    assert_eq!(
        find("Printed 01.09.2026\nTarih: 14.09.2026", true, false).as_deref(),
        Some("2026-09-14")
    );
    assert_eq!(find("EXP 10/03/2026", false, false), None);
    assert_eq!(
        find("TABLE 4 SAT 18 APR 2026 10:41", false, false).as_deref(),
        Some("2026-04-18")
    );
    assert_eq!(find("26/03/20", false, true).as_deref(), Some("2026-03-20"));
    assert_eq!(find("26/03/20", true, false).as_deref(), Some("2020-03-26"));
    assert_eq!(find("31/12/25", true, true).as_deref(), Some("2025-12-31"));
    assert_eq!(find("", true, false), None);
    let in_range = dates_in(
        "table 4 sat 18 apr 2026 10:41",
        false,
        false,
        i32::MIN,
        i32::MAX,
    );
    assert_eq!(in_range, vec![DocumentDate::new(2026, 4, 18)]);
}

#[test]
fn the_calendar_and_what_the_task_does_with_dates() {
    assert!(DocumentDate::is_valid(2024, 2, 29));
    assert!(!DocumentDate::is_valid(2025, 2, 29));
    assert!(!DocumentDate::is_valid(1900, 2, 29));
    assert!(DocumentDate::is_valid(2000, 2, 29));
    assert!(!DocumentDate::is_valid(2026, 4, 31));
    assert!(!DocumentDate::is_valid(2026, 13, 1));
    assert!(!DocumentDate::is_valid(2026, 0, 1));
    assert!(DocumentDate::try_create(2026, 6, 31).is_none());
    assert_eq!(DocumentDate::new(1970, 1, 1).day_number(), 0);
    assert_eq!(DocumentDate::new(2026, 4, 1).day_number(), 20544);
    assert_eq!(
        DocumentDate::new(2026, 3, 1).day_number() - DocumentDate::new(2026, 2, 28).day_number(),
        1
    );
    assert_eq!(
        DocumentDate::new(2024, 2, 29).adding_years(-1),
        DocumentDate::new(2023, 2, 28)
    );
    assert_eq!(DocumentDate::new(2026, 3, 5).to_string(), "2026-03-05");
    assert!(DocumentDate::new(2025, 12, 31) < DocumentDate::new(2026, 1, 1));

    let vectors = common::json("receipt.json");
    for pair in vectors["parse"].as_array().unwrap() {
        let got = parse_date(pair[0].as_str().unwrap()).map(|d| d.to_string());
        assert_eq!(got.as_deref(), pair[1].as_str(), "{pair}");
    }
    let dates = [Some(date("2026-03-15")), None, Some(date("2026-03-02"))];
    assert_eq!(combined_date(&dates), Some(date("2026-03-02")));
    assert_eq!(combined_date(&[None, None]), None);
    assert_eq!(combined_date(&[]), None);
}
