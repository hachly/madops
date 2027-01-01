// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use async_trait::async_trait;
use madops_base::front::http_client::FetchOptions;
use madops_base::json::iso_ms;
use madops_base::kit::journal::TokenSource;
use madops_base::pricing::{MODEL_ITEMS, VOICE_ITEMS};
use madops_base::seams::declared::wallet::{RateMargin, RatePart, ReadFailed, SupplierRate, SupplierRates, SupplierRead};
use madops_base::context::Ctx;
use madops_base::{Platform, error::Error};
use regex::Regex;
use serde_json::{Value, json};

use crate::agents::definition::{DEFAULT_PIPELINE_HEARING, DEFAULT_VOICE_ENGINE, PIPELINE_HEARING, PIPELINES, RECOMMENDED_BRAIN};
use crate::gateway::{IMAGE_ITEM, IMAGE_MODEL, SPEECH_ITEM, VIDEO_ITEM, VIDEO_MODEL, WORDS_MODEL, pricing};
use crate::provider_http::{SendRequest, transport};

pub const LEVELS: [&str; 4] = ["minimal", "low", "medium", "high"];
pub const TEXT_LEVELS: [&str; 3] = ["low", "medium", "high"];
pub const USUAL_LEVEL: &str = "low";

#[derive(Clone, Debug, PartialEq)]
pub struct ListedModel {
    pub id: String,
    pub name: String,
    pub levels: Vec<String>,
}

impl ListedModel {
    pub fn to_value(&self) -> Value {
        json!({ "id": self.id, "name": self.name, "levels": self.levels })
    }
}

pub fn model_item(model: &str) -> String {
    format!("{MODEL_ITEMS}{model}")
}

pub fn model_name(id: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    for part in id.split('-') {
        let word = match part {
            "gpt" => "GPT".to_owned(),
            "tts" => "TTS".to_owned(),
            "elevenlabs" => "ElevenLabs".to_owned(),
            "lite" if words.last().is_some_and(|w| w == "Flash") => {
                words.pop();
                "Flash-Lite".to_owned()
            }
            _ => {
                let mut chars = part.chars();
                chars.next().map_or_else(String::new, |c| c.to_uppercase().collect::<String>() + chars.as_str())
            }
        };
        match words.last_mut() {
            Some(last) if last == "GPT" => *last = format!("GPT-{word}"),
            _ => words.push(word),
        }
    }
    words.join(" ")
}

fn version_of(id: &str) -> Option<(u32, u32)> {
    let part = id.split('-').find(|p| p.starts_with(|c: char| c.is_ascii_digit()))?;
    let (major, minor) = part.split_once('.').unwrap_or((part, "0"));
    Some((major.parse().ok()?, minor.parse().ok()?))
}

fn family_of(id: &str) -> String {
    id.split('-').map(|p| if p.starts_with(|c: char| c.is_ascii_digit()) { "#" } else { p }).collect::<Vec<_>>().join("-")
}

pub fn newest(ids: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut families: BTreeMap<String, String> = BTreeMap::new();
    for id in ids {
        let family = families.entry(family_of(&id)).or_insert_with(|| id.clone());
        if version_of(&id) > version_of(family) {
            *family = id;
        }
    }
    let leads = |id: &str| id.split('-').nth(1).is_some_and(|p| p.starts_with(|c: char| c.is_ascii_digit()));
    let newest = families.values().filter(|id| leads(id)).filter_map(|id| version_of(id)).map(|v| v.0).max().unwrap_or(0);
    let mut out: Vec<String> = families.into_values().filter(|id| !leads(id) || version_of(id).is_some_and(|v| v.0 + 1 >= newest)).collect();
    out.sort_by(|a, b| {
        let at = |id: &str| if leads(id) { version_of(id).unwrap_or((0, 0)) } else { (newest, 0) };
        at(b).cmp(&at(a)).then_with(|| a.cmp(b))
    });
    out
}

async fn priced_under(ctx: &Ctx, prefix: &str) -> Result<Vec<String>, Error> {
    match pricing(ctx) {
        Some(pricing) => pricing.imported(prefix).await,
        None => Ok(Vec::new()),
    }
}

