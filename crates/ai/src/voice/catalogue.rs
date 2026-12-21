// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::shared::js::trim as js_trim;
use serde_json::{Map, Value, json};

use crate::agents::definition::{DEFAULT_PIPELINE_BRAIN, DEFAULT_PIPELINE_HEARING, DEFAULT_VOICE_ENGINE, NEW_AGENTS_START_ON_RECOMMENDED_PARTS, RECOMMENDED_BRAIN, RECOMMENDED_ENGINE, RECOMMENDED_HEARING};
use crate::voice::voices::{VOICE_LANGUAGES, VOICES};

#[derive(Clone, Debug, Default)]
pub struct ElevenVoices {
    pub voices: Vec<(String, String, Vec<(String, String)>)>,
    pub default: Option<String>,
}

impl ElevenVoices {
    pub fn of(value: &Value) -> Self {
        let voices = value["voices"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|v| {
                let labels = v["labels"].as_object().map(|m| m.iter().map(|(k, l)| (k.clone(), l.as_str().unwrap_or_default().to_owned())).collect()).unwrap_or_default();
                (v["id"].as_str().unwrap_or_default().to_owned(), v["name"].as_str().unwrap_or_default().to_owned(), labels)
            })
            .collect();
        Self { voices, default: value["default"].as_str().map(str::to_owned) }
    }
}

pub fn engine_name(engine: &str) -> (&'static str, &'static str) {
    match engine {
        "pipeline" => ("Standard", "Listens, thinks and speaks with three separate parts."),
        "pipeline-fish" => ("Standard, with a Fish Audio voice", "Listens, thinks and speaks with three separate parts; Fish Audio speaks."),
        "pipeline-gemini-tts" => ("Standard, with a Gemini voice", "Listens, thinks and speaks with three separate parts; Gemini 3.8 Flash-Lite TTS speaks."),
        "pipeline-elevenlabs-v4-turbo" => ("Standard, with an ElevenLabs v4 Turbo voice", "Listens, thinks and speaks with three separate parts; ElevenLabs v4 Turbo speaks."),
        "pipeline-elevenlabs-v4" => ("Standard, with an ElevenLabs v4 voice", "Listens, thinks and speaks with three separate parts; ElevenLabs v4 speaks."),
        "gemini-3.8-live" => ("Gemini 3.8 Live", "Google's realtime voice model."),
        "gemini-3.8-live-extended-thinking" => ("Gemini 3.8 Live, extended thinking", "Thinks longer before it answers, and goes on talking while its tools run."),
        "gemini-3.1-flash-live" => ("Gemini 3.1 Flash Live", "Google's earlier fast realtime model."),
        "gemini-2.5-flash-native-audio" => ("Gemini 2.5 Flash native audio", "Google's earlier realtime model."),
        "phonic" => ("Phonic", "Phonic's realtime voice model."),
        "fish-live" => ("Fish Live", "Fish Audio's realtime voice agent."),
        "gpt-live" => ("GPT Live", "OpenAI's realtime model, through LiveKit."),
        _ => ("Talker and planner", "A realtime model talks while a thinking model decides and books."),
    }
}

fn hearing_of(hearing: &str) -> (&'static str, &'static str) {
    match hearing {
        "deepgram-flux" => ("Deepgram Flux", "Hears the caller and when they have finished, so replies come sooner."),
        "chirp-3" => ("Chirp 3", "Google's streaming speech recognition."),
        _ => ("Gemini 3.5 Transcribe Live", "Google's Gemini transcription."),
    }
}

fn brain_of(brain: &str) -> (&'static str, &'static str) {
    match brain {
        "gemini-3.6-flash" => ("Gemini 3.6 Flash", "Quick to answer, and capable."),
        "gemini-3.8-flash" => ("Gemini 3.8 Flash", "Fast and capable."),
        "gemini-4-hydrogen" => ("Gemini 4 Hydrogen", "The most capable; slower to answer."),
        _ => ("Gemini 3.5 Flash-Lite", "The fastest."),
    }
}

const ELEVENLABS: [(&str, &str, &str, &str); 2] = [
    ("pipeline-elevenlabs-v4-turbo", "elevenlabs-v4-turbo", "ElevenLabs v4 Turbo", "ElevenLabs' fast voices, made for live calls."),
    ("pipeline-elevenlabs-v4", "elevenlabs-v4", "ElevenLabs v4", "ElevenLabs' richest voices; a little slower to start."),
];

const REALTIME: [&str; 7] = ["gemini-3.8-live", "gemini-3.8-live-extended-thinking", "gemini-3.1-flash-live", "gemini-2.5-flash-native-audio", "phonic", "fish-live", "gpt-live"];
const OWN_VOICE: [&str; 3] = ["phonic", "fish-live", "gpt-live"];

