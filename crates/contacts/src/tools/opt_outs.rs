// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::LazyLock;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::indexmap::IndexMap;
use madops_base::record::cells::yes_or_no;
use madops_base::record::{column_index, import_batches, invalid, json_param, record_tool};
use madops_base::shared::js;
use madops_base::shared::person_name::{folded, one_line};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::schemas::DND_CHANNELS;

pub const TARGETS: [(&str, &[&str], Option<&str>); 4] =
    [("dnd", &DND_CHANNELS, None), ("dnd.email", &["email"], Some("email")), ("dnd.sms", &["sms"], Some("sms")), ("dnd.calls", &["calls"], Some("call"))];

const HEADERS: [&str; 10] = ["optout", "optedout", "donotcontact", "donotcall", "donotemail", "donottext", "donotsms", "donotdisturb", "unsubscribed", "suppressed"];

const NOT_OUT: [&str; 12] = ["-", "\u{2013}", "\u{2014}", "none", "n/a", "na", "off", "inactive", "subscribed", "opted in", "opted-in", "opt in"];

const ALLOWED: [&str; 32] = [
    "ok", "okay", "on", "active", "allowed", "accepted", "agreed", "granted", "subscribed", "opted in", "opted-in", "opt in", "erlaubt", "einverstanden", "angemeldet", "autorisé", "accepté", "d'accord",
    "abonné", "permitido", "aceptado", "de acuerdo", "suscrito", "consentito", "accettato", "iscritto", "aceito", "inscrito", "toegestaan", "akkoord", "موافق", "مسموح",
];

const ANSWERS_SHOWN: usize = 20;

fn words(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("the words of an opt-out: {e}"))
}

static BOTH: LazyLock<Regex> = LazyLock::new(|| words(r"(?i)\b(yes|y)\s*(/|\||or)\s*(no|n)\b|\b(no|n)\s*(/|\||or)\s*(yes|y)\b"));
static HUMP: LazyLock<Regex> = LazyLock::new(|| words(r"(\p{Ll})(\p{Lu})"));
static EITHER: LazyLock<Regex> =
    LazyLock::new(|| words(r"(?i)\bopt(ed)?[ -]?in\b.*\bopt(ed)?[ -]?out\b|\bopt(ed)?[ -]?out\b.*\bopt(ed)?[ -]?in\b|\bsubscribed\b.*\bunsubscribed\b|\bunsubscribed\b.*\bsubscribed\b"));
static ASKS_STOP: LazyLock<Regex> =
    LazyLock::new(|| words(r"(?i)\b(no|not|don'?t|never|stop|dnc|dnd|blocked|nicht|keine?|abgemeldet|ne|pas|désabonnée?|niet|geen|afgemeld|não|non|не|لا)\b"));
static ASKS_LEAVE: LazyLock<Regex> = LazyLock::new(|| {
    words(r"(?i)\b(ok|okay|may|can|allow(s|ed)?|accept(s|ed)?|agree(s|d)?|consent(s|ed)?|permission|subscribed|subscriber|opt(ed)?[ -]?in|marketing|newsletter|einwilligung|consentement|consentimiento|consenso|consentimento|toestemming)\b")
});
static SAYS_STOP: LazyLock<Regex> = LazyLock::new(|| words(r"(?i)\b(not|don'?t|never|stop|dnc|dnd|no (contact|e-?mails?|texts?|sms|calls?)|unsubscribed?|opt(ed)?[ -]?out)\b"));