fn whole(items: &[String]) -> Vec<String> {
    let all: BTreeSet<&str> = items.iter().map(String::as_str).collect();
    items
        .iter()
        .filter_map(|item| item.strip_suffix(".in"))
        .filter(|item| all.contains(format!("{item}.out").as_str()))
        .filter_map(|item| item.strip_prefix(MODEL_ITEMS).map(str::to_owned))
        .collect()
}

pub async fn priced_now(ctx: &Ctx, model: &str) -> Result<bool, Error> {
    let item = model_item(model);
    Ok(whole(&priced_under(ctx, &item).await?).iter().any(|m| m == model))
}

pub async fn our_text_models(ctx: &Ctx, recommended: &str) -> Result<Vec<ListedModel>, Error> {
    let mut ids = newest(whole(&priced_under(ctx, MODEL_ITEMS).await?));
    ids.retain(|id| id != recommended && id != WORDS_MODEL);
    ids.insert(0, recommended.to_owned());
    Ok(ids.into_iter().map(|id| ListedModel { name: model_name(&id), levels: TEXT_LEVELS.map(str::to_owned).to_vec(), id }).collect())
}

fn at_level(name: String, level: Option<&str>) -> String {
    level.map_or_else(|| name.clone(), |level| format!("{name}.{level}"))
}

pub fn live_item(model: &str, level: Option<&str>) -> String {
    at_level(format!("{VOICE_ITEMS}{model}"), level)
}

pub fn standard_item(brain: &str, level: Option<&str>) -> String {
    standard_item_with(DEFAULT_PIPELINE_HEARING, DEFAULT_VOICE_ENGINE, brain, level)
}

pub fn standard_item_with(hearing: &str, engine: &str, brain: &str, level: Option<&str>) -> String {
    let hears = match hearing {
        DEFAULT_PIPELINE_HEARING => "",
        "deepgram-flux" => "flux",
        "elevenlabs-scribe" => "scribe",
        "gemini-transcribe" => "gemini",
        "fish-transcribe" => "fish",
        other => other,
    };
    let speaks = match engine {
        DEFAULT_VOICE_ENGINE => "",
        "pipeline-elevenlabs-v4" => "v4",
        "pipeline-elevenlabs-v4-turbo" => "v4t",
        "pipeline-gemini-tts" => "gtts",
        "pipeline-gemini-flash-tts" => "gflash",
        "pipeline-fish" => "fish",
        other => other,
    };
    let parts = ["standard", hears, brain, speaks].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>();
    at_level(format!("{VOICE_ITEMS}{}", parts.join(".")), level)
}

pub fn planner_item(brain: &str, level: Option<&str>) -> String {
    at_level(format!("{VOICE_ITEMS}planner.{brain}"), level)
}

pub fn partner_item(voice: &str, brain: &str, level: Option<&str>) -> String {
    at_level(format!("{VOICE_ITEMS}{voice}.{brain}"), level)
}

pub fn partner_planner_item(voice: &str, brain: &str, level: Option<&str>) -> String {
    at_level(format!("{VOICE_ITEMS}planner.{}.{brain}", voice.replace("-realtime-voice", "")), level)
}

pub async fn priced_voice_items(ctx: &Ctx) -> Result<BTreeSet<String>, Error> {
    Ok(priced_under(ctx, VOICE_ITEMS).await?.into_iter().collect())
}

const VERTEX_PRICES: &str = "C7E2-9256-1C43";
const GEMINI_PRICES: &str = "AEFD-7695-64FA";
const SPEECH_PRICES: &str = "02DA-B362-D983";
const TEXT_SCOPE: &str = "text-models";
const MEDIA_SCOPE: &str = "media-models";
const VOICE_SCOPE: &str = "voice-models";
const STANDARD_SCOPE: &str = "standard-voices";
const PER: i64 = 1_000;

