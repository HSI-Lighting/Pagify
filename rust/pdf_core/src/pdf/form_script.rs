//! The number, date and total rules a form field carries, without running JavaScript.
//!
//! Such a rule is one call of a function every PDF program knows by name, `AFNumber_Format`
//! and its kin. Those are read and done here. Anything else is a program, which Pagify does not run.

use serde::{Deserialize, Serialize};

/// How a field shows what it holds, and what may be typed in it.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub enum Format {
    #[default]
    Plain,
    Number(Number),
    /// The pattern, as `dd/mm/yyyy`.
    Date(String),
    Time,
    /// A zip code, a longer one, a telephone number, a social security number.
    Special(u8),
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Number {
    pub decimals: usize,
    /// 0: 1,234.56  1: 1234.56  2: 1.234,56  3: 1234,56  4: 1'234.56
    pub marks: u8,
    /// Below nothing in brackets, not with a minus.
    pub brackets: bool,
    pub currency: String,
    pub currency_first: bool,
    pub percent: bool,
}

/// How a field is worked out from others.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Total {
    Of(Sum, Vec<String>),
    /// By a program of the form's own.
    Program,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Sum {
    Sum,
    Product,
    Average,
    Least,
    Most,
}

/// The arguments of the first call of `name` in a script, unquoted.
fn call(script: &str, name: &str) -> Option<Vec<String>> {
    let after = script[script.find(name)? + name.len()..].trim_start().strip_prefix('(')?;
    let (mut args, mut now, mut quote, mut deep) = (Vec::new(), String::new(), None, 0usize);
    let mut chars = after.chars();
    while let Some(c) = chars.next() {
        match (c, quote) {
            ('\\', Some(_)) => match chars.next()? {
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    now.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                c => now.push(c),
            },
            (c, Some(q)) if c == q => quote = None,
            (c, Some(_)) => now.push(c),
            ('"' | '\'', None) => quote = Some(c),
            ('(' | '[', None) => {
                deep += 1;
                // `new Array("a", "b")` is its members, one after the other.
                now.clear();
            }
            (')' | ']', None) if deep > 0 => deep -= 1,
            (')', None) => {
                args.push(now);
                return Some(args);
            }
            (',', None) => args.push(std::mem::take(&mut now)),
            (c, None) if c.is_whitespace() => {}
            (c, None) => now.push(c),
        }
    }
    None
}

impl Format {
    pub fn of(script: &str) -> Format {
        let int = |a: &[String], n: usize| a.get(n).and_then(|a| a.parse::<u8>().ok()).unwrap_or(0);
        if let Some(a) = call(script, "AFNumber_Format") {
            return Format::Number(Number {
                decimals: int(&a, 0).min(12).into(),
                marks: int(&a, 1),
                brackets: int(&a, 2) >= 2,
                currency: a.get(4).cloned().unwrap_or_default(),
                currency_first: a.get(5).is_some_and(|a| a == "true"),
                percent: false,
            });
        }
        if let Some(a) = call(script, "AFPercent_Format") {
            return Format::Number(Number { decimals: int(&a, 0).min(12).into(), marks: int(&a, 1), percent: true, ..Number::default() });
        }
        if let Some(a) = call(script, "AFDate_FormatEx") {
            return Format::Date(a.first().cloned().unwrap_or_default());
        }
        if let Some(a) = call(script, "AFDate_Format") {
            const OLD: [&str; 14] = [
                "m/d", "m/d/yy", "mm/dd/yy", "mm/yy", "d-mmm", "d-mmm-yy", "dd-mmm-yy", "yy-mm-dd", "mmm-yy", "mmmm-yy",
                "mmm d, yyyy", "mmmm d, yyyy", "m/d/yy h:MM tt", "m/d/yy HH:MM",
            ];
            return Format::Date(OLD.get(int(&a, 0) as usize).unwrap_or(&"").to_string());
        }
        if script.contains("AFTime_Format") {
            return Format::Time;
        }
        match call(script, "AFSpecial_Format") {
            Some(a) => Format::Special(int(&a, 0)),
            None => Format::Plain,
        }
    }