static STOPS_ITSELF: LazyLock<Regex> = LazyLock::new(|| {
    words(r"(?i)^(please )?(stop(ped)?( all)?|unsubscribed?|opt(ed)?[ -]?out|dnc|dnd|(do not|don'?t) (contact|disturb|call|e-?mail|text|sms|message)|no (contact|calls|texts|e-?mails|sms|messages|marketing)|abgemeldet|nicht kontaktieren|afgemeld|uitgeschreven|niet contacteren|désabonnée?|ne pas contacter|no contactar|disiscritto|non contattare|descadastrado|não contatar)[.!]*$")
});
static PERMITS: LazyLock<Regex> = LazyLock::new(|| words(r"(?i)^(yes|ok|okay)([, -]+(please|to|we|you|may|can|be|texts?|texted|sms|e-?mails?|e-?mailed|calls?|called|contact|contacted|messages?|messaged))+[.!]*$"));
static MESSAGES: LazyLock<Regex> = LazyLock::new(|| {
    words(r"(?i)\b(contact(ed)?|e-?mails?|e-?mailing|mailings?|texts?|texting|sms|calls?|calling|whatsapp|messages?|marketing|newsletters?|promotions?|consent(s|ed)?|opt(ed)?[ -]?in|subscribed|subscriber|einwilligung|consentement|consentimiento|consenso|consentimento|toestemming)\b")
});

#[derive(Clone, Copy, PartialEq)]
enum Asks {
    WhoStopped,
    WhoMay,
    InAnswers,
    Unclear,
}

fn said(heading: &str) -> String {
    HUMP.replace_all(&BOTH.replace_all(heading, ""), "$1 $2").replace('_', " ")
}

fn asks(heading: &str) -> Asks {
    let whole = folded(heading);
    let said = said(heading);
    let (stop, leave) = (ASKS_STOP.find(&said), ASKS_LEAVE.find(&said));
    let only_after = leave.zip(stop).is_some_and(|(leave, stop)| leave.start() < stop.start() && stop.as_str().eq_ignore_ascii_case("no"));
    let both = leave.zip(stop).is_some_and(|(leave, stop)| leave.start() < stop.start()) && !only_after;
    if EITHER.is_match(&said) {
        Asks::Unclear
    } else if matches!(whole.as_str(), "dnd" | "dnc") || HEADERS.iter().any(|word| whole.contains(word)) || (stop.is_some() && !only_after && !both) {
        Asks::WhoStopped
    } else if both {
        Asks::Unclear
    } else if leave.is_some() {
        Asks::WhoMay
    } else {
        Asks::Unclear
    }
}

fn asks_with<'a>(heading: &str, mut answers: impl Iterator<Item = &'a str>) -> Asks {
    match asks(heading) {
        Asks::Unclear if answers.any(|answer| STOPS_ITSELF.is_match(js::trim(answer))) => Asks::InAnswers,
        asked => asked,
    }
}

fn means_no(asked: Asks, answer: &str) -> bool {
    let answer = js::to_lower(js::trim(answer));
    if answer.is_empty() {
        return false;
    }
    if SAYS_STOP.is_match(&answer) || STOPS_ITSELF.is_match(&answer) {
        return true;
    }
    let allowed = ALLOWED.contains(&answer.as_str()) || PERMITS.is_match(&answer);
    match asked {
        Asks::InAnswers => yes_or_no(&answer) == Some(false),
        Asks::WhoMay => yes_or_no(&answer) != Some(true) && !allowed,
        Asks::WhoStopped => yes_or_no(&answer) != Some(false) && !NOT_OUT.contains(&answer.as_str()),
        Asks::Unclear => yes_or_no(&answer) != Some(false) && !NOT_OUT.contains(&answer.as_str()) && !allowed,
    }
}

fn both_ways(asked: Asks, answers: &[&str]) -> [Vec<String>; 2] {
    [false, true].map(|stops| answers.iter().filter(|answer| yes_or_no(answer).map_or_else(|| means_no(asked, answer), |yes| yes == stops)).map(|answer| (*answer).to_owned()).collect())
}

fn holds_opt_outs(heading: &str, asked: Asks, answers: &[&str]) -> bool {
    if answers.iter().any(|answer| STOPS_ITSELF.is_match(js::trim(answer))) {
        return true;
    }
    let name = folded(heading);
    if name.ends_with("date") || name.ends_with("reason") {
        return false;
    }
    if matches!(name.as_str(), "dnd" | "dnc") || HEADERS.iter().any(|word| name.contains(word)) {
        return true;
    }
    let counts = answers.iter().any(|answer| js::trim(answer).parse::<f64>().is_ok_and(|n| n != 0.0 && n != 1.0));
    let said_no = match asked {
        Asks::WhoMay => Some(false),
        Asks::WhoStopped => Some(true),
        Asks::InAnswers | Asks::Unclear => return false,
    };
    !counts && MESSAGES.is_match(&said(heading)) && answers.iter().any(|answer| yes_or_no(answer) == said_no)
}