#[derive(Clone, Copy, Debug, Default)]
struct Tokens {
    input: Option<i64>,
    output: Option<i64>,
    cached: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Live {
    text: Tokens,
    audio: Tokens,
}

fn is_call_model(id: &str) -> bool {
    id.contains("live") && !["translate", "transcribe", "robotics", "duplex", "native-audio", "preview"].iter().any(|other| id.contains(other))
}

fn is_text_model(id: &str) -> bool {
    !["image", "banana", "omni", "robotics", "cyber", "tuned", "decision", "embedding", "tts", "live", "audio", "computer", "transcribe"].iter().any(|other| id.contains(other))
}

fn slug(name: &str) -> String {
    name.trim().to_lowercase().replace(' ', "-")
}

fn unit_price(sku: &Value) -> Option<i64> {
    let expression = &sku["pricingInfo"].as_array()?.last()?["pricingExpression"];
    let tiers = expression["tieredRates"].as_array()?;
    let tier = match tiers.as_slice() {
        [tier] => tier,
        [free, tier] if free["unitPrice"]["units"].as_str().unwrap_or("0") == "0" && free["unitPrice"]["nanos"].as_i64().unwrap_or(0) == 0 => tier,
        _ => return None,
    };
    if expression["usageUnit"] != "count" || tier["unitPrice"]["currencyCode"] != "USD" {
        return None;
    }
    let units = tier["unitPrice"]["units"].as_str().and_then(|u| u.parse::<i64>().ok()).unwrap_or(0);
    Some(units * 1_000_000_000 + tier["unitPrice"]["nanos"].as_i64().unwrap_or(0)).filter(|n| *n > 0)
}

fn vertex_text(skus: &[Value], global: bool) -> BTreeMap<String, Tokens> {
    static NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(Gemini [A-Za-z0-9. ]+?) (Global|Regional) (?:Text|Multimodal) (Input|Output)( Caching(?: Read)?)?(?: Online)?(?:(?: -)?(?: Online)? Predictions)?$").expect("pattern"));
    let mut out: BTreeMap<String, Tokens> = BTreeMap::new();
    for sku in skus {
        let Some(said) = sku["description"].as_str().and_then(|d| NAME.captures(d)) else { continue };
        if (&said[2] == "Global") != global {
            continue;
        }
        let Some(price) = unit_price(sku) else { continue };
        let model = out.entry(slug(&said[1])).or_default();
        match (&said[3], said.get(4).is_some()) {
            ("Input", true) => model.cached = Some(price),
            ("Input", false) => model.input = Some(price),
            (_, false) => model.output = Some(price),
            _ => {}
        }
    }
    out
}

fn gemini_live(skus: &[Value]) -> BTreeMap<String, Live> {
    static NAME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^Bidi(?: generate content (?P<side>cached input|input|output) token count (?P<model>gemini [a-z0-9. ]+) (?P<form>text|audio)|_generate_content (?P<form2>text|audio) (?P<side2>input|output) token count for (?P<model2>gemini-[a-z0-9.-]+))$").expect("pattern")
    });
    let mut out: BTreeMap<String, Live> = BTreeMap::new();
    for sku in skus {
        let Some(said) = sku["description"].as_str().and_then(|d| NAME.captures(d)) else { continue };
        let Some(price) = unit_price(sku) else { continue };
        let part = |a: &str, b: &str| said.name(a).or_else(|| said.name(b)).map_or("", |m| m.as_str());
        let model = slug(part("model", "model2"));
        if !is_call_model(&model) {
            continue;
        }
        let model = out.entry(model).or_default();
        let side = if part("form", "form2") == "audio" { &mut model.audio } else { &mut model.text };
        match part("side", "side2") {
            "input" => side.input = Some(price),
            "output" => side.output = Some(price),
            _ => side.cached = Some(price),
        }
    }
    out
}

fn words_model(skus: &[Value]) -> Tokens {
    let named = WORDS_MODEL.replace('-', "_");
    let price = |what: &str| skus.iter().find(|sku| sku["description"] == format!("Generate_content {what} token count for {named}")).and_then(unit_price);
    Tokens { input: price("audio input"), output: price("text output"), cached: None }
}

const PICTURE: (i64, i64) = (1_120, 950);
const VIDEO_SECOND: (i64, i64) = (5_792, 100);

