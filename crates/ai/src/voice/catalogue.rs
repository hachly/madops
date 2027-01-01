// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::shared::js::trim as js_trim;
use serde_json::{Map, Value, json};

use crate::agents::definition::{DEFAULT_PIPELINE_BRAIN, DEFAULT_PIPELINE_HEARING, DEFAULT_VOICE_ENGINE, NEW_AGENTS_START_ON_RECOMMENDED_PARTS, PIPELINE_HEARING, PIPELINES, RECOMMENDED_BRAIN, RECOMMENDED_ENGINE, RECOMMENDED_HEARING, VOICE_ENGINES};
use crate::models::{ListedModel, model_name};
use crate::voice::parts::{LiveModel, Models, OWN_VOICE, PLANNER, Partner, as_opened, brain_named, is_live, is_partner, is_pipeline, makers_longest, minute_prices, money, named, usual_level};
use crate::voice::voices::VOICES;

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

pub fn mode_name(engine: &str) -> &'static str {
    match engine {
        PLANNER => "Talker and planner",
        _ if is_pipeline(engine) => "Standard",
        _ => "Realtime",
    }
}

fn partner_words(p: &Partner) -> &'static str {
    match p.maker.as_str() {
        "openai" => "OpenAI's voice model, with a GPT model thinking behind it.",
        "meta" => "Meta's voice model, with a Muse model thinking behind it.",
        "phonic" => "Phonic's realtime voice model.",
        _ => "Fish Audio's realtime voice agent.",
    }
}

pub const FLUX_LANGUAGES: [&str; 26] = ["ar", "bn", "cmn", "de", "en", "es", "fr", "gu", "hi", "id", "it", "ja", "kn", "ko", "mr", "nl", "pl", "pt", "ro", "ru", "ta", "te", "th", "tr", "uk", "vi"];

pub fn hearing_of(hearing: &str, on_key: bool) -> (&'static str, &'static str) {
    match hearing {
        "fish-transcribe" => ("Fish Transcribe Stream 2", "Fish Audio's streaming speech recognition."),
        "elevenlabs-scribe" => ("ElevenLabs Scribe v3 Live", "ElevenLabs' streaming speech recognition."),
        "gemini-transcribe" if on_key => ("Gemini Transcribe Live 1", "Google's Gemini transcription."),
        "deepgram-flux" => ("Deepgram Flux", "Hears the caller and when they have finished, so replies come sooner."),
        "chirp-3" => ("Chirp 3", "Google's streaming speech recognition."),
        _ => ("Gemini 3.5 Transcribe Live", "Google's Gemini transcription."),
    }
}

fn brain_words(brain: &str) -> Option<&'static str> {
    if brain.contains("flash-lite") {
        Some("The fastest.")
    } else {
        brain.contains("flash").then_some("Fast and capable.")
    }
}

fn level_words(level: &str) -> (&'static str, &'static str) {
    match level {
        "minimal" => ("Minimal", "The quickest replies, for simple questions."),
        "low" => ("Low", "Quick and careful, for booking and most calls."),
        "medium" => ("Medium", "Works things out, for calls with several steps."),
        _ => ("High", "The most careful, and the slowest to reply."),
    }
}

const ELEVENLABS: [(&str, &str, &str, &str); 2] = [
    ("pipeline-elevenlabs-v4-turbo", "elevenlabs-v4-turbo", "ElevenLabs v4 Turbo", "ElevenLabs' fast voices, made for live calls."),
    ("pipeline-elevenlabs-v4", "elevenlabs-v4", "ElevenLabs v4", "ElevenLabs' richest voices; a little slower to start."),
];

const GEMINI_TTS: [(&str, &str, &str, &str); 2] = [
    ("pipeline-gemini-flash-tts", "gemini-flash-tts", "Gemini 3.8 Flash TTS", "Google's best-rated voice model."),
    ("pipeline-gemini-tts", "gemini-tts", "Gemini 3.8 Flash-Lite TTS", "Google's newest voice model, made for live calls."),
];

