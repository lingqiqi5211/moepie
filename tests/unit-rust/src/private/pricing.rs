use super::china_holidays;
use crate::clock::{Clock, SystemClock};
use jiff::{civil::Date, tz::Offset};

#[test]
fn china_holidays_cover_this_year_and_use_valid_dates() {
    let year = Offset::constant(8).to_datetime(SystemClock.now()).year();
    assert!(
        !china_holidays(year).is_empty(),
        "Add the State Council holiday notice for {year}"
    );
    for y in 2026..=year.max(2027) {
        for &(month, first, last) in china_holidays(y) {
            assert!(first <= last);
            Date::new(y, month, first).unwrap();
            Date::new(y, month, last).unwrap();
        }
    }
}
