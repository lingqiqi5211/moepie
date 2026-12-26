use super::*;
use jiff::tz::TimeZone;

const DAYS: [&str; 7] = [
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];
fn minutes(s: &str) -> Option<i32> {
    let (h, m) = s.trim().split_once(':')?;
    if !(1..=2).contains(&h.len()) || m.len() != 2 || h.starts_with('+') || m.starts_with('+') {
        return None;
    }
    let h = h.parse::<i32>().ok()?;
    let m = m.parse::<i32>().ok()?;
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some(h * 60 + m)
}
fn zone(name: &str) -> Option<TimeZone> {
    match name {
        "" | "Local" => Some(TimeZone::system()),
        "UTC" => Some(TimeZone::UTC),
        s => TimeZone::get(s)
            .ok()
            .filter(|z| z.iana_name().is_some_and(|n| n == s)),
    }
}
fn weekday(day: &str) -> Result<usize, &'static str> {
    let d = day.trim().to_ascii_lowercase();
    DAYS.iter()
        .position(|x| d.len() >= 3 && x.starts_with(&d))
        .ok_or("unknown weekday")
}
impl TimeWindow {
    /// Expand an inclusive weekday range, wrapping at Sunday.
    pub fn add_days(&mut self, first: &str, last: &str) -> Result<(), &'static str> {
        let first = weekday(first)?;
        let last = weekday(last)?;
        for i in first..=first + (last + 7 - first) % 7 {
            let day = DAYS[i % 7][..3].to_owned();
            if !self.days.contains(&day) {
                self.days.push(day);
            }
        }
        Ok(())
    }
    pub(super) fn prepare(&mut self) {
        self.resolved = Some((self.zone.clone(), zone(&self.zone)));
    }
    pub(super) fn clean(&mut self) -> Result<(), &'static str> {
        for s in [&mut self.from, &mut self.to] {
            let m = minutes(s).ok_or("expected HH:MM")?;
            *s = format!("{:02}:{:02}", m / 60, m % 60);
        }
        let mut days = [false; 7];
        for day in &self.days {
            days[weekday(day)?] = true;
        }
        self.days.clear();
        if !days.iter().all(|b| *b) {
            for (name, yes) in DAYS.iter().zip(days) {
                if yes {
                    self.days.push(name[..3].into())
                }
            }
        }
        if self.days.is_empty() && self.from == self.to {
            return Err("window includes every minute");
        }
        self.zone = self.zone.trim().into();
        if zone(&self.zone).is_none() {
            return Err("unknown time zone");
        }
        self.resolved = None;
        Ok(())
    }
    pub fn holds(&self, at: Option<Timestamp>) -> bool {
        let (Some(at), Some(from), Some(to)) = (at, minutes(&self.from), minutes(&self.to)) else {
            return false;
        };
        let Some(tz) = (match &self.resolved {
            Some((name, z)) if name == &self.zone => z.clone(),
            _ => zone(&self.zone),
        }) else {
            return false;
        };
        let t = tz.to_datetime(at);
        let minute = i32::from(t.hour()) * 60 + i32::from(t.minute());
        let mut day = t.weekday().to_monday_zero_offset() as usize;
        if from < to && !(from..to).contains(&minute) || from > to && (to..from).contains(&minute) {
            return false;
        }
        if from > to && minute < to {
            day = (day + 6) % 7;
        }
        self.days.is_empty() || self.days.iter().any(|s| s == &DAYS[day][..3])
    }
    pub fn text(&self) -> String {
        let mut s = if self.from == self.to {
            "all day".into()
        } else {
            format!("{}–{}", self.from, self.to)
        };
        let name = |i: usize| {
            let mut d = DAYS[i][..3].to_string();
            d[..1].make_ascii_uppercase();
            d
        };
        let has = |i: usize| self.days.iter().any(|x| x == &DAYS[i][..3]);
        let mut labels = Vec::new();
        let mut i = 0;
        while i < 7 {
            if !has(i) {
                i += 1;
                continue;
            }
            let start = i;
            while i + 1 < 7 && has(i + 1) {
                i += 1;
            }
            if i >= start + 2 {
                labels.push(format!("{}–{}", name(start), name(i)))
            } else {
                labels.extend((start..=i).map(name))
            }
            i += 1;
        }
        if !labels.is_empty() {
            s.push(' ');
            s.push_str(&labels.join(","));
        }
        if !self.zone.is_empty() {
            s.push_str(&format!(" ({})", self.zone));
        }
        s
    }
}
