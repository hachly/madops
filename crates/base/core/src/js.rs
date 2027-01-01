// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde_json::Value;

pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

pub fn truthy_at(value: Option<&Value>) -> bool {
    value.is_some_and(truthy)
}

pub fn date_parse(text: &str) -> Option<i64> {
    date_read(text).map(|(at, _)| at)
}

pub fn date_read(text: &str) -> Option<(i64, bool)> {
    let out = date::parse(text)?;
    let day = date::make_day(out.year, out.month, out.day)?;
    let time = date::make_time(out.hour, out.minute, out.second, out.millisecond);
    let mut at = day * date::MS_PER_DAY + time;
    if let Some(offset) = out.utc_offset {
        at -= offset * 1000.0;
    }
    if !at.is_finite() || at.abs() > date::MAX_TIME_MS {
        return None;
    }
    Some((at.trunc() as i64, out.utc_offset.is_some()))
}

mod date {
    const NONE: i32 = i32::MAX;
    const MAX_SIGNIFICANT_DIGITS: usize = 9;
    const SMI_MAX: u32 = i32::MAX as u32;
    pub const MS_PER_DAY: f64 = 86_400_000.0;
    pub const MAX_TIME_MS: f64 = 8.64e15;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Kind {
        Invalid,
        MonthName,
        TimeZoneName,
        TimeSeparator,
        AmPm,
    }

    #[derive(Clone, Copy)]
    enum Token {
        Invalid,
        Unknown,
        WhiteSpace,
        Number(i32, usize),
        Symbol(u32),
        End,
        Keyword(Kind, i32, usize),
    }

    impl Token {
        fn is_invalid(self) -> bool {
            matches!(self, Self::Invalid)
        }
        fn is_number(self) -> bool {
            matches!(self, Self::Number(..))
        }
        fn number(self) -> i32 {
            match self {
                Self::Number(n, _) => n,
                _ => 0,
            }
        }
        fn length(self) -> usize {
            match self {
                Self::Number(_, length) | Self::Keyword(_, _, length) => length,
                _ => 0,
            }
        }
        fn is_symbol(self, symbol: char) -> bool {
            matches!(self, Self::Symbol(c) if c == symbol as u32)
        }
        fn is_white_space(self) -> bool {
            matches!(self, Self::WhiteSpace)
        }
        fn is_end(self) -> bool {
            matches!(self, Self::End)
        }
        fn is_keyword(self) -> bool {
            matches!(self, Self::Keyword(..))
        }
        fn is_keyword_type(self, kind: Kind) -> bool {
            matches!(self, Self::Keyword(k, _, _) if k == kind)
        }
        fn is_keyword_z(self) -> bool {
            matches!(self, Self::Keyword(Kind::TimeZoneName, 0, 1))
        }
        fn is_fixed_length_number(self, length: usize) -> bool {
            matches!(self, Self::Number(_, l) if l == length)
        }
        fn is_ascii_sign(self) -> bool {
            self.is_symbol('+') || self.is_symbol('-')
        }
        fn ascii_sign(self) -> i32 {
            match self {
                Self::Symbol(c) => 44 - c as i32,
                _ => 0,
            }
        }
    }

    fn is_white_space(c: u32) -> bool {
        matches!(c, 0x09 | 0x0B | 0x0C | 0x20 | 0xA0 | 0x1680 | 0x2000..=0x200A | 0x202F | 0x205F | 0x3000 | 0xFEFF)
    }

    fn is_line_terminator(c: u32) -> bool {
        matches!(c, 0x0A | 0x0D | 0x2028 | 0x2029)
    }

    struct Reader {
        units: Vec<u16>,
        index: usize,
        ch: u32,
    }

    impl Reader {
        fn new(text: &str) -> Self {
            let mut reader = Self { units: text.encode_utf16().collect(), index: 0, ch: 0 };
            reader.next();
            reader
        }

        fn next(&mut self) {
            self.ch = self.units.get(self.index).map_or(0, |unit| u32::from(*unit));
            self.index += 1;
        }

        fn read_unsigned_numeral(&mut self) -> i32 {
            let mut n: i32 = 0;
            let mut i = 0;
            while self.ch == u32::from(b'0') {
                self.next();
            }
            while self.is_digit() {
                if i < MAX_SIGNIFICANT_DIGITS {
                    n = n * 10 + (self.ch - u32::from(b'0')) as i32;
                }
                i += 1;
                self.next();
            }
            n
        }