fn looks_like_consent(heading: &str, answers: &[&str]) -> bool {
    static OPT_OUT: LazyLock<Regex> = LazyLock::new(|| words("opt(ed)?out|outopt|unsubscri|donot(contact|call|e?mail|text|sms|disturb)|suppressed|^dn[cd]|dn[cd]$|abgemeld|afgemeld|desabonn|отпис|відпис"));
    static CONSENT: LazyLock<Regex> = LazyLock::new(|| {
        words("consent|consenso|(^|[^o])ok(ay)?to|(may|can)(we|contact|call|text|e?mail|sms)|^(e?mail|sms)marketing$|(marketing|contact|communications?|messag(es?|ing)|e?mail|sms|notifications?)preferenc|allow(ed|s)|accepts|inopt(ed|[^ei]|$)|opt(ed)?in|subscribe|suscri|permiss|permiso|permess|einwillig|zustimm|erlaub|toestemm|autoris|autoriz|gdpr|dsgvo|rgpd|согла[сш]|разреш|подпис|згод|дозв|підпис|موافق|اشتراك|مشترك|اذن")
    });
    static ABOUT_MESSAGES: LazyLock<Regex> = LazyLock::new(|| {
        words("sms|(^|[^o]|[^c]o)mms|text|whatsapp|mail|call|phone|contact|kontakt|contat|messag|messenger|mensa|nachricht|bericht|remind|communic|comunic|newsletter|marketing|promo|werb|publici|pubblici|reclam|anruf|appel|llama|chiam|bellen|gebeld|ligar|subscri|abonn|inscri|iscri|social|facebook|instagram|telegram|tiktok|disturb|nichtstor|derang|звон|связ|контакт|сообщ|рассыл|реклам|писат|беспоко|дзвон|турбув|повідом|розсил|اتصال|تتصل|تواصل|رسائل|تسويق")
    });
    static NOT_TO: LazyLock<Regex> = LazyLock::new(|| words("donot|(^|[^o])dont|never|nicht|^keine|nepas|niet|geen|^(не|لا)"));
    static ANSWERED: LazyLock<Regex> = LazyLock::new(|| words("(?i)^(declined|refused|rejected|denied|withdrawn|revoked|no (more|further) .*)$"));
    static DATE: LazyLock<Regex> = LazyLock::new(|| words(r"^\d{1,4}[./-]\d{1,2}[./-]\d"));
    let name = folded(heading);
    let answers: Vec<String> = answers.iter().map(|answer| js::to_lower(js::trim(answer)).replace('_', " ")).filter(|answer| !answer.is_empty()).collect();
    let dates = answers.iter().all(|a| DATE.is_match(a));
    let known = |a: &String| yes_or_no(a).is_some() || ANSWERED.is_match(a) || SAYS_STOP.is_match(a) || ALLOWED.contains(&a.as_str()) || matches!(a.as_str(), "off" | "inactive" | "none");
    let beside = name.ends_with("reason") || dates && (name.ends_with("date") || name.ends_with("time"));
    if answers.is_empty() {
        return !beside && CONSENT.is_match(&name) && !OPT_OUT.is_match(&name);
    }
    OPT_OUT.is_match(&name)
        || answers.iter().any(|a| STOPS_ITSELF.is_match(a))
        || !beside && CONSENT.is_match(&name)
        || !beside
            && ABOUT_MESSAGES.is_match(&name)
            && (NOT_TO.is_match(&name)
                || answers.iter().any(known) && answers.iter().all(|a| known(a) || NOT_OUT.contains(&a.as_str()) || DATE.is_match(a) || a.starts_with(char::is_alphabetic) && !a.contains('@')))
}

