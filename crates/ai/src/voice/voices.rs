// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::shared::js::{to_lower, trim as js_trim};
use serde_json::{Map, Value, json};

use crate::agents::definition::{DEFAULT_VOICE_ENGINE, NEW_AGENTS_START_ON_RECOMMENDED_PARTS, Problem, RECOMMENDED_BRAIN, RECOMMENDED_ENGINE, RECOMMENDED_HEARING};
use crate::agents::language::language_of;
use crate::models::model_name;
use crate::voice::catalogue::mode_name;
use crate::voice::parts::{EVERY_SERVER, Models, PLANNER, is_pipeline, usual_level};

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

const SPEECH_LOCALES: [&str; 44] = [
    "ar-XA", "bg-BG", "bn-IN", "cmn-CN", "cs-CZ", "da-DK", "de-DE", "el-GR", "en-US", "es-ES", "et-EE", "fi-FI", "fr-FR", "gu-IN", "he-IL", "hi-IN", "hr-HR", "hu-HU", "it-IT", "ja-JP", "kn-IN", "ko-KR",
    "lt-LT", "lv-LV", "ml-IN", "mr-IN", "nb-NO", "nl-NL", "pa-IN", "pl-PL", "pt-BR", "ro-RO", "ru-RU", "sk-SK", "sl-SI", "sr-RS", "sv-SE", "ta-IN", "te-IN", "th-TH", "tr-TR", "uk-UA", "ur-IN", "vi-VN",
];

pub async fn speech_voice(words: &str) -> Option<String> {
    let plain: Vec<&str> = words.split_whitespace().filter(|word| !word.starts_with(char::is_uppercase)).collect();
    let language = language_of(&plain.join(" ")).await?;
    let base = match language.as_str() {
        "no" => "nb",
        "zh" => "cmn",
        other => other,
    };
    SPEECH_LOCALES.iter().find(|locale| base_of(locale) == base).map(|locale| format!("{locale}-Chirp3-HD-Aoede"))
}

pub fn base_of(language: &str) -> String {
    to_lower(language.split('-').next().unwrap_or_default())
}

fn engines_for(languages: &[String], models: &Models) -> Option<Vec<String>> {
    let first = base_of(languages.first()?);
    (first == "ka" || languages.iter().any(|l| base_of(l) != first)).then(|| models.any_language())
}

pub fn language_name(code: &str) -> String {
    let base = code.split('-').next().unwrap_or(code);
    madops_base::language_name("en", base, "code").unwrap_or_else(|| code.to_owned())
}

fn and_list(names: &[String]) -> String {
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => names.concat(),
    }
}