fn sound_of(labels: &[(String, String)]) -> Option<String> {
    let mut words: Vec<String> = Vec::new();
    for key in ["accent", "gender", "age", "use_case", "use case"] {
        let word = labels.iter().find(|(k, _)| k == key).map(|(_, v)| js_trim(v).to_owned()).unwrap_or_default();
        if !word.is_empty() && !words.contains(&word) {
            words.push(word);
        }
    }
    let text = words.join(", ");
    let mut chars = text.chars();
    let first = chars.next()?;
    Some(format!("{}{}", first.to_uppercase(), chars.as_str()))
}

struct Off<'a>(&'a [(String, String)]);

impl Off<'_> {
    fn why(&self, id: &str) -> Option<String> {
        self.0.iter().find(|(engine, _)| engine == id).map(|(_, reason)| reason.clone())
    }

    fn leaf(&self, id: &str, name: &str, description: Option<&str>, set: Value, runs: Option<&str>) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("id".into(), json!(id));
        out.insert("name".into(), json!(name));
        out.insert("description".into(), json!(description));
        out.insert("available".into(), json!(runs.is_none_or(|r| self.why(r).is_none())));
        out.insert("reason".into(), json!(runs.and_then(|r| self.why(r))));
        out.insert("set".into(), set);
        out
    }

    fn voices(&self, engine: Option<&str>) -> Vec<Value> {
        VOICES
            .iter()
            .map(|v| {
                let set = match engine {
                    None => json!({ "voiceId": v.id }),
                    Some(engine) => json!({ "engine": engine, "voiceId": v.id }),
                };
                let mut leaf = self.leaf(&v.id, &v.name, None, set, None);
                leaf.insert("languages".into(), json!(v.languages));
                leaf.insert("sample".into(), json!(true));
                Value::Object(leaf)
            })
            .collect()
    }

    fn voice_picker(&self, engine: &str) -> Value {
        if OWN_VOICE.contains(&engine) {
            json!({ "id": "voice", "name": "Voice", "options": [], "note": format!("Voice set by {}", engine_name(engine).0) })
        } else {
            json!({ "id": "voice", "name": "Voice", "options": self.voices(None), "note": null })
        }
    }

    fn mode(&self, id: &str, engines: &[&str], tag: Option<&str>, pickers: Vec<Value>, set: Option<Value>, price: &Value) -> Value {
        let first = engines.first().copied().unwrap_or(DEFAULT_VOICE_ENGINE);
        let (name, description) = if id == "realtime" { ("Realtime", "One model hears, thinks and speaks.") } else { engine_name(first) };
        let mut out = self.leaf(id, name, Some(description), set.unwrap_or_else(|| json!({ "engine": first })), None);
        out.insert("available".into(), json!(engines.iter().any(|e| self.why(e).is_none())));
        out.insert("reason".into(), Value::Null);
        out.insert("tag".into(), json!(tag));
        out.insert("engines".into(), json!(engines));
        out.insert("price".into(), price.clone());
        out.insert("pickers".into(), Value::Array(pickers));
        Value::Object(out)
    }
}

fn recommended(mut option: Map<String, Value>, yes: bool) -> Map<String, Value> {
    if yes {
        option.insert("recommended".into(), json!(true));
    }
    option
}

