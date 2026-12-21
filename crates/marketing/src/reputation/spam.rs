// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use fancy_regex::Regex;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::Place;
use madops_base::shared::js::{nfkd, to_lower};

const ENDINGS: &str = "com|net|org|info|biz|shop|store|online|site|website|xyz|top|club|app|dev|io|co|tv|live|life|link|click|today|space|fun|pro|vip|win|bid|loan|best|world|news|blog|tech|cloud|digital|agency|services|deals|sale|uk|de|ru|cn|fr|es|nl|ca|au|br|jp|eu|pl|se|ch|ie|nz|za|mx|ar|cl|pt|gr|tr|ua|kr|vn|pk|ng|ke|ae|sa|ir|ro|hu|cz|sk|dk|fi|ly|ws|cc|su";

static LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(https?://|www\.)\S+|(?<![\p{{L}}\p{{N}}.@-])[a-z0-9][a-z0-9-]*[a-z0-9]\.(?:[a-z0-9-]+\.)*(?:(?:{ENDINGS})(?![\p{{L}}\p{{N}}-])(?:/\S*)?|[a-z]{{2,24}}/\S*)"
    ))
    .expect("a fixed pattern")
});

// Word matching uses Unicode 17 with Unicode 16 regex classes.
const LATIN_17: &str = r"\u{A7CE}-\u{A7CF}\u{A7D2}\u{A7D4}\u{A7F1}";
const OTHER_LETTERS_AND_NUMBERS_17: &str = concat!(
    r"\u{088F}\u{0C5C}\u{0CDC}\u{10940}-\u{10959}\u{10EC5}-\u{10EC7}",
    r"\u{11DB0}-\u{11DDB}\u{11DE0}-\u{11DE9}\u{16EA0}-\u{16EB8}\u{16EBB}-\u{16ED3}",
    r"\u{16FF2}-\u{16FF6}\u{187F8}-\u{187FF}\u{18D09}-\u{18D1E}\u{18D80}-\u{18DF2}",
    r"\u{1E6C0}-\u{1E6DE}\u{1E6E0}-\u{1E6E2}\u{1E6E4}-\u{1E6E5}\u{1E6E7}-\u{1E6ED}",
    r"\u{1E6F0}-\u{1E6F4}\u{1E6FE}-\u{1E6FF}\u{2B73A}-\u{2B73F}\u{2CEA2}-\u{2CEAD}\u{323B0}-\u{33479}",
);
const OTHER_CASE_IGNORABLE_17: &str = concat!(
    r"\u{1ACF}-\u{1ADD}\u{1AE0}-\u{1AEB}\u{10EFA}-\u{10EFB}\u{11B60}\u{11B62}-\u{11B64}\u{11B66}",
    r"\u{1E6E3}\u{1E6E6}\u{1E6EE}-\u{1E6EF}\u{1E6F5}",
);
static UNASSIGNED: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(&format!(r"[\p{{Cn}}--[{LATIN_17}{OTHER_LETTERS_AND_NUMBERS_17}{OTHER_CASE_IGNORABLE_17}]]+")).expect("a fixed pattern")
});
static NON_WORD: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(&format!(r"[^\p{{L}}\p{{N}}{LATIN_17}{OTHER_LETTERS_AND_NUMBERS_17}]+")).expect("a fixed pattern")
});
static REPEATED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([\x{0}-\x{FFFF}])\1{9,}").expect("a fixed pattern"));
static CONSONANTS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"[bcdfghjklmnpqrstvwxz]{9,}").expect("a fixed pattern"));
static LATIN_WORD: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(&format!(r"[\p{{Latin}}{LATIN_17}]+")).expect("a fixed pattern"));

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn lettered_ending(domain: &[char]) -> bool {
    let mut dot = domain.iter().skip(1).position(|c| *c == '.').map(|p| p + 1);
    while let Some(d) = dot {
        let mut end = d + 1;
        while end < domain.len() && domain[end].is_ascii_alphabetic() {
            end += 1;
        }
        if end - d - 1 >= 2 && !domain.get(end).is_some_and(|c| is_word(*c)) {
            return true;
        }
        dot = domain.iter().skip(d + 1).position(|c| *c == '.').map(|p| p + d + 1);
    }
    false
}

pub fn holds_wordy_email(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let gap = |c: char| c == '@' || madops_base::shared::js::is_space(c);
    let mut from = 0;
    for at in (0..chars.len()).filter(|i| chars[*i] == '@') {
        let mut start = at;
        while start > from && !gap(chars[start - 1]) {
            start -= 1;
        }
        let mut end = at + 1;
        while end < chars.len() && !gap(chars[end]) {
            end += 1;
        }
        if chars[start..at].iter().any(|c| is_word(*c)) && lettered_ending(&chars[at + 1..end]) {
            return true;
        }
        from = at + 1;
    }
    false
}

fn lower_words(text: &str) -> String {
    to_lower(&UNASSIGNED.replace_all(text, " "))
}

pub fn normal_words(text: &str) -> String {
    let mut normalized = nfkd(&lower_words(text));
    normalized.retain(|c| !('\u{0300}'..='\u{036f}').contains(&c));
    NON_WORD.replace_all(&normalized, " ").trim().to_owned()
}

pub fn gibberish(text: &str) -> bool {
    let normalized = nfkd(text);
    let letters = to_lower(&LATIN_WORD.find_iter(&normalized).map(|m| m.as_str()).collect::<String>());
    if madops_base::shared::js::len16(&letters) < 12 {
        return false;
    }
    let lowered = lower_words(&normalized);
    let words: Vec<&str> = LATIN_WORD.find_iter(&lowered).map(|m| m.as_str()).collect();
    if words.iter().any(|w| REPEATED.is_match(w).unwrap_or(false) || CONSONANTS.is_match(w)) {
        return true;
    }
    let vowel = |c: char| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y');
    let vowels = letters.chars().filter(|c| vowel(*c)).count() as f64;
    let length = madops_base::shared::js::len16(&letters) as f64;
    if length >= 20.0 && vowels / length < 0.15 {
        return true;
    }
    let long: Vec<&&str> = words.iter().filter(|w| madops_base::shared::js::len16(w) >= 4).collect();
    long.len() >= 3 && long.iter().all(|w| !w.chars().any(vowel))
}

pub async fn spam_reason(db: &Db, place: &Place, id: &str, body: &str) -> Result<Option<String>, Error> {
    let body = madops_base::shared::js::trim(body);
    if body.is_empty() {
        return Ok(None);
    }
    if LINK.is_match(body).unwrap_or(false) {
        return Ok(Some("It holds a link.".into()));
    }
    if holds_wordy_email(body) {
        return Ok(Some("It holds an email address.".into()));
    }
    if gibberish(body) {
        return Ok(Some("It reads as gibberish.".into()));
    }
    if madops_base::shared::js::len16(&normal_words(body)) >= 20 {
        let same = db
            .query(
                "SELECT id FROM reviews WHERE sub_account_id = $1 AND account_id = $2 AND id <> $3 AND deleted_at IS NULL AND left_at > now() - interval '30 days'
          AND btrim(lower(regexp_replace(body, '\\s+', ' ', 'g'))) = btrim(lower(regexp_replace($4::text, '\\s+', ' ', 'g'))) LIMIT 1",
                &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id), Param::from(body)],
            )
            .await?;
        if !same.is_empty() {
            return Ok(Some("The same words as another review.".into()));
        }
    }
    Ok(None)
}