        fn read_word(&mut self, prefix: &mut [u32; 3]) -> usize {
            let mut length = 0;
            while self.is_alpha_or_above() && !is_white_space(self.ch) {
                if length < prefix.len() {
                    prefix[length] = self.ch | 0x20;
                }
                self.next();
                length += 1;
            }
            length
        }

        fn skip(&mut self, c: char) -> bool {
            if self.ch == c as u32 {
                self.next();
                return true;
            }
            false
        }

        fn skip_white_space(&mut self) -> bool {
            if is_white_space(self.ch) || is_line_terminator(self.ch) {
                self.next();
                return true;
            }
            false
        }

        fn skip_parentheses(&mut self) -> bool {
            if self.ch != u32::from(b'(') {
                return false;
            }
            let mut balance = 0;
            loop {
                if self.ch == u32::from(b')') {
                    balance -= 1;
                } else if self.ch == u32::from(b'(') {
                    balance += 1;
                }
                self.next();
                if !(balance > 0 && self.ch != 0) {
                    break;
                }
            }
            true
        }

        fn is_end(&self) -> bool {
            self.ch == 0
        }

        fn is_digit(&self) -> bool {
            (u32::from(b'0')..=u32::from(b'9')).contains(&self.ch)
        }

        fn is_alpha_or_above(&self) -> bool {
            self.ch >= u32::from(b'A')
        }
    }

    const KEYWORDS: [([u8; 3], Kind, i32); 27] = [
        (*b"jan", Kind::MonthName, 1),
        (*b"feb", Kind::MonthName, 2),
        (*b"mar", Kind::MonthName, 3),
        (*b"apr", Kind::MonthName, 4),
        (*b"may", Kind::MonthName, 5),
        (*b"jun", Kind::MonthName, 6),
        (*b"jul", Kind::MonthName, 7),
        (*b"aug", Kind::MonthName, 8),
        (*b"sep", Kind::MonthName, 9),
        (*b"oct", Kind::MonthName, 10),
        (*b"nov", Kind::MonthName, 11),
        (*b"dec", Kind::MonthName, 12),
        (*b"am\0", Kind::AmPm, 0),
        (*b"pm\0", Kind::AmPm, 12),
        (*b"ut\0", Kind::TimeZoneName, 0),
        (*b"utc", Kind::TimeZoneName, 0),
        (*b"z\0\0", Kind::TimeZoneName, 0),
        (*b"gmt", Kind::TimeZoneName, 0),
        (*b"cdt", Kind::TimeZoneName, -5),
        (*b"cst", Kind::TimeZoneName, -6),
        (*b"edt", Kind::TimeZoneName, -4),
        (*b"est", Kind::TimeZoneName, -5),
        (*b"mdt", Kind::TimeZoneName, -6),
        (*b"mst", Kind::TimeZoneName, -7),
        (*b"pdt", Kind::TimeZoneName, -7),
        (*b"pst", Kind::TimeZoneName, -8),
        (*b"t\0\0", Kind::TimeSeparator, 0),
    ];

    fn keyword(prefix: &[u32; 3], length: usize) -> (Kind, i32) {
        for (word, kind, value) in KEYWORDS {
            if word.iter().zip(prefix).all(|(w, p)| u32::from(*w) == *p) && (length <= 3 || kind == Kind::MonthName) {
                return (kind, value);
            }
        }
        (Kind::Invalid, 0)
    }

    struct Scanner {
        reader: Reader,
        next: Token,
    }

    impl Scanner {
        fn new(text: &str) -> Self {
            let mut reader = Reader::new(text);
            let next = scan(&mut reader);
            Self { reader, next }
        }

        fn next(&mut self) -> Token {
            let result = self.next;
            self.next = scan(&mut self.reader);
            result
        }

        fn peek(&self) -> Token {
            self.next
        }

        fn skip_symbol(&mut self, symbol: char) -> bool {
            if self.next.is_symbol(symbol) {
                self.next = scan(&mut self.reader);
                return true;
            }
            false
        }
    }

    fn scan(reader: &mut Reader) -> Token {
        let before = reader.index;
        if reader.is_end() {
            return Token::End;
        }
        if reader.is_digit() {
            let n = reader.read_unsigned_numeral();
            return Token::Number(n, reader.index - before);
        }
        for symbol in [':', '-', '+', '.', ')'] {
            if reader.skip(symbol) {
                return Token::Symbol(symbol as u32);
            }
        }
        if reader.is_alpha_or_above() && !is_white_space(reader.ch) {
            let mut prefix = [0u32; 3];
            let length = reader.read_word(&mut prefix);
            let (kind, value) = keyword(&prefix, length);
            return Token::Keyword(kind, value, length);
        }
        if reader.skip_white_space() {
            return Token::WhiteSpace;
        }
        if reader.skip_parentheses() {
            return Token::Unknown;
        }
        reader.next();
        Token::Unknown
    }