pub fn catalogue(off: &[(String, String)], price: Option<(i64, String)>, eleven: &ElevenVoices) -> Value {
    let o = Off(off);
    let price = price.map_or(Value::Null, |(amount, currency)| json!({ "amountMicros": amount, "currency": currency }));
    let eleven_voices: Vec<Value> = eleven
        .voices
        .iter()
        .map(|(id, name, labels)| {
            let mut leaf = o.leaf(id, name, sound_of(labels).as_deref(), json!({ "elevenVoiceId": id }), None);
            leaf.insert("sample".into(), json!(false));
            Value::Object(leaf)
        })
        .collect();
    let mut flux_languages = vec!["en".to_owned()];
    flux_languages.extend(VOICE_LANGUAGES.iter().filter(|l| l.starts_with("en-")).map(|l| (*l).to_owned()));
    let listening: Vec<Value> = ["deepgram-flux", "chirp-3", "gemini-transcribe"]
        .iter()
        .map(|h| {
            let (name, description) = hearing_of(h);
            let mut option = recommended(o.leaf(h, name, Some(description), json!({ "hearing": h }), Some(h)), *h == RECOMMENDED_HEARING);
            if *h == "deepgram-flux" {
                option.insert("languages".into(), json!(flux_languages));
                option.insert("fallsBack".into(), json!(true));
            }
            Value::Object(option)
        })
        .collect();
    let thinking: Vec<Value> = ["gemini-3.6-flash", "gemini-3.8-flash", "gemini-4-hydrogen", "gemini-3.5-flash-lite"]
        .iter()
        .map(|b| {
            let (name, description) = brain_of(b);
            Value::Object(recommended(o.leaf(b, name, Some(description), json!({ "brain": b }), None), *b == RECOMMENDED_BRAIN))
        })
        .collect();
    let mut voice_models: Vec<Value> = ELEVENLABS
        .iter()
        .map(|(engine, id, name, description)| {
            let mut option = recommended(o.leaf(id, name, Some(description), json!({ "engine": engine }), Some(engine)), *engine == RECOMMENDED_ENGINE);
            option.insert("fallsBack".into(), json!(true));
            let note = if eleven_voices.is_empty() { json!("Voice list unavailable") } else { Value::Null };
            option.insert("pickers".into(), json!([{ "id": "voice", "name": "Voice", "options": eleven_voices, "note": note }]));
            Value::Object(option)
        })
        .collect();
    let mut chirp = o.leaf("chirp-3-hd", "Chirp 3 HD", Some("Google's streaming voices."), json!({ "engine": "pipeline" }), None);
    chirp.insert("pickers".into(), json!([{ "id": "voice", "name": "Voice", "options": o.voices(Some("pipeline")), "note": null }]));
    voice_models.push(Value::Object(chirp));
    let mut gemini = o.leaf("gemini-tts", "Gemini 3.8 Flash-Lite TTS", Some("Google's newest voice model, made for live calls."), json!({ "engine": "pipeline-gemini-tts" }), Some("pipeline-gemini-tts"));
    let gemini_voices: Vec<Value> = o
        .voices(Some("pipeline-gemini-tts"))
        .into_iter()
        .map(|mut v| {
            v["sample"] = json!(false);
            v
        })
        .collect();
    gemini.insert("pickers".into(), json!([{ "id": "voice", "name": "Voice", "options": gemini_voices, "note": null }]));
    voice_models.push(Value::Object(gemini));
    let mut fish = o.leaf("fish", "Fish Audio", Some("A voice from Fish Audio's library."), json!({ "engine": "pipeline-fish" }), Some("pipeline-fish"));
    fish.insert("pickers".into(), json!([{ "id": "voice", "name": "Voice", "options": [], "note": "Voice set by Fish Audio" }]));
    voice_models.push(Value::Object(fish));
    let standard_set = json!({ "engine": if NEW_AGENTS_START_ON_RECOMMENDED_PARTS && o.why(RECOMMENDED_ENGINE).is_none() { RECOMMENDED_ENGINE } else { DEFAULT_VOICE_ENGINE } });
    let standard = o.mode(
        "standard",
        &[DEFAULT_VOICE_ENGINE, "pipeline-gemini-tts", "pipeline-fish", "pipeline-elevenlabs-v4-turbo", "pipeline-elevenlabs-v4"],
        None,
        vec![
            json!({ "id": "listening", "name": "Listening", "options": listening, "note": null }),
            json!({ "id": "thinking", "name": "Thinking", "options": thinking, "note": null }),
            json!({ "id": "voice-model", "name": "Voice model", "options": voice_models, "note": null }),
        ],
        Some(standard_set),
        &price,
    );
    let models: Vec<Value> = REALTIME
        .iter()
        .map(|e| {
            let (name, description) = engine_name(e);
            let mut option = o.leaf(e, name, Some(description), json!({ "engine": e }), Some(e));
            option.insert("pickers".into(), json!([o.voice_picker(e)]));
            Value::Object(option)
        })
        .collect();
    let realtime = o.mode("realtime", &REALTIME, Some("Realtime"), vec![json!({ "id": "model", "name": "Model", "options": models, "note": null })], None, &price);
    let planner = o.mode(
        "talker-planner",
        &["gemini-planner"],
        Some("Realtime"),
        vec![
            json!({ "id": "talks", "name": "Talks", "options": [], "note": "Gemini 3.8 Live" }),
            json!({ "id": "decides", "name": "Decides and books", "options": [], "note": "Gemini 3.6 Flash" }),
            o.voice_picker("gemini-planner"),
        ],
        None,
        &price,
    );
    json!({
        "modes": [standard, realtime, planner],
        "defaults": { "engine": DEFAULT_VOICE_ENGINE, "hearing": DEFAULT_PIPELINE_HEARING, "brain": DEFAULT_PIPELINE_BRAIN, "elevenVoiceId": eleven.default },
    })
}
