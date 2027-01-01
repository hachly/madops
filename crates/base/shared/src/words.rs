// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{LazyLock, OnceLock};

use regex::Regex;
use serde_json::{Map, Value};

type Words = BTreeMap<String, String>;

const ENGLISH: &str = "en";

struct Texts {
    own: Vec<(&'static str, Words)>,
    ready: Vec<(&'static str, Words)>,
}
static TEXTS: OnceLock<Texts> = OnceLock::new();
static FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{(\w+)\}").expect("placeholder pattern"));

pub fn give_texts(own: &[(&'static str, &str)], ready: &[(&'static str, &str)]) {
    assert!(TEXTS.set(Texts { own: read(own), ready: read(ready) }).is_ok(), "a program gives its texts once");
}

pub fn need_texts() {
    texts();
}

fn texts() -> &'static Texts {
    TEXTS.get().expect("the program gives its texts (words::give_texts) before anything reads one")
}

pub fn language_of(asked: Option<&str>) -> &'static str {
    let base = asked.unwrap_or("").trim().split(['-', '_']).next().unwrap_or("").to_lowercase();
    texts().own.iter().find(|(language, words)| *language == base && !words.is_empty()).map_or(ENGLISH, |(language, _)| *language)
}

const RIGHT_TO_LEFT: [&str; 12] = ["ar", "arc", "ckb", "dv", "fa", "he", "ku", "ps", "sd", "ug", "ur", "yi"];

pub fn right_to_left(language: &str) -> bool {
    RIGHT_TO_LEFT.contains(&language.split(['-', '_']).next().unwrap_or("").to_lowercase().as_str())
}

pub fn direction(language: &str) -> &'static str {
    if right_to_left(language) { "rtl" } else { "ltr" }
}

pub fn written_right_to_left(text: &str) -> bool {
    let letters = text.split_whitespace().filter(|word| !word.contains("://") && !word.contains('@')).flat_map(str::chars).filter(|c| c.is_alphabetic());
    let (mut right, mut left) = (0, 0);
    for letter in letters {
        *(if reads_right_to_left(letter) { &mut right } else { &mut left }) += 1;
    }
    right > left
}

fn reads_right_to_left(letter: char) -> bool {
    matches!(letter as u32, 0x590..=0x8ff | 0xfb1d..=0xfdff | 0xfe70..=0xfeff)
}

pub fn only_left_to_right(text: &str) -> bool {
    text.chars().any(char::is_alphabetic) && !text.chars().any(reads_right_to_left)
}

pub fn figures_in(text: &str) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    static FIGURE: LazyLock<Regex> = LazyLock::new(|| {
        let number = r"\d(?:[\d.,]*\d)?";
        Regex::new(&format!(
            r"https?://[^\s<]*[\w/]|[\w.%+-]+@[\w-]+(?:\.[\w-]+)+|[-−+]?(?:[A-Z]{{0,3}}\p{{Sc}}|[A-Z]{{3}})[\u{{a0}} ]?{number}|[-−+]?{number}[\u{{a0}} ]?(?:[A-Z]{{0,3}}\p{{Sc}}|[A-Z]{{3}}\b|%)|[+(]?\d(?:[ ().\u{{a0}}/-]{{0,2}}\d){{6,}}|[A-Za-z0-9]+(?:[-+/]\d+)+|[-−+]{number}"
        ))
        .expect("figure pattern")
    });
    FIGURE.find_iter(text).map(|found| found.range())
}

pub fn name_fallback(template_language: &str) -> Option<String> {
    let language = language_of(Some(template_language));
    template_language.to_lowercase().starts_with(language).then(|| words(language, "server.whatsapp.nameFallback", &[]))
}

fn found(language: &str, key: &str) -> Option<&'static str> {
    let (_, words) = texts().own.iter().find(|(l, _)| *l == language)?;
    words.get(key).map(String::as_str).filter(|text| !text.is_empty())
}

pub fn in_every_language(key: &str) -> Vec<&'static str> {
    texts().own.iter().filter_map(|(language, _)| found(language, key)).collect()
}

pub fn filled(text: &str, values: &[(&str, &str)]) -> String {
    FIELD.replace_all(text, |c: &regex::Captures<'_>| values.iter().find(|(name, _)| *name == &c[1]).map_or_else(|| c[0].to_owned(), |(_, value)| before_stop((*value).to_owned(), &text[c.get(0).map_or(0, |whole| whole.end())..]))).into_owned()
}

pub fn words(language: &str, key: &str, values: &[(&str, &str)]) -> String {
    filled(found(language, key).or_else(|| found(ENGLISH, key)).unwrap_or_default(), values)
}

fn read(files: &[(&'static str, &str)]) -> Vec<(&'static str, Words)> {
    files.iter().map(|(language, text)| (*language, serde_json::from_str(text).unwrap_or_else(|error| panic!("{language}: a language's words are JSON: {error}")))).collect()
}

pub fn ready_said(screens: &str, saved: &str, language: &str) -> Option<&'static str> {
    let key = texts().ready.iter().flat_map(|(_, texts)| texts).find(|(key, text)| *text == saved && key.starts_with(screens))?.0;
    texts().ready.iter().find(|(own, _)| *own == language)?.1.get(key).map(String::as_str)
}

pub fn before_stop(mut value: String, rest: &str) -> String {
    if value.ends_with('.') && rest.strip_prefix('.').is_some_and(|rest| !rest.starts_with(|c: char| c == '.' || c.is_alphanumeric())) {
        value.pop();
    }
    value
}

pub fn words_in(language: &str, country: Option<&str>, key: &str, values: &[(&str, &str)]) -> String {
    if language != ENGLISH {
        return words(language, key, values);
    }
    filled(&crate::country_words::country_words(found(ENGLISH, key).unwrap_or_default(), country), values)
}

pub fn labelled(language: &str, label: &str, value: &str) -> String {
    words(language, "server.text.labelled", &[("label", label), ("value", value)])
}

pub fn joined(language: &str, items: &[String]) -> String {
    items.iter().cloned().reduce(|first, next| words(language, "server.text.joined", &[("first", &first), ("next", &next)])).unwrap_or_default()
}

fn plural_form(language: &str, n: u64) -> Option<&'static str> {
    let (ten, hundred) = (n % 10, n % 100);
    match language {
        "ru" | "uk" => Some(match ten {
            1 if hundred != 11 => "one",
            2..=4 if !(12..=14).contains(&hundred) => "few",
            _ => "many",
        }),
        "ar" => match (n, hundred) {
            (0, _) => Some("zero"),
            (1, _) => Some("one"),
            (2, _) => Some("two"),
            (_, 3..=10) => Some("few"),
            (_, 11..) => Some("many"),
            _ => None,
        },
        "fr" | "pt" => (n < 2).then_some("one"),
        _ => (n == 1).then_some("one"),
    }
}

fn counted_text<'a>(language: &str, words: impl Fn(&str) -> Option<&'a str>, key: &str, count: u64) -> Option<&'a str> {
    let general = words(key);
    let form = plural_form(language, count);
    let formed = form.and_then(|form| words(&format!("{key}.{form}")));
    let hides_count = form == Some("one") && count != 1 && general.is_some_and(|g| g.contains("{count}")) && formed.is_some_and(|f| !f.contains("{count}"));
    formed.filter(|_| !hides_count).or(general)
}