    fn between(x: i32, low: i32, high: i32) -> bool {
        low <= x && x <= high
    }

    fn is_month(x: i32) -> bool {
        between(x, 1, 12)
    }

    fn is_day(x: i32) -> bool {
        between(x, 1, 31)
    }

    fn is_hour(x: i32) -> bool {
        between(x, 0, 23)
    }

    fn is_minute(x: i32) -> bool {
        between(x, 0, 59)
    }

    fn is_second(x: i32) -> bool {
        between(x, 0, 59)
    }

    fn is_hour12(x: i32) -> bool {
        between(x, 0, 12)
    }

    fn is_millisecond(x: i32) -> bool {
        between(x, 0, 999)
    }

    pub struct Parsed {
        pub year: f64,
        pub month: f64,
        pub day: f64,
        pub hour: f64,
        pub minute: f64,
        pub second: f64,
        pub millisecond: f64,
        pub utc_offset: Option<f64>,
    }

    struct Day {
        comp: [i32; 3],
        index: usize,
        named_month: i32,
        iso: bool,
    }

    impl Day {
        fn is_empty(&self) -> bool {
            self.index == 0
        }

        fn add(&mut self, n: i32) -> bool {
            if self.index < 3 {
                self.comp[self.index] = n;
                self.index += 1;
                return true;
            }
            false
        }

        fn write(&mut self, out: &mut Parsed) -> bool {
            if self.index < 1 {
                return false;
            }
            while self.index < 3 {
                self.comp[self.index] = 1;
                self.index += 1;
            }
            let mut year = 0;
            let month;
            let day;
            if self.named_month == NONE {
                if self.iso || (self.index == 3 && !is_day(self.comp[0])) {
                    year = self.comp[0];
                    month = self.comp[1];
                    day = self.comp[2];
                } else {
                    month = self.comp[0];
                    day = self.comp[1];
                    if self.index == 3 {
                        year = self.comp[2];
                    }
                }
            } else {
                month = self.named_month;
                if self.index == 1 {
                    day = self.comp[0];
                } else if !is_day(self.comp[0]) {
                    year = self.comp[0];
                    day = self.comp[1];
                } else {
                    day = self.comp[0];
                    year = self.comp[1];
                }
            }
            if !self.iso {
                if between(year, 0, 49) {
                    year += 2000;
                } else if between(year, 50, 99) {
                    year += 1900;
                }
            }
            if !is_month(month) || !is_day(day) {
                return false;
            }
            out.year = f64::from(year);
            out.month = f64::from(month - 1);
            out.day = f64::from(day);
            true
        }
    }

    struct Time {
        comp: [i32; 4],
        index: usize,
        hour_offset: i32,
    }

    impl Time {
        fn is_empty(&self) -> bool {
            self.index == 0
        }

        fn is_expecting(&self, n: i32) -> bool {
            (self.index == 1 && is_minute(n)) || (self.index == 2 && is_second(n)) || (self.index == 3 && is_millisecond(n))
        }

        fn add(&mut self, n: i32) -> bool {
            if self.index < 4 {
                self.comp[self.index] = n;
                self.index += 1;
                return true;
            }
            false
        }

        fn add_final(&mut self, n: i32) -> bool {
            if !self.add(n) {
                return false;
            }
            while self.index < 4 {
                self.comp[self.index] = 0;
                self.index += 1;
            }
            true
        }

        fn write(&mut self, out: &mut Parsed) -> bool {
            while self.index < 4 {
                self.comp[self.index] = 0;
                self.index += 1;
            }
            let [mut hour, minute, second, millisecond] = self.comp;
            if self.hour_offset != NONE {
                if !is_hour12(hour) {
                    return false;
                }
                hour %= 12;
                hour += self.hour_offset;
            }
            if (!is_hour(hour) || !is_minute(minute) || !is_second(second) || !is_millisecond(millisecond)) && (hour != 24 || minute != 0 || second != 0 || millisecond != 0) {
                return false;
            }
            out.hour = f64::from(hour);
            out.minute = f64::from(minute);
            out.second = f64::from(second);
            out.millisecond = f64::from(millisecond);
            true
        }
    }