fn target_of(heading: &str) -> &'static str {
    static CHANNELS: LazyLock<[(Regex, &str); 3]> =
        LazyLock::new(|| [(words(r"(?i)e-?mail|newsletter"), "dnd.email"), (words(r"(?i)\b(sms|texts?|texting)\b"), "dnd.sms"), (words(r"(?i)\b(calls?|calling|phone)\b|donotcall"), "dnd.calls")]);
    let said = said(heading);
    let mut named = CHANNELS.iter().filter(|(word, _)| word.is_match(&said)).map(|(_, target)| *target);
    match (named.next(), named.next()) {
        (Some(only), None) if !said.to_lowercase().contains("whatsapp") => only,
        _ => "dnd",
    }
}

fn asks_about(heading: &str) -> &'static str {
    const CONSENT: &str = "consent(s|ed|status)?|opt(ed)?|in|out|ins|outs|yes|no|not|do|dont|ok|okay|to|of|at|from|for|by|via|per|on|is|has|have|may|can|we|i|you|us|a|the|all|any|given|withdrawn|refused|status|date|time|reason|marketing|promotional|promotions?|comms|communications?|permissions?|permitted|allow(s|ed)?|accept(s|ed)?|agree(s|d)?|subscribed?|subscriber|subscriptions?|unsubscribed?|suppressed|dnd|dnc|disturb|send|receive|gdpr|einwilligung|zustimmung|erlaubnis|werbung|abonniert|abgemeldet|consentement|consentimiento|consentimento|consenso|toestemming";
    static CHANNELS: LazyLock<[(Regex, Regex, &str); 3]> = LazyLock::new(|| {
        [("emails?|emailing|newsletters?", "dnd.email"), ("sms|texts?|texting|(sms|text)messages?", "dnd.sms"), ("calls?|calling|phone|phonecalls?", "dnd.calls")]
            .map(|(names, target)| (words(&format!("^({CONSENT}|{names})+$")), words(names), target))
    });
    let name = folded(heading);
    CHANNELS.iter().find(|(whole, names, _)| whole.is_match(&name) && names.is_match(&name)).map_or("dnd", |(.., target)| target)
}

pub struct LeftOut {
    pub column: String,
    pub stop: &'static str,
    pub answers: Vec<String>,
    pub rows: usize,
}

impl LeftOut {
    fn read(column: &str, answers: &IndexMap<String, (String, usize)>) -> Option<Self> {
        let all: Vec<&str> = answers.keys().map(String::as_str).collect();
        let asked = asks_with(column, all.iter().copied());
        if !holds_opt_outs(column, asked, &all) {
            return None;
        }
        let no: Vec<&(String, usize)> = answers.iter().filter(|(answer, _)| means_no(asked, answer)).map(|(_, said)| said).collect();
        (!no.is_empty()).then(|| Self { column: column.to_owned(), stop: target_of(column), answers: no.iter().map(|(answer, _)| answer.clone()).collect(), rows: no.iter().map(|(_, rows)| rows).sum() })
    }

    pub fn told(&self) -> String {
        let shown = self.answers.iter().take(ANSWERS_SHOWN).map(|a| format!("\"{}\"", one_line(a))).collect::<Vec<_>>().join(", ");
        let rows = if self.rows == 1 { "1 row says".to_owned() } else { format!("{} rows say", self.rows) };
        format!("Column \"{}\" is left out, but {rows} not to be contacted ({shown}): map it to {{ stop: \"{}\", answers }} with its answers that mean no.", one_line(&self.column), self.stop)
    }
}