pub fn speaks_line(languages: &[String]) -> String {
    let mut names: Vec<String> = Vec::new();
    for l in languages {
        let name = language_name(l);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let name = if names.iter().any(|n| n != "English") { " Keep the business's name untranslated." } else { "" };
    match names.as_slice() {
        [] => String::new(),
        [only] => format!("You only speak to callers in {only}, no matter what language they speak to you in.{name}"),
        [first, others @ ..] => format!("You speak {first}, and {} when they do.{name}", and_list(others)),
    }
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

pub const DEFAULT_LANGUAGE: &str = "en-US";

static ENGLISH: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^en(-|$)").expect("pattern"));

fn default_voice(languages: &[String], models: &Models) -> Value {
    let voice = voices_for(languages).into_iter().next().unwrap_or_else(|| VOICES[0].clone());
    let only = engines_for(&languages[..languages.len().min(1)], models);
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
    out.insert("maxMinutes".into(), Value::Null);
    match only {
        Some(only) => {
            if let Some(engine) = only.first() {
                out.insert("engine".into(), json!(engine));
            }
        }
        None if NEW_AGENTS_START_ON_RECOMMENDED_PARTS => {
            if let Some(live) = models.live().first().filter(|m| m.id != EVERY_SERVER) {
                if let Some(level) = usual_level(&live.levels) {
                    out.insert("thinking".into(), json!(level));
                }
                out.insert("engine".into(), json!(live.id));
                return Value::Object(out);
            }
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

fn named(ids: impl IntoIterator<Item = String>) -> String {
    ids.into_iter().map(|id| format!("{} ({id})", model_name(&id))).collect::<Vec<_>>().join(", ")
}

pub fn change_voice(before: Option<&Value>, change: &Value, models: &Models, off: &[(String, String)], problems: &mut Vec<Problem>) -> Value {
    let base = match before.filter(|b| !b.is_null()) {
        Some(b) => b.clone(),
        None => {
            let asked = change.get("languages").filter(|l| !l.is_null()).map(|l| strings(Some(l))).unwrap_or_else(|| vec![DEFAULT_LANGUAGE.to_owned()]);
            default_voice(&asked, models)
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
            None if !checked.is_empty() => problems.push(Problem::new("languages", format!("No voice speaks {}. Pick fewer languages.", and_list(&checked.iter().map(|l| language_name(l)).collect::<Vec<_>>())))),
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
    let asked_for = |key: &str| change.get(key).filter(|v| base.get(key) != Some(v)).and_then(Value::as_str);
    let why_off = |id: &str| off.iter().find(|(engine, _)| engine == id).map(|(_, reason)| reason);
    for key in ["engine", "talker", "hearing"] {
        if let Some(reason) = asked_for(key).and_then(why_off) {
            problems.push(Problem::new(key, reason.clone()));
        }
    }
    if let Some(asked) = asked_for("engine").filter(|id| why_off(id).is_none() && !models.offers_engine(id)) {
        problems.push(Problem::new("engine", format!("Calls here cannot run on {asked}. Realtime models that can: {}.", named(models.live().iter().map(|m| m.id.clone()).chain(models.partners().iter().map(|p| p.id.clone()))))));
    }
    let only = engines_for(&spoken, models);
    let runs = engine.as_ref().and_then(Value::as_str).unwrap_or(DEFAULT_VOICE_ENGINE).to_owned();
    if let Some(only) = only.filter(|only| !only.contains(&runs)) {
        if change.get("engine").is_some() {
            let said = and_list(&spoken.iter().map(|l| language_name(l)).collect::<Vec<_>>());
            let on = if spoken.len() == 1 { "a call" } else { "the same call" };
            let (what, instead) = if is_pipeline(&runs) {
                (mode_name(&runs).to_owned(), format!("{} or {}", mode_name(&only[0]), mode_name(PLANNER)))
            } else {
                let names: Vec<String> = models.live().iter().map(|m| m.name.clone()).chain([mode_name(PLANNER).to_owned()]).collect();
                (model_name(&runs), names.join(" or "))
            };
            problems.push(Problem::new("engine", format!("{what} can't speak {said} on {on}. Pick {instead}, or change the languages.")));
        } else if change.get("languages").is_some() || change.get("otherLanguages").is_some() {
            engine = Some(json!(only[0]));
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
    let runs = engine.as_ref().and_then(Value::as_str).unwrap_or(DEFAULT_VOICE_ENGINE).to_owned();
    let talker = match change.get("talker") {
        None => present(&base, "talker"),
        Some(v) => Some(v.clone()).filter(|v| !v.is_null()),
    };
    if let Some(asked) = asked_for("talker").filter(|id| why_off(id).is_none() && !models.offers_talker(id)) {
        problems.push(Problem::new("talker", format!("{asked} cannot talk on calls here.")));
    }
    let own = models.partner(&runs);
    let partner = if runs == PLANNER { talker.as_ref().and_then(Value::as_str).and_then(|id| models.partner(id)) } else { own.clone() };
    if let Some(partner) = &partner {
        let missing: Vec<String> = spoken.iter().filter(|l| !partner.speaks(l)).map(|l| language_name(l)).collect();
        if !partner.voices.is_empty() && !missing.is_empty() {
            problems.push(Problem::new(if runs == PLANNER { "talker" } else { "engine" }, format!("{} does not speak {}.", partner.name, missing.join(", "))));
        }
    }
    let talker_voice_id = match change.get("talkerVoiceId") {
        None => present(&base, "talkerVoiceId"),
        Some(v) => Some(v.clone()).filter(|v| !v.is_null()),
    };
    if let (Some(partner), Some(asked)) = (&partner, asked_for("talkerVoiceId")) {
        if !partner.voices.iter().any(|v| v.id == asked) {
            problems.push(Problem::new("talkerVoiceId", format!("{} has no voice {asked}.", partner.name)));
        }
    }
    let talker_voice_id = talker_voice_id.filter(|id| partner.as_ref().is_none_or(|p| p.voices.is_empty() || p.voices.iter().any(|v| *id == v.id.as_str())));
    let brains = own.as_ref().map_or_else(|| models.brains(), |p| &p.brains);
    if let Some(asked) = asked_for("brain").filter(|id| !brains.iter().any(|m| m.id == *id)) {
        let instead = if brains.is_empty() { "What this agent's calls run on thinks for itself.".to_owned() } else { format!("Models that can: {}.", named(brains.iter().map(|m| m.id.clone()))) };
        problems.push(Problem::new("brain", format!("Calls here cannot think with {asked}. {instead}")));
    }
    let levels = models.levels(&runs, brain.as_ref().and_then(Value::as_str));
    let takes = |level: &Value| levels.as_ref().is_none_or(|levels| levels.iter().any(|l| level == l.as_str()));
    let thinking = match change.get("thinking") {
        None => present(&base, "thinking").filter(takes),
        Some(level) => {
            if !level.is_null() && !takes(level) {
                let levels = levels.clone().unwrap_or_default();
                problems.push(Problem::new("thinking", if levels.is_empty() { "What this agent's calls run on has no thinking level to set.".to_owned() } else { format!("What this agent's calls run on thinks at: {}.", levels.join(", ")) }));
            }
            Some(level.clone()).filter(|level| !level.is_null())
        }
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
    let silence_off = match change.get("silenceOff") {
        Some(off) => *off == true,
        None => base.get("silenceOff") == Some(&json!(true)) && !change.get("silence").is_some_and(Value::is_object),
    };
    put("silence", if silence_off { Some(Value::Null) } else if change.get("silence").is_some() { given(change, "silence") } else { given(&base, "silence") });
    if silence_off {
        put("silenceOff", Some(json!(true)));
    }
    put("recording", recording);
    put("transcripts", transcripts);
    put("aiNotice", ai_notice);
    put("recordingNotice", notice(change, &base, "recordingNotice"));
    put("maxMinutes", if change.get("maxMinutes").is_some() { given(change, "maxMinutes") } else { given(&base, "maxMinutes") });
    put(
        "voicemail",
        Some(match change.get("voicemail") {
            None => present(&base, "voicemail").unwrap_or(Value::Null),
            Some(Value::String(text)) if !js_trim(text).is_empty() => json!(js_trim(text)),
            Some(_) => Value::Null,
        }),
    );
    let calls_any_time = present(change, "callsAnyTime").or_else(|| present(&base, "callsAnyTime"));
    if truthy(&calls_any_time) {
        put("callsAnyTime", calls_any_time);
    }
    if truthy(&engine) {
        put("engine", engine);
    }
    if truthy(&hearing) {
        put("hearing", hearing);
    }
    if truthy(&brain) {
        put("brain", brain);
    }
    if truthy(&thinking) {
        put("thinking", thinking);
    }
    if truthy(&talker) {
        put("talker", talker);
    }
    if truthy(&talker_voice_id) {
        put("talkerVoiceId", talker_voice_id);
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