    struct Zone {
        sign: i32,
        hour: i32,
        minute: i32,
    }

    impl Zone {
        fn set(&mut self, offset_in_hours: i32) {
            self.sign = if offset_in_hours < 0 { -1 } else { 1 };
            self.hour = offset_in_hours * self.sign;
            self.minute = 0;
        }

        fn set_sign(&mut self, sign: i32) {
            self.sign = if sign < 0 { -1 } else { 1 };
        }

        fn is_expecting(&self, n: i32) -> bool {
            self.hour != NONE && self.minute == NONE && is_minute(n)
        }

        fn is_utc(&self) -> bool {
            self.hour == 0 && self.minute == 0
        }

        fn is_empty(&self) -> bool {
            self.hour == NONE
        }

        fn write(&mut self, out: &mut Parsed) -> bool {
            if self.sign == NONE {
                out.utc_offset = None;
                return true;
            }
            if self.hour == NONE {
                self.hour = 0;
            }
            if self.minute == NONE {
                self.minute = 0;
            }
            let total = (self.hour as u32).wrapping_mul(3600).wrapping_add((self.minute as u32).wrapping_mul(60));
            if total > SMI_MAX {
                return false;
            }
            let total = total as i32;
            out.utc_offset = Some(f64::from(if self.sign < 0 { -total } else { total }));
            true
        }
    }

    fn read_milliseconds(token: Token) -> i32 {
        let mut number = token.number();
        let mut length = token.length();
        if length < 3 {
            if length == 1 {
                number *= 100;
            } else if length == 2 {
                number *= 10;
            }
        } else if length > 3 {
            if length > MAX_SIGNIFICANT_DIGITS {
                length = MAX_SIGNIFICANT_DIGITS;
            }
            let mut factor = 1;
            loop {
                factor *= 10;
                length -= 1;
                if length <= 3 {
                    break;
                }
            }
            number /= factor;
        }
        number
    }

    fn parse_iso(scanner: &mut Scanner, day: &mut Day, time: &mut Time, tz: &mut Zone) -> Token {
        if scanner.peek().is_ascii_sign() {
            let sign_token = scanner.next();
            if !scanner.peek().is_fixed_length_number(6) {
                return sign_token;
            }
            let sign = sign_token.ascii_sign();
            let year = scanner.next().number();
            if sign < 0 && year == 0 {
                return sign_token;
            }
            day.add(sign * year);
        } else if scanner.peek().is_fixed_length_number(4) {
            let year = scanner.next().number();
            day.add(year);
        } else {
            return scanner.next();
        }
        if scanner.skip_symbol('-') {
            if !scanner.peek().is_fixed_length_number(2) || !is_month(scanner.peek().number()) {
                return scanner.next();
            }
            let month = scanner.next().number();
            day.add(month);
            if scanner.skip_symbol('-') {
                if !scanner.peek().is_fixed_length_number(2) || !is_day(scanner.peek().number()) {
                    return scanner.next();
                }
                let date = scanner.next().number();
                day.add(date);
            }
        }
        if !scanner.peek().is_keyword_type(Kind::TimeSeparator) {
            if !scanner.peek().is_end() {
                return scanner.next();
            }
        } else {
            scanner.next();
            if !scanner.peek().is_fixed_length_number(2) || !between(scanner.peek().number(), 0, 24) {
                return Token::Invalid;
            }
            let hour_is_24 = scanner.peek().number() == 24;
            let hour = scanner.next().number();
            time.add(hour);
            if !scanner.skip_symbol(':') {
                return Token::Invalid;
            }
            if !scanner.peek().is_fixed_length_number(2) || !is_minute(scanner.peek().number()) || (hour_is_24 && scanner.peek().number() > 0) {
                return Token::Invalid;
            }
            let minute = scanner.next().number();
            time.add(minute);
            if scanner.skip_symbol(':') {
                if !scanner.peek().is_fixed_length_number(2) || !is_second(scanner.peek().number()) || (hour_is_24 && scanner.peek().number() > 0) {
                    return Token::Invalid;
                }
                let second = scanner.next().number();
                time.add(second);
                if scanner.skip_symbol('.') {
                    if !scanner.peek().is_number() || (hour_is_24 && scanner.peek().number() > 0) {
                        return Token::Invalid;
                    }
                    let millisecond = read_milliseconds(scanner.next());
                    time.add(millisecond);
                }
            }
            if scanner.peek().is_keyword_z() {
                scanner.next();
                tz.set(0);
            } else if scanner.peek().is_symbol('+') || scanner.peek().is_symbol('-') {
                let sign = if scanner.next().is_symbol('+') { 1 } else { -1 };
                tz.set_sign(sign);
                if scanner.peek().is_fixed_length_number(4) {
                    let hour_minute = scanner.next().number();
                    let (hour, minute) = (hour_minute / 100, hour_minute % 100);
                    if !is_hour(hour) || !is_minute(minute) {
                        return Token::Invalid;
                    }
                    tz.hour = hour;
                    tz.minute = minute;
                } else {
                    if !scanner.peek().is_fixed_length_number(2) || !is_hour(scanner.peek().number()) {
                        return Token::Invalid;
                    }
                    tz.hour = scanner.next().number();
                    if !scanner.skip_symbol(':') {
                        return Token::Invalid;
                    }
                    if !scanner.peek().is_fixed_length_number(2) || !is_minute(scanner.peek().number()) {
                        return Token::Invalid;
                    }
                    tz.minute = scanner.next().number();
                }
            }
            if !scanner.peek().is_end() {
                return Token::Invalid;
            }
        }
        if tz.is_empty() && time.is_empty() {
            tz.set(0);
        }
        day.iso = true;
        Token::End
    }