    /// What the field holds once `typed` is put in it, or why it cannot be.
    pub fn accept(&self, typed: &str) -> Result<String, String> {
        let typed = typed.trim();
        if typed.is_empty() {
            return Ok(String::new());
        }
        match self {
            Format::Plain | Format::Time => Ok(typed.to_owned()),
            Format::Number(n) => n.read(typed).map(plain).ok_or_else(|| "this field takes a number.".into()),
            // A date with the time in it is kept as typed.
            Format::Date(p) if p.contains(['h', 'H', 'M', 's']) || p.is_empty() => Ok(typed.to_owned()),
            Format::Date(p) => Date::read(typed, p).map(|d| d.shown(p)).ok_or_else(|| format!("this field takes a date, as {p}.")),
            Format::Special(kind) => {
                let digits: String = typed.chars().filter(char::is_ascii_digit).collect();
                let odd = typed.chars().any(|c| c.is_alphabetic());
                match (kind, digits.len()) {
                    _ if odd => Err("this field takes digits.".into()),
                    (0, 5) => Ok(digits),
                    (1, 9) => Ok(format!("{}-{}", &digits[..5], &digits[5..])),
                    (2, 7) => Ok(format!("{}-{}", &digits[..3], &digits[3..])),
                    (2, 10) => Ok(format!("({}) {}-{}", &digits[..3], &digits[3..6], &digits[6..])),
                    (3, 9) => Ok(format!("{}-{}-{}", &digits[..3], &digits[3..5], &digits[5..])),
                    (0, _) => Err("this field takes 5 digits.".into()),
                    (2, _) => Err("this field takes a telephone number of 7 or 10 digits.".into()),
                    _ => Err("this field takes 9 digits.".into()),
                }
            }
        }
    }

    /// What the page shows for what the field holds.
    /// The year, month and day that a date field holds.
    pub fn day(&self, held: &str) -> Option<(i64, usize, i64)> {
        let Format::Date(pattern) = self else { return None };
        Date::read(held, pattern).map(|d| (d.year, d.month, d.day))
    }

    pub fn shown(&self, held: &str) -> String {
        match self {
            Format::Number(n) => match held.trim().parse::<f64>() {
                Ok(v) if v.is_finite() => n.shown(v),
                _ => held.to_owned(),
            },
            _ => held.to_owned(),
        }
    }
}

impl Number {
    fn read(&self, typed: &str) -> Option<f64> {
        let mut t: String = typed.replace(self.currency.trim(), "");
        t.retain(|c| !c.is_whitespace() && c != '%');
        let bracketed = t.starts_with('(') && t.ends_with(')');
        let mut t = t.trim_matches(['(', ')']).to_owned();
        if matches!(self.marks, 2 | 3) {
            // As the field shows it, or as a computer writes it, which says 1234.5 for one thing only.
            if t.contains(',') || t.matches('.').count() > 1 || t.rsplit_once('.').is_some_and(|(_, d)| d.len() == 3) {
                t = t.replace('.', "").replace(',', ".");
            }
        } else {
            t = t.replace([',', '\''], "");
        }
        if !t.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+')) {
            return None;
        }
        let v: f64 = t.parse().ok()?;
        Some(if bracketed { -v } else { v })
    }

    fn shown(&self, value: f64) -> String {
        let value = if self.percent { value * 100.0 } else { value };
        // Halves go up, as in every other program: 2.675 is held as a little less than it.
        let power = 10f64.powi(self.decimals as i32);
        let near = (value.abs() * power * (1.0 + 1e-14)).round() / power;
        let digits = format!("{near:.*}", self.decimals);
        let (whole, rest) = digits.split_once('.').unwrap_or((&digits, ""));
        let (between, point) = match self.marks {
            0 => (",", "."),
            2 => (".", ","),
            3 => ("", ","),
            4 => ("'", "."),
            _ => ("", "."),
        };
        let mut out = String::new();
        for (n, c) in whole.chars().enumerate() {
            if n > 0 && (whole.len() - n) % 3 == 0 {
                out.push_str(between);
            }
            out.push(c);
        }
        if !rest.is_empty() {
            out.push_str(point);
            out.push_str(rest);
        }
        out = if self.currency_first { format!("{}{out}", self.currency) } else { format!("{out}{}", self.currency) };
        if self.percent {
            out.push('%');
        }
        match value < 0.0 && near > 0.0 {
            true if self.brackets => format!("({out})"),
            true => format!("-{out}"),
            false => out,
        }
    }
}