fn sound_of(labels: &[(String, String)]) -> Option<String> {
    let mut words: Vec<String> = Vec::new();
    for key in ["accent", "gender", "age", "use_case", "use case"] {
        let word = labels.iter().find(|(k, _)| k == key).map(|(_, v)| js_trim(v).to_owned()).unwrap_or_default();
        if !word.is_empty() && !words.contains(&word) {
            words.push(word);
        }
    }
    sentence(&words.join(", "))
}

fn sentence(text: &str) -> Option<String> {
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

    fn voice_picker(&self) -> Value {
        json!({ "id": "voice", "name": "Voice", "options": self.voices(None), "note": null })
    }

    fn thinking_picker(&self, levels: &[String]) -> Option<Value> {
        let usual = usual_level(levels)?;
        let options: Vec<Value> = levels
            .iter()
            .map(|level| {
                let (name, description) = level_words(level);
                Value::Object(recommended(self.leaf(level, name, Some(description), json!({ "thinking": level }), None), level == usual))
            })
            .collect();
        Some(json!({ "id": "thinking", "name": "Thinking", "options": options, "note": null }))
    }

    fn partner_voices(&self, partner: &Partner) -> Option<Value> {
        let options: Vec<Value> = partner
            .voices
            .iter()
            .map(|v| {
                let mut leaf = self.leaf(&v.id, &v.name, v.sound.as_deref().and_then(sentence).as_deref(), json!({ "talkerVoiceId": v.id }), None);
                leaf.insert("languages".into(), json!(v.languages));
                leaf.insert("sample".into(), json!(false));
                Value::Object(leaf)
            })
            .collect();
        (!options.is_empty()).then(|| json!({ "id": "voice", "name": "Voice", "options": options, "note": null }))
    }

    fn brain_picker(&self, name: &str, brains: &[ListedModel], first: &str) -> Value {
        let options: Vec<Value> = brains
            .iter()
            .map(|m| {
                let mut option = recommended(self.leaf(&m.id, &m.name, brain_words(&m.id), json!({ "brain": m.id }), Some(&m.id)), m.id == first);
                option.insert("pickers".into(), Value::Array(self.thinking_picker(&m.levels).into_iter().collect()));
                Value::Object(option)
            })
            .collect();
        json!({ "id": "brain", "name": name, "options": options, "note": null })
    }

    fn mode(&self, id: &str, words: (&str, &str), engines: &[String], tag: Option<&str>, pickers: Vec<Value>, set: Value) -> Value {
        let mut out = self.leaf(id, words.0, Some(words.1), set, None);
        out.insert("available".into(), json!(engines.iter().any(|e| self.why(e).is_none())));
        out.insert("tag".into(), json!(tag));
        out.insert("engines".into(), json!(engines));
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

pub fn catalogue(off: &[(String, String)], models: &Models, eleven: &ElevenVoices, saved: &Value) -> Value {
    let now = models.runs(saved);
    let mut off = off.to_vec();
    off.extend(now.instead.clone());
    let o = Off(&off);
    let engine = saved["engine"].as_str().unwrap_or(DEFAULT_VOICE_ENGINE);
    let eleven_voices: Vec<Value> = eleven
        .voices
        .iter()
        .map(|(id, name, labels)| {
            let mut leaf = o.leaf(id, name, sound_of(labels).as_deref(), json!({ "elevenVoiceId": id }), None);
            leaf.insert("sample".into(), json!(false));
            Value::Object(leaf)
        })
        .collect();
    let listening: Vec<Value> = PIPELINE_HEARING
        .iter()
        .map(|h| {
            let (name, description) = hearing_of(h, models.on_key());
            let mut option = recommended(o.leaf(h, name, Some(description), json!({ "hearing": h }), Some(h)), *h == RECOMMENDED_HEARING);
            if *h == "deepgram-flux" {
                option.insert("languages".into(), json!(FLUX_LANGUAGES));
            }
            if ["fish-transcribe", "elevenlabs-scribe", "deepgram-flux"].contains(h) {
                option.insert("fallsBack".into(), json!(true));
            }
            Value::Object(option)
        })
        .collect();
    let with_saved = |offered: &[ListedModel]| {
        let saved = saved["brain"].as_str().filter(|id| !offered.iter().any(|m| m.id == *id) && (now.brain.as_deref() == Some(id) || off.iter().any(|(gone, _)| gone == id)));
        offered.iter().cloned().chain(saved.map(brain_named)).collect::<Vec<_>>()
    };
    let brains = if is_partner(engine) { models.brains().to_vec() } else { with_saved(models.brains()) };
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
    let mut fish = o.leaf("fish", "Fish S3 Pro", Some("A voice from Fish Audio's library."), json!({ "engine": "pipeline-fish" }), Some("pipeline-fish"));
    fish.insert("pickers".into(), json!([{ "id": "voice", "name": "Voice", "options": [], "note": "Voice set by Fish Audio" }]));
    voice_models.push(Value::Object(fish));
    for (engine, id, name, description) in GEMINI_TTS {
        let mut gemini = o.leaf(id, name, Some(description), json!({ "engine": engine }), Some(engine));
        gemini.insert("pickers".into(), json!([{ "id": "voice", "name": "Voice", "options": o.voices(Some(engine)), "note": null }]));
        voice_models.push(Value::Object(gemini));
    }
    let mut chirp = o.leaf("chirp-3-hd", "Chirp 3 HD", Some("Google's streaming voices."), json!({ "engine": "pipeline" }), None);
    let mut voices = o.voices(Some("pipeline"));
    for (option, voice) in voices.iter_mut().zip(VOICES.iter()) {
        option["languages"] = voice.languages.iter().filter(|l| models.chirp_speaks(&voice.id, l)).cloned().collect();
    }
    chirp.insert("pickers".into(), json!([{ "id": "voice", "name": "Voice", "options": voices, "note": null }]));
    voice_models.push(Value::Object(chirp));
    let standard_set = json!({ "engine": if NEW_AGENTS_START_ON_RECOMMENDED_PARTS && o.why(RECOMMENDED_ENGINE).is_none() { RECOMMENDED_ENGINE } else { DEFAULT_VOICE_ENGINE } });
    let owned = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect::<Vec<String>>();
    let mut standard = o.mode(
        "standard",
        (mode_name(DEFAULT_VOICE_ENGINE), "Listens, thinks and speaks with three separate parts."),
        &owned(&PIPELINES),
        None,
        vec![
            json!({ "id": "listening", "name": "Listening", "options": listening, "note": null }),
            o.brain_picker("Model", &brains, RECOMMENDED_BRAIN),
            json!({ "id": "voice-model", "name": "Voice model", "options": voice_models, "note": null }),
        ],
        standard_set,
    );
    standard["oneLanguage"] = json!(true);
    let mut live = models.live().to_vec();
    let first = &live[0].clone();
    if is_live(engine) && !live.iter().any(|m| m.id == engine) {
        let levels = models.levels(engine, None).unwrap_or_else(|| now.thinking.iter().cloned().collect());
        live.push(LiveModel { levels, ..named(engine) });
    }
    let mut talkers: Vec<Value> = live
        .iter()
        .map(|m| {
            let words = if m.id.ends_with("extended-thinking") {
                "Thinks longer before it answers, and goes on talking while its tools run."
            } else if m.id == first.id && !m.vertex {
                "Google's newest realtime voice model."
            } else {
                "Google's realtime voice model."
            };
            let mut option = recommended(o.leaf(&m.id, &m.name, Some(words), json!({ "engine": m.id }), Some(&m.id)), m.id == first.id);
            let mut pickers: Vec<Value> = o.thinking_picker(&m.levels).into_iter().collect();
            pickers.push(o.voice_picker());
            option.insert("pickers".into(), Value::Array(pickers));
            Value::Object(option)
        })
        .collect();
    let mut partners = models.partners().to_vec();
    if is_partner(engine) && !partners.iter().any(|p| p.id == engine) {
        let like = models.partner(engine).map_or_else(Vec::new, |like| like.brains.clone());
        partners.push(Partner::named(engine, like));
    }
    let after_first = talkers.split_off(1);
    talkers.extend(partners.iter().map(|p| {
        let mut option = o.leaf(&p.id, &p.name, Some(partner_words(p)), json!({ "engine": p.id }), Some(&p.id));
        option.insert("oneLanguage".into(), json!(true));
        if let Some(minutes) = makers_longest(&p.id) {
            option.insert("longestMinutes".into(), json!(minutes));
        }
        let brains = if p.id == engine { with_saved(&p.brains) } else { p.brains.clone() };
        let mut pickers: Vec<Value> = brains.first().map(|first| o.brain_picker("Thinks with", &brains, &first.id)).into_iter().collect();
        pickers.extend(o.partner_voices(p));
        option.insert("pickers".into(), Value::Array(pickers));
        Value::Object(option)
    }));
    talkers.extend(after_first);
    let mut engines: Vec<String> = live.iter().map(|m| m.id.clone()).collect();
    engines.extend(partners.iter().map(|p| p.id.clone()));
    for id in VOICE_ENGINES.iter().filter(|id| **id != PLANNER && !is_pipeline(id) && (!is_partner(id) || OWN_VOICE.contains(id))) {
        if !engines.iter().any(|e| e == id) {
            engines.push((*id).to_owned());
        }
    }
    let mut start = json!({ "engine": first.id });
    if let Some(level) = usual_level(&first.levels) {
        start["thinking"] = json!(level);
    }
    let realtime = o.mode("realtime", (mode_name(&first.id), "One model hears, thinks and speaks."), &engines, Some("Realtime"), vec![json!({ "id": "model", "name": "Model", "options": talkers, "note": null })], start);
    let decides = o.brain_picker("Decides and books", &brains, RECOMMENDED_BRAIN);
    let front = |id: &str, name: &str, words: Option<&str>| {
        let mut option = recommended(o.leaf(id, name, words, json!({ "talker": id }), Some(id)), id == first.id);
        option.insert("pickers".into(), json!([decides, o.voice_picker()]));
        Value::Object(option)
    };
    let mut fronts = vec![front(&first.id, &first.name, Some("Google's newest realtime voice model."))];
    fronts.extend(saved["talker"].as_str().filter(|id| engine == PLANNER && !models.offers_talker(id)).map(|id| front(id, &model_name(id), None)));
    fronts.extend(models.fronts().map(|p| {
        let words = if p.maker == "openai" { "OpenAI's voice model." } else { "Meta's voice model." };
        let mut option = o.leaf(&p.id, &p.name, Some(words), json!({ "talker": p.id }), Some(&p.id));
        option.insert("pickers".into(), Value::Array([decides.clone()].into_iter().chain(o.partner_voices(p)).collect()));
        Value::Object(option)
    }));
    let planner = o.mode(
        "talker-planner",
        (mode_name(PLANNER), "One model keeps talking while another decides and books."),
        &owned(&[PLANNER]),
        Some("Realtime"),
        vec![json!({ "id": "talks", "name": "Talks", "options": fronts, "note": null })],
        json!({ "engine": PLANNER }),
    );
    json!({
        "modes": [standard, realtime, planner],
        "defaults": { "engine": DEFAULT_VOICE_ENGINE, "hearing": DEFAULT_PIPELINE_HEARING, "brain": DEFAULT_PIPELINE_BRAIN, "elevenVoiceId": eleven.default },
    })
}

fn each_priced(options: &mut Value, picked: &Value, see: &mut dyn FnMut(&mut Value, &Value)) {
    for option in options.as_array_mut().into_iter().flatten() {
        let mut parts = picked.clone();
        if !option["engines"].as_array().is_some_and(|engines| engines.contains(&picked["engine"])) {
            as_opened(&mut parts, &option["set"]);
        }
        see(option, &parts);
        for picker in option.get_mut("pickers").and_then(Value::as_array_mut).into_iter().flatten() {
            if ["model", "talks", "brain", "thinking", "listening", "voice-model"].iter().any(|id| picker["id"] == *id) {
                each_priced(&mut picker["options"], &parts, see);
            }
        }
    }
}

pub async fn with_prices(ctx: &Ctx, models: &Models, mut catalogue: Value, picked: &Value) -> Result<Value, Error> {
    let mut items = BTreeSet::new();
    each_priced(&mut catalogue["modes"], picked, &mut |option, parts| {
        let item = models.runs(parts).item;
        option["price"] = json!(item);
        items.insert(item);
    });
    let prices = minute_prices(ctx, &items.into_iter().collect::<Vec<_>>()).await?;
    each_priced(&mut catalogue["modes"], picked, &mut |option, _| option["price"] = money(option["price"].as_str().and_then(|item| prices.get(item))));
    Ok(catalogue)
}

fn shown(catalogue: &Value, voice: &Value) -> [(&'static str, Option<String>); 3] {
    let default = |key: &str| catalogue["defaults"][key].clone();
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let modes = list(&catalogue["modes"]);
    let mut now: Map<String, Value> = ["engine", "hearing", "brain", "elevenVoiceId"].map(|key| (key.to_owned(), default(key))).into_iter().collect();
    now.extend(voice.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), v.clone())));
    let falls_back = modes.iter().flat_map(|m| list(&m["pickers"])).flat_map(|p| list(&p["options"])).any(|o| o["fallsBack"] == true && o["available"] == false && o["set"]["engine"] == now["engine"]);
    if falls_back {
        now["engine"] = default("engine");
    }
    let mode = modes.iter().find(|m| list(&m["engines"]).contains(&now["engine"])).or_else(|| modes.iter().find(|m| m["id"] == "realtime"));
    let (mut models, mut sound): (Vec<String>, Option<String>) = (Vec::new(), None);
    let mut pickers = mode.map(|m| list(&m["pickers"])).unwrap_or_default();
    while !pickers.is_empty() {
        let picker = pickers.remove(0);
        let options = list(&picker["options"]);
        let picked = options.iter().find(|o| o["set"].as_object().is_some_and(|set| set.iter().all(|(k, v)| now.get(k) == Some(v))));
        let saved = (picker["id"] == "model" && picked.is_none()).then(|| now["engine"].as_str().map(model_name)).flatten();
        let option = picked.or_else(|| options.iter().find(|o| o["recommended"] == true)).or(options.first());
        let name = saved.or_else(|| option.and_then(|o| o["name"].as_str()).map(str::to_owned));
        match picker["id"].as_str() {
            Some("model" | "talks" | "brain") => models.extend(name),
            Some("voice") => sound = name,
            _ => {}
        }
        pickers.extend(option.map(|o| list(&o["pickers"])).unwrap_or_default());
    }
    [("mode", mode.and_then(|m| m["name"].as_str()).map(str::to_owned)), ("model", (!models.is_empty()).then(|| models.join(" + "))), ("voice", sound)]
}

pub fn moved(catalogue: &Value, before: &Value, after: &Value) -> Vec<Value> {
    shown(catalogue, before).into_iter().zip(shown(catalogue, after)).filter(|((_, from), (_, to))| to.is_some() && from != to).map(|((part, from), (_, to))| json!({ "part": part, "from": from, "to": to })).collect()
}
