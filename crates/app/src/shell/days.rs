//! Days in words: "Today", "Yesterday", "24 December".

use std::time::SystemTime;

use crate::platform::{Day, Local};

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// The heading of what happened on `day`.
pub fn heading(day: Day, today: Day) -> String {
    match today.number() - day.number() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ => date(day, today),
    }
}

/// "today at 14:05", "yesterday at 9:30" or "on 24 December".
pub fn moment(time: SystemTime) -> String {
    let (then, today) = (Local::of(time), Local::now().day);
    let clock = format!("{}:{:02}", then.hour, then.minute);
    match today.number() - then.day.number() {
        0 => format!("today at {clock}"),
        1 => format!("yesterday at {clock}"),
        _ => format!("on {}", date(then.day, today)),
    }
}

fn date(day: Day, today: Day) -> String {
    let month = MONTHS[(day.month as usize - 1) % MONTHS.len()];
    if day.year == today.year {
        format!("{} {month}", day.date)
    } else {
        format!("{} {month} {}", day.date, day.year)
    }
}