/// A number as a field holds it.
pub fn plain(value: f64) -> String {
    let value = (value * 1e9).round() / 1e9;
    if value == 0.0 { "0".into() } else { value.to_string() }
}

pub const MONTHS: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

struct Date {
    year: i64,
    month: usize,
    day: i64,
}

fn days_in(year: i64, month: usize) -> i64 {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    match month {
        2 => 28 + i64::from(leap),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The day of the week a month starts on, 0 for Sunday, and how many days it has.
pub fn month(year: i64, month: usize) -> (usize, i64) {
    (Date { year, month, day: 1 }.weekday(), days_in(year, month))
}

/// A pattern in its parts: `dd`, `/`, `mm` and so on.
fn parts(pattern: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in pattern.chars() {
        match out.last_mut() {
            Some(last) if matches!(c, 'd' | 'm' | 'y') && last.starts_with(c) => last.push(c),
            _ => out.push(c.into()),
        }
    }
    out
}

impl Date {
    fn read(typed: &str, pattern: &str) -> Option<Date> {
        let mut words: Vec<String> = Vec::new();
        for c in typed.chars() {
            let kind = |c: char| if c.is_ascii_digit() { 1 } else if c.is_alphabetic() { 2 } else { 0 };
            match words.last_mut() {
                Some(w) if w.chars().last().is_some_and(|l| kind(l) == kind(c)) => w.push(c),
                _ => words.push(c.into()),
            }
        }
        words.retain(|w| w.chars().all(char::is_alphanumeric));
        let named = |w: &str| {
            let w = w.to_lowercase();
            (w.len() >= 3).then(|| MONTHS.iter().position(|m| m.to_lowercase().starts_with(&w)).map(|m| m + 1)).flatten()
        };
        let month = words.iter().find_map(|w| named(w));
        let mut numbers: Vec<&String> = words.iter().filter(|w| w.starts_with(|c: char| c.is_ascii_digit())).collect();
        if words.len() != numbers.len() + usize::from(month.is_some()) {
            // A day's name says nothing more; any other word says it is no date.
            let days = |w: &&String| w.len() >= 3 && DAYS.iter().any(|d| d.to_lowercase().starts_with(&w.to_lowercase()));
            if words.iter().filter(days).count() + numbers.len() + usize::from(month.is_some()) != words.len() {
                return None;
            }
        }
        let mut order: Vec<char> = parts(pattern).iter().filter(|p| !p.starts_with("ddd")).filter_map(|p| p.chars().next()).filter(|c| "dmy".contains(*c)).collect();
        order.dedup();
        if month.is_some() {
            order.retain(|c| *c != 'm');
        }
        // The year in front is the year in front, whatever the pattern says.
        if numbers.first().is_some_and(|n| n.len() == 4) && numbers.len() == 3 && order.first() != Some(&'y') {
            numbers.rotate_left(1);
            numbers.swap(0, if order.first() == Some(&'m') { 0 } else { 1 });
        }
        if numbers.len() != order.len() {
            return None;
        }
        let mut date = Date { year: 2000, month: month.unwrap_or(1), day: 1 };
        for (n, part) in numbers.iter().zip(order) {
            let value: i64 = n.parse().ok()?;
            match part {
                'd' => date.day = value,
                'm' => date.month = usize::try_from(value).ok()?,
                _ if n.len() <= 2 => date.year = value + if value < 50 { 2000 } else { 1900 },
                _ => date.year = value,
            }
        }
        if !(1..=12).contains(&date.month) {
            return None;
        }
        ((1..=days_in(date.year, date.month)).contains(&date.day) && (0..=9999).contains(&date.year)).then_some(date)
    }

    /// 0 for Sunday.
    fn weekday(&self) -> usize {
        let (m, y) = if self.month < 3 { (self.month as i64 + 12, self.year - 1) } else { (self.month as i64, self.year) };
        ((self.day + 13 * (m + 1) / 5 + y + y / 4 - y / 100 + y / 400 + 6).rem_euclid(7)) as usize
    }

    fn shown(&self, pattern: &str) -> String {
        let (month, day) = (MONTHS[self.month - 1], DAYS[self.weekday()]);
        parts(pattern)
            .iter()
            .map(|p| match p.as_str() {
                "d" => self.day.to_string(),
                "dd" => format!("{:02}", self.day),
                "ddd" => day[..3].into(),
                "dddd" => day.into(),
                "m" => self.month.to_string(),
                "mm" => format!("{:02}", self.month),
                "mmm" => month[..3].into(),
                "mmmm" => month.into(),
                "yy" => format!("{:02}", self.year % 100),
                "yyyy" => format!("{:04}", self.year),
                other => other.into(),
            })
            .collect()
    }
}

impl Total {
    pub fn of(script: &str) -> Option<Total> {
        if script.trim().is_empty() {
            return None;
        }
        let known = call(script, "AFSimple_Calculate").and_then(|mut a| {
            let sum = match a.first()?.as_str() {
                "SUM" => Sum::Sum,
                "PRD" => Sum::Product,
                "AVG" => Sum::Average,
                "MIN" => Sum::Least,
                "MAX" => Sum::Most,
                _ => return None,
            };
            a.remove(0);
            let names = a.iter().flat_map(|a| a.split(',')).map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
            Some(Total::Of(sum, names.collect()))
        });
        Some(known.unwrap_or(Total::Program))
    }
}

impl Sum {
    pub fn of(self, values: &[f64]) -> f64 {
        let all = values.iter();
        let v = match self {
            Sum::Sum => all.sum(),
            Sum::Product => all.product(),
            Sum::Average => all.sum::<f64>() / values.len().max(1) as f64,
            Sum::Least => all.copied().reduce(f64::min).unwrap_or(0.0),
            Sum::Most => all.copied().reduce(f64::max).unwrap_or(0.0),
        };
        if values.is_empty() || !v.is_finite() { 0.0 } else { v }
    }
}

/// The least and the most that `AFRange_Validate` allows.
pub(super) fn bounds(script: &str) -> (Option<f64>, Option<f64>) {
    let Some(a) = call(script, "AFRange_Validate") else { return (None, None) };
    let bound = |on: usize| (a.get(on)? == "true").then(|| a.get(on + 1)?.parse::<f64>().ok()).flatten();
    (bound(0), bound(2))
}

/// Words as an argument of a script, which [`call`] reads back.
pub(super) fn call_of(words: &str) -> String {
    let mut out = String::from("\"");
    for c in words.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            ' '..='~' => out.push(c),
            c => c.encode_utf16(&mut [0; 2]).iter().for_each(|u| out += &format!("\\u{u:04X}")),
        }
    }
    out + "\""
}