fn media_prices(vertex: &[Value], speech: &[Value], global: bool) -> Result<Vec<(&'static str, &'static str, String, Vec<(&'static str, i64)>, Option<f64>)>, Error> {
    let price = |list: &[Value], name: &str| {
        list.iter().find(|sku| sku["description"].as_str().is_some_and(|d| d.trim() == name)).and_then(unit_price).ok_or_else(|| Error::other(format!("Google's price list has no price for {name}")))
    };
    let made = |model: &str, place: &str, what: &str, (tokens, thoughts): (i64, i64)| {
        let named = model_name(model.trim_end_matches("-flash"));
        let cost = |what: &str, tokens: i64| price(vertex, &format!("{named} {place} {what} Output - Online Predictions")).map(|nanos| (tokens * nanos + 999) / 1_000);
        Ok::<_, Error>(vec![("what it makes", cost(what, tokens)?), ("thinking", cost("Text", thoughts)?)])
    };
    Ok(vec![
        (IMAGE_ITEM, "picture", model_name(IMAGE_MODEL), made(IMAGE_MODEL, if global { "Global" } else { "Regional" }, "Image", PICTURE)?, None),
        (VIDEO_ITEM, "second", model_name(VIDEO_MODEL), made(VIDEO_MODEL, "Global", "Video", VIDEO_SECOND)?, None),
        (SPEECH_ITEM, "character", "Spoken answers".to_owned(), vec![("characters", price(speech, "Count of characters for Chirp3-HD voices")?)], Some(PER as f64)),
    ])
}

#[derive(Clone, Copy)]
struct Use {
    read: i64,
    reread: i64,
    wrote: i64,
}

fn talking(level: &str) -> (Use, Use) {
    match level {
        "minimal" => (Use { read: 3_512, reread: 957, wrote: 759 }, Use { read: 23_560, reread: 7_006, wrote: 1_347 }),
        "low" => (Use { read: 5_212, reread: 1_179, wrote: 735 }, Use { read: 31_078, reread: 1_010, wrote: 6_216 }),
        "medium" => (Use { read: 4_236, reread: 0, wrote: 726 }, Use { read: 46_161, reread: 0, wrote: 7_602 }),
        _ => (Use { read: 3_802, reread: 0, wrote: 607 }, Use { read: 70_332, reread: 0, wrote: 8_813 }),
    }
}
const FRONT: (Use, Use) = (Use { read: 5_096, reread: 755, wrote: 782 }, Use { read: 34_980, reread: 1_081, wrote: 6_874 });
const PLANNING: Use = Use { read: 20_146, reread: 2_415, wrote: 191 };
const ANSWERING: Use = Use { read: 16_618, reread: 15_573, wrote: 217 };
const SPOKEN: i64 = 425;

fn brain_thoughts(level: &str) -> i64 {
    match level {
        "minimal" => 0,
        "low" => 400,
        "medium" => 1_500,
        _ => 4_500,
    }
}

impl Tokens {
    fn thinking(&self, used: Use, level: &str) -> i64 {
        self.micros(Use { wrote: used.wrote + brain_thoughts(level), ..used })
    }

    fn micros(&self, used: Use) -> i64 {
        let read = self.input.unwrap_or(0);
        (used.read * read + used.reread * self.cached.unwrap_or(read) + used.wrote * self.output.unwrap_or(0) + 999) / 1_000
    }
}

impl Live {
    fn micros(&self, (audio, text): (Use, Use)) -> i64 {
        self.audio.micros(audio) + self.text.micros(text)
    }
}

struct Minute {
    item: String,
    label: String,
    parts: Vec<(&'static str, i64)>,
}

#[derive(Default)]
struct Partners {
    voices: BTreeMap<String, i64>,
    brains: BTreeMap<String, (String, Tokens)>,
    makers: BTreeMap<String, String>,
}

impl Partners {
    fn of(items: &Value) -> Self {
        let mut out = Self::default();
        for (item, line) in items.as_object().into_iter().flatten() {
            let Some((id, part)) = item.strip_prefix("ai.partner.").and_then(|rest| rest.rsplit_once('.')) else { continue };
            let (Some(cost), Some(maker)) = (line["cost"].as_str().and_then(|c| c.parse::<i64>().ok()), line["provider"].as_str()) else { continue };
            if part == "minute" {
                out.voices.insert(id.to_owned(), cost);
                out.makers.insert(id.to_owned(), maker.to_owned());
                continue;
            }
            let tokens = &mut out.brains.entry(id.to_owned()).or_insert_with(|| (maker.to_owned(), Tokens::default())).1;
            match part {
                "in" => tokens.input = Some(cost),
                "out" => tokens.output = Some(cost),
                _ => tokens.cached = Some(cost),
            }
        }
        out
    }

    fn minutes(&self, text: &BTreeMap<String, Tokens>) -> Vec<Minute> {
        let mut out = Vec::new();
        for (voice, minute) in &self.voices {
            let name = model_name(voice);
            if !self.brains.values().any(|(maker, _)| self.makers.get(voice) == Some(maker)) {
                out.push(Minute { item: live_item(voice, None), label: format!("{name} call"), parts: vec![("talking", *minute)] });
                continue;
            }
            let own = self.brains.iter().filter(|(_, (maker, _))| self.makers.get(voice) == Some(maker));
            for (brain, price, item) in own.map(|(id, (_, price))| (id, price, partner_item as fn(&str, &str, Option<&str>) -> String)).chain(text.iter().map(|(id, price)| (id, price, partner_planner_item as _))) {
                for level in LEVELS {
                    out.push(Minute { item: item(voice, brain, Some(level)), label: format!("{name} call with {}, {level} thinking", model_name(brain)), parts: vec![("talking", *minute), ("the model behind the voice", price.thinking(PLANNING, level))] });
                }
            }
        }
        out
    }
}

struct Standard {
    hearing: Vec<(&'static str, i64)>,
    speaking: Vec<(&'static str, i64)>,
}

impl Standard {
    fn of(items: &Value) -> Result<Self, Error> {
        let hearing = PIPELINE_HEARING.into_iter().map(|id| Ok((id, listed_cost(items, &format!("ai.hearing.{id}"))?)));
        let speaking = PIPELINES.into_iter().map(|id| Ok((id, (listed_cost(items, &format!("ai.speaking.{id}"))? * SPOKEN + 999) / 1_000)));
        Ok(Self { hearing: hearing.collect::<Result<_, Error>>()?, speaking: speaking.collect::<Result<_, Error>>()? })
    }

    fn minutes(&self, text: &BTreeMap<String, Tokens>) -> Vec<Minute> {
        let mut out = Vec::new();
        for (id, price) in text {
            for level in TEXT_LEVELS {
                for (hearing, hears) in &self.hearing {
                    for (engine, speaks) in &self.speaking {
                        out.push(Minute {
                            item: standard_item_with(hearing, engine, id, Some(level)),
                            label: format!("Call on {} + {} + {}, {level} thinking", model_name(hearing), model_name(id), model_name(engine.strip_prefix("pipeline-").unwrap_or("chirp-3-HD"))),
                            parts: vec![("hearing", *hears), ("thinking", price.thinking(ANSWERING, level)), ("speaking", *speaks)],
                        });
                    }
                }
            }
        }
        out.retain(|minute| minute.item.len() <= 64);
        out
    }
}

fn listed_cost(items: &Value, item: &str) -> Result<i64, Error> {
    items[item]["cost"].as_str().and_then(|cost| cost.parse().ok()).ok_or_else(|| Error::other(format!("the price list has no {item}")))
}

fn call_minutes(text: &BTreeMap<String, Tokens>, live: &BTreeMap<String, Live>) -> Vec<Minute> {
    let mut out = Vec::new();
    for (id, price) in live {
        let name = model_name(id);
        let unset = if id.ends_with("thinking") { "low" } else { "minimal" };
        out.push(Minute { item: live_item(id, None), label: format!("{name} call"), parts: vec![("talking", price.micros(talking(unset)))] });
        for level in LEVELS {
            out.push(Minute { item: live_item(id, Some(level)), label: format!("{name} call, {level} thinking"), parts: vec![("talking and thinking", price.micros(talking(level)))] });
        }
    }
    let front = newest(live.keys().cloned()).iter().filter_map(|id| live.get(id)).map(|price| price.micros(FRONT)).max();
    for (id, price) in text {
        for level in TEXT_LEVELS {
            if let Some(front) = front {
                out.push(Minute { item: planner_item(id, Some(level)), label: format!("Call planned by {}, {level} thinking", model_name(id)), parts: vec![("talking", front), ("planning", price.thinking(PLANNING, level))] });
            }
        }
    }
    out
}

pub struct GoogleModels {
    platform: Platform,
    global: bool,
    token: TokenSource,
    send: SendRequest,
}

impl GoogleModels {
    pub fn new(platform: Platform, regions: &[String]) -> Self {
        Self { global: regions.first().is_none_or(|region| region == "global"), token: crate::adapters::google::credentials(&platform), send: transport(), platform }
    }

    async fn pages(&self, url: &str, list: &str) -> Result<Vec<Value>, Error> {
        let mut out = Vec::new();
        let mut page = String::new();
        loop {
            let bearer = (self.token)().await?;
            let options = FetchOptions { headers: vec![("authorization".into(), format!("Bearer {bearer}"))], timeout_ms: Some(60_000), ..FetchOptions::default() };
            let answer = (self.send)(format!("{url}{page}"), options).await.map_err(|e| Error::other(e.to_string()))?;
            let body: Value = serde_json::from_slice(&answer.body).unwrap_or_default();
            if !(200..300).contains(&answer.status) {
                return Err(Error::other(format!("Google answered {}: {}", answer.status, body["error"]["message"].as_str().unwrap_or_default())));
            }
            out.extend(body[list].as_array().cloned().unwrap_or_default());
            match body["nextPageToken"].as_str().filter(|token| !token.is_empty()) {
                Some(token) => page = format!("&pageToken={}", madops_base::js::encode_uri_component(token)),
                None => return Ok(out),
            }
        }
    }

    async fn prices(&self, service: &str) -> Result<Vec<Value>, Error> {
        self.pages(&format!("https://cloudbilling.googleapis.com/v1/services/{service}/skus?currencyCode=USD&pageSize=5000"), "skus").await
    }

    async fn text(&self, skus: &[Value]) -> Result<BTreeMap<String, Tokens>, Error> {
        let served = self.pages("https://aiplatform.googleapis.com/v1beta1/publishers/google/models?pageSize=200", "publisherModels").await?;
        let served: BTreeSet<&str> = served.iter().filter(|m| m["launchStage"] == "GA").filter_map(|m| m["name"].as_str()?.rsplit('/').next()).collect();
        let mut priced = vertex_text(skus, self.global);
        priced.retain(|id, price| is_text_model(id) && served.contains(id.as_str()) && price.input.is_some() && price.output.is_some());
        if priced.is_empty() { Err(Error::other("no text model Google serves has a price this server can read")) } else { Ok(priced) }
    }

    async fn live(&self) -> Result<(BTreeMap<String, Live>, Tokens), Error> {
        let skus = self.prices(GEMINI_PRICES).await?;
        let mut priced = gemini_live(&skus);
        priced.retain(|_, price| price.audio.input.is_some() && price.audio.output.is_some() && price.text.output.is_some());
        if priced.is_empty() { Err(Error::other("no live model Google serves has a price this server can read")) } else { Ok((priced, words_model(&skus))) }
    }

    fn listed(&self) -> Result<Value, Error> {
        Ok(madops_base::pricing::price_list_from(&self.platform.env, self.platform.env("MADOS_ENVIRONMENT").unwrap_or("local"), None)?.book["items"].take())
    }
}

#[async_trait]
impl SupplierRates for GoogleModels {
    fn provider(&self) -> &str {
        "vertex"
    }

    fn expects(&self) -> Vec<String> {
        PIPELINE_HEARING.into_iter().flat_map(|hearing| PIPELINES.map(|engine| standard_item_with(hearing, engine, RECOMMENDED_BRAIN, Some(USUAL_LEVEL)))).collect()
    }

    async fn read(&self) -> Result<SupplierRead, Error> {
        let now = self.platform.now();
        let at = iso_ms(now);
        let read_at = chrono::DateTime::from_timestamp_millis(now).ok_or_else(|| Error::other("Invalid time value"))?;
        let mut read = SupplierRead { provider: self.provider().to_owned(), read_at, rates: vec![], complete: vec![], unpriced: vec![], failed: vec![] };
        let (vertex, live, speech) = futures::join!(self.prices(VERTEX_PRICES), self.live(), self.prices(SPEECH_PRICES));
        let text = match &vertex {
            Ok(skus) => self.text(skus).await,
            Err(error) => Err(Error::other(error.to_string())),
        };
        let media = match (&vertex, &speech) {
            (Ok(vertex), Ok(speech)) => media_prices(vertex, speech, self.global),
            (Err(error), _) | (_, Err(error)) => Err(Error::other(error.to_string())),
        };
        let rate = |item: String, per: Option<f64>, unit: &str, label: String, scope: &str, parts: Vec<(&str, i64)>| SupplierRate {
            item,
            cost: parts.iter().map(|(_, amount)| amount).sum(),
            per,
            margin: RateMargin::Ai,
            unit: unit.to_owned(),
            currency: "USD".to_owned(),
            label,
            scope: scope.to_owned(),
            route: None,
            parts: parts.into_iter().map(|(what, amount)| RatePart { amount, what: what.to_owned(), source: "Google Cloud price list".to_owned(), at: at.clone() }).collect(),
        };
        match &text {
            Ok(text) => {
                for (id, price) in text {
                    let name = model_name(id);
                    for (part, what, nanos) in [("in", "read", price.input), ("out", "written", price.output), ("cached", "read again", price.cached)] {
                        if let Some(nanos) = nanos {
                            read.rates.push(rate(format!("{}.{part}", model_item(id)), Some(PER as f64), "token", format!("{name}, tokens {what}"), TEXT_SCOPE, vec![("tokens", nanos)]));
                        }
                    }
                }
                read.complete.push(TEXT_SCOPE.to_owned());
            }
            Err(error) => read.failed.push(ReadFailed { scope: TEXT_SCOPE.to_owned(), why: error.to_string() }),
        }
        match media {
            Ok(prices) => {
                for (item, unit, label, parts, per) in prices {
                    read.rates.push(rate(item.to_owned(), per, unit, label, MEDIA_SCOPE, parts));
                }
                read.complete.push(MEDIA_SCOPE.to_owned());
            }
            Err(error) => read.failed.push(ReadFailed { scope: MEDIA_SCOPE.to_owned(), why: error.to_string() }),
        }
        match (&text, &live) {
            (Ok(text), Ok((live, words))) => {
                let listed = self.listed()?;
                for minute in call_minutes(text, live).into_iter().chain(Partners::of(&listed).minutes(text)) {
                    read.rates.push(rate(minute.item, None, "minute", minute.label, VOICE_SCOPE, minute.parts));
                }
                if let (Some(input), Some(output)) = (words.input, words.output) {
                    let name = model_name(WORDS_MODEL);
                    for (part, what, nanos) in [("in", "heard", input), ("out", "written", output)] {
                        read.rates.push(rate(format!("{}.{part}", model_item(WORDS_MODEL)), Some(PER as f64), "token", format!("{name}, tokens {what}"), VOICE_SCOPE, vec![("tokens", nanos)]));
                    }
                }
                read.complete.push(VOICE_SCOPE.to_owned());
            }
            (Err(error), _) | (_, Err(error)) => read.failed.push(ReadFailed { scope: VOICE_SCOPE.to_owned(), why: error.to_string() }),
        }
        match &text {
            Ok(text) => {
                for minute in Standard::of(&self.listed()?)?.minutes(text) {
                    read.rates.push(rate(minute.item, None, "minute", minute.label, STANDARD_SCOPE, minute.parts));
                }
                read.complete.push(STANDARD_SCOPE.to_owned());
            }
            Err(error) => read.failed.push(ReadFailed { scope: STANDARD_SCOPE.to_owned(), why: error.to_string() }),
        }
        Ok(read)
    }
}
