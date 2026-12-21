// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::shared::js::{to_lower, trim as js_trim};
use serde_json::{Map, Value, json};

use crate::agents::definition::{DEFAULT_PIPELINE_BRAIN, DEFAULT_PIPELINE_HEARING, DEFAULT_VOICE_ENGINE, NEW_AGENTS_START_ON_RECOMMENDED_PARTS, Problem, RECOMMENDED_BRAIN, RECOMMENDED_ENGINE, RECOMMENDED_HEARING};

#[derive(Clone, Debug, PartialEq)]
pub struct Voice {
    pub id: String,
    pub name: String,
    pub languages: Vec<String>,
}

pub const VOICE_LANGUAGES: [&str; 33] = [
    "ar-EG", "bn-BD", "cmn-CN", "de-DE", "en-AU", "en-GB", "en-IN", "en-US", "es-ES", "es-US", "fr-CA", "fr-FR", "gu-IN", "hi-IN", "id-ID", "it-IT", "ja-JP", "ka-GE", "kn-IN", "ko-KR", "ml-IN", "mr-IN", "nl-NL",
    "pl-PL", "pt-BR", "ro-RO", "ru-RU", "ta-IN", "te-IN", "th-TH", "tr-TR", "uk-UA", "vi-VN",
];

const LIVE: [&str; 2] = ["gemini-3.8-live", "gemini-planner"];

fn base_of(language: &str) -> String {
    to_lower(language.split('-').next().unwrap_or_default())
}

fn only_on(base: &str) -> Option<&'static [&'static str]> {
    (base == "ka").then_some(&LIVE[..])
}

pub fn engines_for(languages: &[String]) -> Option<Vec<String>> {
    let mut lists: Vec<&[&str]> = languages.iter().filter_map(|l| only_on(&base_of(l))).collect();
    let mut bases: Vec<String> = Vec::new();
    for l in languages {
        let b = base_of(l);
        if !bases.contains(&b) {
            bases.push(b);
        }
    }
    if bases.len() > 1 {
        lists.push(&LIVE[..]);
    }
    let first = lists.first()?;
    let mut all: Vec<String> = first.iter().map(|e| (*e).to_owned()).collect();
    for on in &lists[1..] {
        all.retain(|e| on.contains(&e.as_str()));
    }
    Some(all)
}

pub fn language_name(code: &str) -> String {
    let base = code.split('-').next().unwrap_or(code);
    madops_base::language_name("en", base, "code").unwrap_or_else(|| code.to_owned())
}