    pub fn parse(text: &str) -> Option<Parsed> {
        let mut scanner = Scanner::new(text);
        let mut day = Day { comp: [0; 3], index: 0, named_month: NONE, iso: false };
        let mut time = Time { comp: [0; 4], index: 0, hour_offset: NONE };
        let mut tz = Zone { sign: NONE, hour: NONE, minute: NONE };
        let unhandled = parse_iso(&mut scanner, &mut day, &mut time, &mut tz);
        if unhandled.is_invalid() {
            return None;
        }
        let mut has_read_number = !day.is_empty();
        let mut token = unhandled;
        while !token.is_end() {
            if token.is_number() {
                has_read_number = true;
                let n = token.number();
                if scanner.skip_symbol(':') {
                    if scanner.skip_symbol(':') {
                        if !time.is_empty() {
                            return None;
                        }
                        time.add(n);
                        time.add(0);
                    } else {
                        if !time.add(n) {
                            return None;
                        }
                        if scanner.peek().is_symbol('.') {
                            scanner.next();
                        }
                    }
                } else if scanner.skip_symbol('.') && time.is_expecting(n) {
                    time.add(n);
                    if !scanner.peek().is_number() {
                        return None;
                    }
                    let ms = read_milliseconds(scanner.next());
                    if ms < 0 {
                        return None;
                    }
                    time.add_final(ms);
                } else if tz.is_expecting(n) {
                    tz.minute = n;
                } else if time.is_expecting(n) {
                    time.add_final(n);
                    let peek = scanner.peek();
                    if !peek.is_end() && !peek.is_white_space() && !peek.is_keyword_z() && !peek.is_ascii_sign() {
                        return None;
                    }
                } else {
                    if !day.add(n) {
                        return None;
                    }
                    scanner.skip_symbol('-');
                }
            } else if token.is_keyword() {
                let Token::Keyword(kind, value, _) = token else { return None };
                if kind == Kind::AmPm && !time.is_empty() {
                    time.hour_offset = value;
                } else if kind == Kind::MonthName {
                    day.named_month = value;
                    scanner.skip_symbol('-');
                } else if kind == Kind::TimeZoneName && has_read_number {
                    tz.set(value);
                } else {
                    if has_read_number {
                        return None;
                    }
                    if scanner.peek().is_number() {
                        return None;
                    }
                }
            } else if token.is_ascii_sign() && (tz.is_utc() || !time.is_empty()) {
                tz.set_sign(token.ascii_sign());
                let mut n = 0;
                let mut length = 0;
                if scanner.peek().is_number() {
                    let next = scanner.next();
                    length = next.length();
                    n = next.number();
                }
                has_read_number = true;
                if scanner.peek().is_symbol(':') {
                    tz.hour = n;
                    tz.minute = NONE;
                } else if length == 2 || length == 1 {
                    tz.hour = n;
                    tz.minute = 0;
                } else if length == 4 || length == 3 {
                    tz.hour = n / 100;
                    tz.minute = n % 100;
                } else {
                    return None;
                }
            } else if (token.is_ascii_sign() || token.is_symbol(')')) && has_read_number {
                return None;
            }
            token = scanner.next();
        }
        let mut out = Parsed { year: 0.0, month: 0.0, day: 0.0, hour: 0.0, minute: 0.0, second: 0.0, millisecond: 0.0, utc_offset: None };
        if day.write(&mut out) && time.write(&mut out) && tz.write(&mut out) { Some(out) } else { None }
    }