pub fn left_out(file: (&str, &[u8]), header: &[String], stops: &[OptOutColumn]) -> Result<Vec<LeftOut>, Error> {
    let mut columns: IndexMap<&str, IndexMap<String, (String, usize)>> = IndexMap::new();
    let open: Vec<(usize, &str)> = header.iter().enumerate().map(|(i, h)| (i, js::trim(h))).filter(|(_, h)| !stops.iter().any(|stop| stop.column == *h)).collect();
    let mut read = import_batches(file.0, file.1, 5000, None);
    let mut at_start = true;
    while let Some(batch) = read.next()? {
        for cells in batch.iter().skip(usize::from(at_start)) {
            for (index, column) in &open {
                let answer = js::trim(cells.get(*index).map_or("", String::as_str));
                if !answer.is_empty() {
                    columns.entry(column).or_default().entry(js::to_lower(answer)).or_insert_with(|| (answer.to_owned(), 0)).1 += 1;
                }
            }
        }
        at_start = false;
    }
    Ok(columns.iter().filter_map(|(column, answers)| LeftOut::read(column, answers)).collect())
}

enum Said {
    Nothing,
    No(HashSet<String>),
    Agreed(HashSet<String>),
}

pub struct OptOutColumn {
    indexes: Vec<usize>,
    pub column: String,
    asked: Asks,
    said: Said,
    pub channel: Option<&'static str>,
    pub dnd: &'static [&'static str],
}

impl OptOutColumn {
    pub fn no_in<'a>(&self, cells: &'a [String]) -> Option<&'a str> {
        let mut filled = self.indexes.iter().map(|index| js::trim(cells.get(*index).map_or("", String::as_str))).filter(|answer| !answer.is_empty()).peekable();
        match &self.said {
            Said::Nothing => filled.find(|answer| means_no(self.asked, answer)),
            Said::No(no) => filled.find(|answer| no.contains(&js::to_lower(answer))),
            Said::Agreed(agreed) if filled.peek().is_none() => (!agreed.contains("")).then_some(""),
            Said::Agreed(agreed) => filled.find(|answer| !agreed.contains(&js::to_lower(answer))),
        }
    }

    pub fn by_agreement(&self) -> bool {
        matches!(self.said, Said::Agreed(_))
    }

    pub fn why(&self, file: &str, answer: &str) -> String {
        let column = one_line(&self.column);
        match &self.said {
            Said::Agreed(agreed) if agreed.is_empty() => format!("{file}: whoever imported it said that nobody in \"{column}\" agreed to be messaged"),
            Said::Agreed(_) if answer.is_empty() => format!("{file}: \"{column}\" is empty, and whoever imported it did not count that as agreed"),
            _ => format!("{file}: \"{column}\": \"{}\"", one_line(answer)),
        }
    }

    pub fn guessed(&self, answer: &str) -> bool {
        matches!(self.said, Said::Nothing) && yes_or_no(answer).is_none() && !SAYS_STOP.is_match(answer)
    }
}

pub fn opt_out_column(file: (&str, &[u8]), header: &[String], column: &str, given: &Value) -> Result<Option<OptOutColumn>, Error> {
    let Some((target, dnd, channel)) = given.as_str().or(given["stop"].as_str()).and_then(|name| TARGETS.into_iter().find(|(target, ..)| *target == name)) else { return Ok(None) };
    let first = column_index(header, column)?;
    let indexes: Vec<usize> = (0..header.len()).filter(|i| js::trim(&header[*i]) == js::trim(&header[first])).collect();
    let given_as = |key: &str| -> Option<HashSet<String>> { given[key].as_array().map(|all| all.iter().filter_map(Value::as_str).map(|a| js::to_lower(js::trim(a))).collect()) };
    let said = given_as("agreed").map(Said::Agreed).or_else(|| given_as("answers").map(Said::No)).unwrap_or(Said::Nothing);
    let mut asked = asks(column);
    if matches!(said, Said::Nothing) && asked != Asks::WhoStopped {
        let mut answers: IndexMap<String, String> = IndexMap::new();
        for index in &indexes {
            let mut read = import_batches(file.0, file.1, 5000, Some(*index));
            let mut at_start = true;
            while let Some(batch) = read.next()? {
                for cells in batch.iter().skip(usize::from(at_start)) {
                    let answer = js::trim(cells.first().map_or("", String::as_str));
                    if !answer.is_empty() {
                        answers.entry(js::to_lower(answer)).or_insert_with(|| one_line(answer).to_string());
                    }
                }
                at_start = false;
            }
        }
        asked = asks_with(column, answers.values().map(String::as_str));
        if asked != Asks::WhoMay {
            answers.retain(|answer, _| yes_or_no(answer).is_some());
        }
        if !answers.is_empty() {
            let shown: Vec<String> = answers.values().take(ANSWERS_SHOWN).map(|a| format!("\"{a}\"")).collect();
            let more = if answers.len() > ANSWERS_SHOWN { format!(" and {} more", answers.len() - ANSWERS_SHOWN) } else { String::new() };
            let why = if asked == Asks::WhoMay { "asks who may be contacted" } else { "does not say whether a yes means that the person may be contacted" };
            return Err(invalid(
                format!("mapping.{column}"),
                format!("\"{}\" {why}. Give {{ stop: \"{target}\", answers }} with those of its answers that mean no: {}{more}.", one_line(column), shown.join(", ")),
            )
            .into());
        }
    }
    Ok(Some(OptOutColumn { indexes, column: js::trim(column).to_owned(), asked, said, channel, dnd }))
}