pub fn speaks_line(languages: &[String]) -> String {
    let mut names: Vec<String> = Vec::new();
    for l in languages {
        let name = language_name(l);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    if names.len() <= 1 {
        return String::new();
    }
    let (last, rest) = names.split_last().map(|(l, r)| (l.clone(), r.to_vec())).unwrap_or_default();
    format!("You speak {} and {last}: answer in whichever of them the caller speaks, switch when they do, and never answer in another language.", rest.join(", "))
}

const GEMINI_VOICES: [(&str, &str); 30] = [
    ("Aoede", "breezy"),
    ("Achernar", "soft"),
    ("Achird", "friendly"),
    ("Algenib", "gravelly"),
    ("Algieba", "smooth"),
    ("Alnilam", "firm"),
    ("Autonoe", "bright"),
    ("Callirrhoe", "easy-going"),
    ("Charon", "informative"),
    ("Despina", "smooth"),
    ("Enceladus", "breathy"),
    ("Erinome", "clear"),
    ("Fenrir", "excitable"),
    ("Gacrux", "mature"),
    ("Iapetus", "clear"),
    ("Kore", "firm"),
    ("Laomedeia", "upbeat"),
    ("Leda", "youthful"),
    ("Orus", "firm"),
    ("Puck", "upbeat"),
    ("Pulcherrima", "forward"),
    ("Rasalgethi", "informative"),
    ("Sadachbia", "lively"),
    ("Sadaltager", "knowledgeable"),
    ("Schedar", "even"),
    ("Sulafat", "warm"),
    ("Umbriel", "easy-going"),
    ("Vindemiatrix", "gentle"),
    ("Zephyr", "bright"),
    ("Zubenelgenubi", "casual"),
];

pub static VOICES: LazyLock<Vec<Voice>> = LazyLock::new(|| {
    GEMINI_VOICES
        .iter()
        .map(|(id, sound)| Voice { id: (*id).to_owned(), name: format!("{id} ({sound})"), languages: VOICE_LANGUAGES.iter().map(|l| (*l).to_owned()).collect() })
        .collect()
});

pub fn gemini_voice(voice_id: &str) -> String {
    let name = voice_id.split('-').next_back().unwrap_or_default();
    if GEMINI_VOICES.iter().any(|(id, _)| *id == name) { name.to_owned() } else { GEMINI_VOICES[0].0.to_owned() }
}

pub fn speaks(voice: &Voice, language: &str) -> bool {
    let want = to_lower(language);
    voice.languages.iter().any(|l| {
        let have = to_lower(l);
        have == want || have.starts_with(&format!("{want}-")) || want.starts_with(&format!("{have}-"))
    })
}

pub fn voices_for(languages: &[String]) -> Vec<Voice> {
    VOICES.iter().filter(|v| languages.iter().all(|l| speaks(v, l))).cloned().collect()
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map(|list| list.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

pub fn spoken_of(languages: &[String], other_languages: &[String]) -> Vec<String> {
    let Some(first) = languages.first() else { return Vec::new() };
    let mut spoken = vec![first.clone()];
    for l in other_languages {
        if !spoken.iter().any(|s| base_of(s) == base_of(l)) {
            spoken.push(l.clone());
        }
    }
    spoken
}

pub fn spoken_languages(voice: &Value) -> Vec<String> {
    spoken_of(&strings(voice.get("languages")), &strings(voice.get("otherLanguages")))
}

pub const DEFAULT_MAX_MINUTES: i64 = 15;
pub const DEFAULT_LANGUAGE: &str = "en-US";

static ENGLISH: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^en(-|$)").expect("pattern"));

pub fn default_voice(languages: &[String]) -> Value {
    let voice = voices_for(languages).into_iter().next().unwrap_or_else(|| VOICES[0].clone());
    let only = engines_for(&languages[..languages.len().min(1)]);
    let mut out = Map::new();
    out.insert("on".into(), json!(false));
    out.insert("voiceId".into(), json!(voice.id));
    out.insert("languages".into(), json!(languages));
    out.insert("interruptions".into(), json!("allow"));
    out.insert("silence".into(), Value::Null);
    out.insert("recording".into(), json!(false));
    out.insert("transcripts".into(), json!(false));
    out.insert("aiNotice".into(), Value::Null);
    out.insert("recordingNotice".into(), Value::Null);
    out.insert("maxMinutes".into(), json!(DEFAULT_MAX_MINUTES));
    match only {
        Some(only) => {
            if let Some(engine) = only.first() {
                out.insert("engine".into(), json!(engine));
            }
        }
        None if NEW_AGENTS_START_ON_RECOMMENDED_PARTS => {
            out.insert("engine".into(), json!(RECOMMENDED_ENGINE));
            if ENGLISH.is_match(languages.first().map(String::as_str).unwrap_or_default()) {
                out.insert("hearing".into(), json!(RECOMMENDED_HEARING));
            }
            out.insert("brain".into(), json!(RECOMMENDED_BRAIN));
        }
        None => {}
    }
    Value::Object(out)
}

pub struct VoiceParts {
    pub engine: String,
    pub hearing: String,
    pub brain: String,
}

pub fn voice_parts(voice: &Value) -> VoiceParts {
    let text = |key: &str, or: &str| voice.get(key).and_then(Value::as_str).unwrap_or(or).to_owned();
    VoiceParts { engine: text("engine", DEFAULT_VOICE_ENGINE), hearing: text("hearing", DEFAULT_PIPELINE_HEARING), brain: text("brain", DEFAULT_PIPELINE_BRAIN) }
}

fn list_of(voices: &[Voice]) -> String {
    voices.iter().map(|v| format!("{} ({})", v.name, v.id)).collect::<Vec<_>>().join(", ")
}

fn or_none(text: String) -> String {
    if text.is_empty() { "none".to_owned() } else { text }
}

fn given(value: &Value, key: &str) -> Option<Value> {
    value.get(key).cloned()
}

fn present(value: &Value, key: &str) -> Option<Value> {
    value.get(key).filter(|v| !v.is_null()).cloned()
}

fn notice(change: &Value, base: &Value, key: &str) -> Option<Value> {
    match change.get(key) {
        None => given(base, key),
        Some(Value::String(text)) if !js_trim(text).is_empty() => Some(json!(js_trim(text))),
        Some(_) => Some(Value::Null),
    }
}

fn truthy(value: &Option<Value>) -> bool {
    value.as_ref().is_some_and(madops_base::js::truthy)
}

pub fn change_voice(before: Option<&Value>, change: &Value, problems: &mut Vec<Problem>) -> Value {
    let base = match before.filter(|b| !b.is_null()) {
        Some(b) => b.clone(),
        None => {
            let asked = change.get("languages").filter(|l| !l.is_null()).map(|l| strings(Some(l))).unwrap_or_else(|| vec![DEFAULT_LANGUAGE.to_owned()]);
            default_voice(&asked)
        }
    };
    let languages = present(change, "languages").map_or_else(|| strings(base.get("languages")), |l| strings(Some(&l)));
    if languages.is_empty() {
        problems.push(Problem::new("languages", "Pick at least one language for the agent to answer calls in."));
    }
    let others_asked = present(change, "otherLanguages").or_else(|| present(&base, "otherLanguages")).map(|l| strings(Some(&l))).unwrap_or_default();
    let spoken = spoken_of(&languages, &others_asked);
    let other_languages: Vec<String> = spoken.iter().skip(1).cloned().collect();
    let mut checked: Vec<String> = Vec::new();
    for l in languages.iter().chain(others_asked.iter()) {
        if !checked.contains(l) {
            checked.push(l.clone());
        }
    }
    let can = voices_for(&checked);
    let asked_voice = present(change, "voiceId").and_then(|v| v.as_str().map(str::to_owned));
    let mut voice_id = asked_voice.clone().or_else(|| base.get("voiceId").and_then(Value::as_str).map(str::to_owned));
    let picked = VOICES.iter().find(|v| Some(&v.id) == voice_id.as_ref()).cloned();
    if let Some(asked) = &asked_voice {
        match &picked {
            None => problems.push(Problem::new("voiceId", format!("There is no voice {asked}. Voices that speak {}: {}.", checked.join(", "), or_none(list_of(&can))))),
            Some(picked) if !checked.iter().all(|l| speaks(picked, l)) => {
                let missing: Vec<String> = checked.iter().filter(|l| !speaks(picked, l)).cloned().collect();
                problems.push(Problem::new("voiceId", format!("{} cannot speak {}. Voices that can: {}.", picked.name, missing.join(", "), or_none(list_of(&can)))));
            }
            Some(_) => {}
        }
    } else if picked.as_ref().is_none_or(|p| !checked.iter().all(|l| speaks(p, l))) {
        match can.first() {
            Some(next) => voice_id = Some(next.id.clone()),
            None if !checked.is_empty() => problems.push(Problem::new("languages", format!("No voice speaks all of {}. Pick fewer languages.", checked.join(", ")))),
            None => {}
        }
    }
    let ai_notice = notice(change, &base, "aiNotice");
    let recording = present(change, "recording").or_else(|| present(&base, "recording"));
    let transcripts = present(change, "transcripts").or_else(|| present(&base, "transcripts"));
    let call_opening = match change.get("callOpening") {
        None => given(&base, "callOpening"),
        Some(v) => Some(v.clone()),
    }
    .and_then(|v| v.as_str().map(|s| js_trim(s).to_owned()));
    let eleven_voice_id = match change.get("elevenVoiceId") {
        None => given(&base, "elevenVoiceId"),
        Some(v) => Some(v.clone()),
    };
    let mut engine = match change.get("engine") {
        None => present(&base, "engine"),
        Some(v) => Some(v.clone()).filter(|v| !v.is_null()),
    };
    let only = engines_for(&spoken);
    let runs = engine.as_ref().and_then(Value::as_str).unwrap_or(DEFAULT_VOICE_ENGINE).to_owned();
    if let Some(only) = only.filter(|only| !only.contains(&runs)) {
        let said: Vec<String> = spoken.iter().map(|l| language_name(l)).collect();
        if change.get("engine").is_some() {
            let engines = if only.is_empty() { "no single engine".to_owned() } else { only.join(" or ") };
            problems.push(Problem::new(
                "engine",
                format!("Calls in {} run only on {engines}. Pick {} as the engine, or change the languages.", said.join(", "), if only.len() == 1 { "it" } else { "one of them" }),
            ));
        } else if change.get("languages").is_some() || change.get("otherLanguages").is_some() {
            match only.first() {
                Some(first) => engine = Some(json!(first)),
                None => problems.push(Problem::new("otherLanguages", format!("No engine speaks all of {}. Pick fewer languages.", said.join(", ")))),
            }
        }
    }
    let hearing = match change.get("hearing") {
        None => present(&base, "hearing"),
        Some(v) => Some(v.clone()).filter(|v| !v.is_null()),
    };
    let brain = match change.get("brain") {
        None => present(&base, "brain"),
        Some(v) => Some(v.clone()).filter(|v| !v.is_null()),
    };
    let mut out = Map::new();
    let mut put = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            out.insert(key.to_owned(), value);
        }
    };
    put("on", present(change, "on").or_else(|| present(&base, "on")));
    put("voiceId", voice_id.map(Value::String));
    put("languages", Some(json!(languages)));
    if !other_languages.is_empty() {
        put("otherLanguages", Some(json!(other_languages)));
    }
    put("interruptions", present(change, "interruptions").or_else(|| present(&base, "interruptions")));
    put("silence", if change.get("silence").is_some() { given(change, "silence") } else { given(&base, "silence") });
    put("recording", recording);
    put("transcripts", transcripts);
    put("aiNotice", ai_notice);
    put("recordingNotice", notice(change, &base, "recordingNotice"));
    put("maxMinutes", present(change, "maxMinutes").or_else(|| present(&base, "maxMinutes")));
    put(
        "voicemail",
        Some(match change.get("voicemail") {
            None => present(&base, "voicemail").unwrap_or(Value::Null),
            Some(Value::String(text)) if !js_trim(text).is_empty() => json!(js_trim(text)),
            Some(_) => Value::Null,
        }),
    );
    if truthy(&engine) {
        put("engine", engine);
    }
    if truthy(&hearing) {
        put("hearing", hearing);
    }
    if truthy(&brain) {
        put("brain", brain);
    }
    if truthy(&eleven_voice_id) {
        put("elevenVoiceId", eleven_voice_id);
    }
    let test_direction = present(change, "testDirection").or_else(|| present(&base, "testDirection"));
    if truthy(&test_direction) {
        put("testDirection", test_direction);
    }
    if call_opening.as_ref().is_some_and(|c| !c.is_empty()) {
        put("callOpening", call_opening.map(Value::String));
    }
    if present(change, "devWorker").or_else(|| present(&base, "devWorker")) == Some(json!(true)) {
        put("devWorker", Some(json!(true)));
    }
    let room_first = present(change, "roomFirst").or_else(|| given(&base, "roomFirst"));
    put("roomFirst", room_first);
    Value::Object(out)
}