    pub fn make_day(year: f64, month: f64, date: f64) -> Option<f64> {
        if !((-1_000_000.0..=1_000_000.0).contains(&year) && (-10_000_000.0..=10_000_000.0).contains(&month) && date.is_finite()) {
            return None;
        }
        let mut y = year as i64;
        let mut m = month as i64;
        y += m / 12;
        m %= 12;
        if m < 0 {
            m += 12;
            y -= 1;
        }
        const YEAR_DELTA: i64 = 399_999;
        let days_to = |y: i64| 365 * (y + YEAR_DELTA) + (y + YEAR_DELTA) / 4 - (y + YEAR_DELTA) / 100 + (y + YEAR_DELTA) / 400;
        let mut day_from_year = days_to(y) - days_to(1970);
        let leap = !((y % 4 != 0) || (y % 100 == 0 && y % 400 != 0));
        const COMMON: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
        const LEAP: [i64; 12] = [0, 31, 60, 91, 121, 152, 182, 213, 244, 274, 305, 335];
        day_from_year += if leap { LEAP[m as usize] } else { COMMON[m as usize] };
        Some((day_from_year - 1) as f64 + date.trunc())
    }

    pub fn make_time(hour: f64, minute: f64, second: f64, millisecond: f64) -> f64 {
        hour.trunc() * 3_600_000.0 + minute.trunc() * 60_000.0 + second.trunc() * 1000.0 + millisecond.trunc()
    }
}

pub fn encode_uri_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn node_base64(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut bits = 0u16;
    let mut available = 0;
    for byte in text.encode_utf16().map(|unit| unit as u8) {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        bits = (bits << 6) | u16::from(value);
        available += 6;
        if available >= 8 {
            available -= 8;
            out.push((bits >> available) as u8);
        }
    }
    out
}

pub fn js_keys(map: &serde_json::Map<String, Value>) -> Vec<&String> {
    let index = |key: &str| -> Option<u32> {
        if key.is_empty() || (key.len() > 1 && key.starts_with('0')) || !key.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        key.parse::<u32>().ok().filter(|n| *n != u32::MAX)
    };
    let mut indexed: Vec<(u32, &String)> = map.keys().filter_map(|k| index(k).map(|n| (n, k))).collect();
    indexed.sort_by_key(|(n, _)| *n);
    indexed.into_iter().map(|(_, k)| k).chain(map.keys().filter(|k| index(k).is_none())).collect()
}

pub fn parse_int(text: &str, radix: i32) -> f64 {
    let text = madops_base_schema::js_trim(text);
    let negative = text.starts_with('-');
    let text = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (radix, text) = match radix {
        0 | 16 if text.starts_with("0x") || text.starts_with("0X") => (16, &text[2..]),
        0 => (10, text),
        2..=36 => (radix as u32, text),
        _ => return f64::NAN,
    };
    let end = text.bytes().take_while(|b| (*b as char).is_digit(radix)).count();
    if end == 0 {
        return f64::NAN;
    }
    let digits = &text[..end];
    let value = if radix == 10 {
        digits.parse::<f64>().unwrap_or(f64::NAN)
    } else if radix.is_power_of_two() {
        let mut prefix = 0u64;
        let mut excess = 0;
        for digit in digits.chars().filter_map(|c| c.to_digit(radix)) {
            if prefix < 1 << 54 {
                prefix = prefix * u64::from(radix) + u64::from(digit);
            } else {
                prefix |= u64::from(digit != 0);
                excess += radix.trailing_zeros() as i32;
                if excess >= 1024 {
                    return if negative { f64::NEG_INFINITY } else { f64::INFINITY };
                }
            }
        }
        prefix as f64 * 2.0_f64.powi(excess)
    } else {
        let mut value = 0.;
        let mut chunk = 0u32;
        let mut scale = 1u32;
        for digit in digits.trim_start_matches('0').chars().filter_map(|c| c.to_digit(radix)) {
            if scale * radix > u32::MAX / 36 {
                value = value * f64::from(scale) + f64::from(chunk);
                scale = 1;
                chunk = 0;
            }
            chunk = chunk * radix + digit;
            scale *= radix;
        }
        value * f64::from(scale) + f64::from(chunk)
    };
    if negative { -value } else { value }
}