pub fn counted(language: &str, key: &str, count: u64, values: &[(&str, &str)]) -> String {
    let text = [language, ENGLISH].into_iter().find_map(|language| counted_text(language, |key| found(language, key), key, count));
    filled(text.unwrap_or_default(), &[values, &[("count", count.to_string().as_str())]].concat())
}

pub fn day_said(language: &str, day: i64) -> String {
    if language == "fr" && day == 1 { "1er".to_owned() } else { day.to_string() }
}

pub fn long_date(language: &str, ms: i64) -> String {
    let Some(at) = chrono::DateTime::from_timestamp_millis(ms) else { return String::new() };
    let date = at.date_naive();
    let month = words(language, &format!("server.date.month{}", chrono::Datelike::month(&date)), &[]);
    words(language, "server.date.long", &[("day", &day_said(language, chrono::Datelike::day(&date).into())), ("month", &month), ("year", &chrono::Datelike::year(&date).to_string())])
}

pub fn long_day(language: &str, date: &str, country: Option<&str>) -> String {
    if language == ENGLISH {
        return crate::wall_clock::long_day(date, country);
    }
    let day: String = date.chars().take(10).collect();
    let midnight = |date: chrono::NaiveDate| date.and_time(chrono::NaiveTime::MIN).and_utc().timestamp_millis();
    chrono::NaiveDate::parse_from_str(&day, "%Y-%m-%d").map_or_else(|_| String::new(), |date| long_date(language, midnight(date)))
}

pub fn date_time_said(language: &str, wall: i64) -> String {
    let minutes = wall.div_euclid(60_000).rem_euclid(1_440);
    let comma = if language == "ar" { '،' } else { ',' };
    format!("{}{comma} {:02}:{:02}", long_date(language, wall), minutes / 60, minutes % 60)
}

pub fn moment_said(language: &str, at: i64, zone: &str, country: Option<&str>) -> String {
    let wall = at + crate::wall_clock::offset_at(at, zone);
    let said = if language == ENGLISH { crate::wall_clock::moment_in_words(at, zone, country) } else { date_time_said(language, wall) };
    format!("{said} {}", crate::wall_clock::usual_zone_name(at, zone))
}

pub fn number_said(language: &str, english: &str) -> String {
    let group = match language {
        "de" | "es" | "it" | "nl" | "pt" => ".",
        "fr" | "ru" | "uk" => "\u{a0}",
        _ => return english.to_owned(),
    };
    english.chars().map(|c| if c == ',' { group.to_owned() } else if c == '.' { ",".to_owned() } else { c.to_string() }).collect()
}

pub fn money_said(language: &str, micros: i64, currency: &str) -> String {
    static AMOUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(-?<?)([^\d-]*)([\d.,]+)(.*)$").expect("amount pattern"));
    let english = crate::money::display(micros, currency);
    let Some(parts) = AMOUNT.captures(&english).filter(|_| number_said(language, ",") != ",") else { return english };
    let (sign, number) = (&parts[1], number_said(language, &parts[3]));
    let symbol = format!("{}{}", &parts[2], &parts[4]);
    let symbol = symbol.trim();
    if matches!(language, "nl" | "pt") { format!("{sign}{symbol}\u{a0}{number}") } else { format!("{sign}{number}\u{a0}{symbol}") }
}

pub fn sms_said(text: &str) -> String {
    text.replace(['\u{a0}', '\u{202f}'], " ")
}

pub fn by_english(language: &str, area: &str) -> Map<String, Value> {
    let start = format!("server.{area}.");
    let own = texts().own.iter().filter(|(l, _)| language != ENGLISH && *l == language).flat_map(|(_, own)| own);
    own.filter(|(key, text)| key.starts_with(&start) && !text.is_empty())
        .filter_map(|(key, text)| {
            let english = match key.rsplit_once('.').filter(|(_, form)| ["zero", "one", "two", "few", "many"].contains(form)) {
                Some((general, form)) => format!("{}|{form}", found(ENGLISH, general)?),
                None => found(ENGLISH, key)?.to_owned(),
            };
            Some((english, Value::from(text.as_str())))
        })
        .collect()
}