/// `AFRange_Validate`: what is wrong with a number out of bounds.
pub fn out_of_range(script: &str, held: &str) -> Option<String> {
    let (low, high) = bounds(script);
    let value: f64 = held.trim().parse().ok()?;
    let bad = low.is_some_and(|l| value < l) || high.is_some_and(|h| value > h);
    bad.then(|| match (low, high) {
        (Some(l), Some(h)) => format!("this field takes a number from {} to {}.", plain(l), plain(h)),
        (Some(l), _) => format!("this field takes {} or more.", plain(l)),
        (_, h) => format!("this field takes {} or less.", plain(h.unwrap_or(0.0))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_taken_as_typed_and_shown_as_the_form_says() {
        let money = Format::of("AFNumber_Format(2, 0, 2, 0, \"$\", true);");
        for (typed, held, shown) in [("1234.5", "1234.5", "$1,234.50"), ("$ 1,234,567.891", "1234567.891", "$1,234,567.89"), ("-3", "-3", "($3.00)"), ("(3)", "-3", "($3.00)"), ("2.675", "2.675", "$2.68")] {
            assert_eq!(money.accept(typed).as_deref(), Ok(held));
            assert_eq!(money.shown(held), shown);
        }
        assert!(money.accept("ten").is_err() && money.accept("1e5").is_err());
        assert_eq!((money.accept(" "), money.shown("")), (Ok(String::new()), String::new()));
        let euro = Format::of(r#"AFNumber_Format(2, 2, 0, 0, " \u20ac", false);"#);
        for (typed, held) in [("1.234,5", "1234.5"), ("1234.5", "1234.5"), ("1.234", "1234"), ("0,5", "0.5")] {
            assert_eq!(euro.accept(typed).as_deref(), Ok(held));
        }
        assert_eq!(euro.shown("1234.5"), "1.234,50 \u{20ac}");
        assert_eq!(Format::of("AFPercent_Format(1, 1);").shown("0.256"), "25.6%");
        assert_eq!(Format::of("AFNumber_Format(0,0,0,0,'',true)").shown("-0.2"), "0");
    }

    #[test]
    fn dates_are_read_in_the_forms_own_order() {
        let day = Format::of("AFDate_FormatEx(\"dd/mm/yyyy\");");
        for typed in ["23/12/2026", "23.12.26", "2026-12-23", "23 dec 2026", "Wed 23 December 2026"] {
            assert_eq!(day.accept(typed).as_deref(), Ok("23/12/2026"), "{typed}");
        }
        for typed in ["12/23/2026", "29/2/2026", "soon", "23/12", "1/2/3/4", "23 dec lamp 2026"] {
            assert!(day.accept(typed).is_err(), "{typed}");
        }
        assert_eq!(Format::of("AFDate_FormatEx(\"dddd, mmmm d, yyyy\")").accept("12/23/2026").as_deref(), Ok("Wednesday, December 23, 2026"));
        assert_eq!(Format::of("AFDate_Format(1)").accept("2026-12-23").as_deref(), Ok("12/23/26"));
        assert_eq!(Format::of("AFDate_FormatEx(\"m/d/yy\")").accept("29 feb 2028").as_deref(), Ok("2/29/28"));
    }

    #[test]
    fn totals_ranges_and_telephones() {
        let names = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(Total::of(r#"AFSimple_Calculate("SUM", new Array ("a.1", "b, c"));"#), Some(Total::Of(Sum::Sum, names(&["a.1", "b", "c"]))));
        assert_eq!(Total::of(r#"AFSimple_Calculate("MAX", "a, b");"#), Some(Total::Of(Sum::Most, names(&["a", "b"]))));
        assert_eq!(Total::of("event.value = 3;"), Some(Total::Program));
        assert_eq!(Total::of(" "), None);
        assert_eq!((Sum::Average.of(&[1.0, 2.0]), Sum::Least.of(&[3.0, 2.0]), Sum::Sum.of(&[])), (1.5, 2.0, 0.0));
        let range = "AFRange_Validate(true, 1, true, 10);";
        assert!(out_of_range(range, "10").is_none() && out_of_range(range, "11").is_some() && out_of_range(range, "0").is_some());
        let phone = Format::of("AFSpecial_Format(2);");
        assert_eq!(phone.accept("415 555 0100").as_deref(), Ok("(415) 555-0100"));
        assert!(phone.accept("12").is_err());
    }
}