async fn answers(input: Value, _ctx: Ctx) -> Result<Value, Error> {
    let mut no = Map::new();
    let mut stops = Map::new();
    let mut asks = Map::new();
    let mut warns = Vec::new();
    let mut unclear = Map::new();
    for (column, answers) in input["columns"].as_object().into_iter().flatten() {
        let all: Vec<&str> = answers.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let asked = asks_with(column, all.iter().copied());
        let said: Vec<&str> = all.iter().copied().filter(|answer| means_no(asked, answer)).collect();
        if !said.is_empty() && holds_opt_outs(column, asked, &all) {
            stops.insert(column.clone(), json!(target_of(column)));
        }
        if stops.contains_key(column) || looks_like_consent(column, &all) {
            asks.insert(column.clone(), json!(asks_about(column)));
            if stops.contains_key(column) || asked == Asks::WhoStopped {
                warns.push(column.clone());
            }
        }
        if matches!(asked, Asks::Unclear | Asks::InAnswers) && all.iter().any(|answer| yes_or_no(answer).is_some()) {
            let [may, stopped] = both_ways(asked, &all);
            unclear.insert(column.clone(), json!({ "yesAllows": may, "yesStops": stopped }));
        }
        no.insert(column.clone(), json!(said));
    }
    Ok(json!({ "no": no, "stops": stops, "asks": asks, "warns": warns, "unclear": unclear }))
}

pub fn opt_out_tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "contacts.import.answers",
        title: "Read which answers of a column mean no",
        description: "For each column of a Contacts file, which of its answers mean that the person may not be contacted: no. In doubt an answer does. stops: the columns whose heading or answers say who may not be, such as \"Opted out\", \"OK to contact\" or one that says STOP, each with what to map it to. asks: the columns that look like consent, those among them, each with the messages it is about: ask the person importing which of these people agreed to be messaged, and map the column to { stop, agreed }. warns: those of them where an answer listed in no is somebody who asked not to be contacted: say so before it is counted as agreed. unclear: the columns with a plain yes or no that do not say what it means, with the answers that mean no if a yes allows contact and if it stops it. contacts.import.start reads such a column the same way when it is given no answers, and takes the ones a person chose.",
        input: z::object([("columns", json_param(z::record(z::string(), z::array(z::string()).max(100_000))).describe("The answers in each column, by its heading."))]),
        output: z::object([("no", z::record(z::string(), z::array(z::string()))), ("stops", z::record(z::string(), z::enumeration(&TARGETS.map(|(name, ..)| name)))), ("asks", z::record(z::string(), z::enumeration(&TARGETS.map(|(name, ..)| name)))), ("warns", z::array(z::string())), ("unclear", z::record(z::string(), z::object([("yesAllows", z::array(z::string())), ("yesStops", z::array(z::string()))])))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::Create },
        examples: vec![json!({ "columns": { "OK to contact": ["yes", "no"] } })],
        handler: handler(answers),
        ..Tool::default()
    })]
}
