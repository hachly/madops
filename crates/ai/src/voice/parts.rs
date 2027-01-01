// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::reservations::Reservations;
use madops_base::seams::declared::wallet::UnitsAsk;
use serde_json::{Value, json};

use crate::agents::definition::{DEFAULT_PIPELINE_BRAIN, DEFAULT_PIPELINE_HEARING, DEFAULT_VOICE_ENGINE, PIPELINE_BRAINS, PIPELINES, RECOMMENDED_BRAIN, VOICE_ENGINES};
use crate::gateway::{VOICE_ITEM, pricing};
use crate::models::{LEVELS, ListedModel, TEXT_LEVELS, USUAL_LEVEL, live_item, model_name, newest, our_text_models, partner_item, partner_planner_item, planner_item, priced_voice_items, standard_item, standard_item_with};
use crate::ports::RoomsPort;
use crate::voice::catalogue::FLUX_LANGUAGES;

pub const PLANNER: &str = "gemini-planner";
const PARTNERS: [(&str, &str); 5] = [("gpt-live", "openai"), ("phonic", "phonic"), ("muse-realtime-voice", "meta"), ("fish-live", "fish"), ("fish-realtime", "fish")];
pub const OWN_VOICE: [&str; 3] = ["phonic", "fish-live", "fish-realtime"];
pub fn makers_longest(engine: &str) -> Option<i64> {
    match engine {
        "fish-live" | "fish-realtime" => Some(60),
        "phonic" => Some(120),
        _ => None,
    }
}
const UNLISTED: [&str; 2] = ["phonic", "fish-live"];
pub const EVERY_SERVER: &str = "gemini-3.8-live";
const ON_VERTEX: [&str; 2] = [EVERY_SERVER, "gemini-2.5-flash-native-audio"];
const LIVE_LEVEL: &str = "low";
pub const ENGINES: &str = "engines";
const PRICE_LIST: &str = "voice-models";

pub type Money = (i64, String);

#[derive(Clone, Debug, PartialEq)]
pub struct LiveModel {
    pub id: String,
    pub name: String,
    pub levels: Vec<String>,
    pub vertex: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PartnerVoice {
    pub id: String,
    pub name: String,
    pub languages: Vec<String>,
    pub sound: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Partner {
    pub id: String,
    pub name: String,
    pub maker: String,
    pub brains: Vec<ListedModel>,
    pub voices: Vec<PartnerVoice>,
}

impl Partner {
    fn of(m: &Value) -> Option<Self> {
        let words = |v: &Value| v.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>();
        let list = |key: &str| m[key].as_array().cloned().unwrap_or_default();
        let ours = |l: String| if base_of(&l) == "zh" { "cmn".to_owned() } else { l };
        Some(Self {
            id: m["id"].as_str()?.to_owned(),
            name: m["name"].as_str()?.to_owned(),
            maker: m["maker"].as_str()?.to_owned(),
            brains: list("brains")
                .iter()
                .filter_map(|b| Some(ListedModel { id: b["id"].as_str()?.to_owned(), name: b["name"].as_str()?.to_owned(), levels: words(&b["levels"]).into_iter().filter(|l| LEVELS.contains(&l.as_str())).collect() }))
                .collect(),
            voices: list("voices")
                .iter()
                .filter_map(|v| Some(PartnerVoice { id: v["id"].as_str()?.to_owned(), name: v["name"].as_str()?.to_owned(), languages: words(&v["languages"]).into_iter().map(ours).collect(), sound: v["sound"].as_str().map(str::to_owned) }))
                .collect(),
        })
    }

    pub fn named(id: &str, brains: Vec<ListedModel>) -> Self {
        let maker = family_at(id).map_or("", |at| PARTNERS[at].1);
        Self { id: id.to_owned(), name: model_name(id), maker: maker.to_owned(), brains, voices: Vec::new() }
    }

    pub fn speaks(&self, language: &str) -> bool {
        self.voices.iter().any(|v| v.languages.iter().any(|l| base_of(l) == base_of(language)))
    }

    pub fn brain(&self, picked: Option<&str>) -> Option<&ListedModel> {
        self.brains.iter().find(|b| picked == Some(b.id.as_str())).or(self.brains.first())
    }
}

fn base_of(language: &str) -> String {
    language.split('-').next().unwrap_or_default().to_ascii_lowercase()
}

fn family_at(engine: &str) -> Option<usize> {
    PARTNERS.iter().position(|(family, _)| engine.starts_with(family))
}

pub fn is_partner(engine: &str) -> bool {
    family_at(engine).is_some()
}

pub fn is_pipeline(engine: &str) -> bool {
    engine.starts_with("pipeline")
}

pub fn is_live(engine: &str) -> bool {
    !is_pipeline(engine) && engine != PLANNER && !is_partner(engine)
}

pub fn usual_level(levels: &[String]) -> Option<&str> {
    let has = |usual: &str| levels.iter().find(|level| *level == usual);
    has(LIVE_LEVEL).or(has(USUAL_LEVEL)).or(levels.first()).map(String::as_str)
}

fn level_in(levels: &[String], saved: Option<&str>) -> Option<String> {
    saved.filter(|level| levels.iter().any(|l| l == level)).or(usual_level(levels)).map(str::to_owned)
}

fn item_of(engine: &str, hearing: Option<&str>, talker: Option<&str>, brain: Option<&str>, level: Option<&str>) -> String {
    match (brain, talker.filter(|id| is_partner(id))) {
        (Some(brain), Some(talker)) if engine == PLANNER => partner_planner_item(talker, brain, level),
        (Some(brain), None) if engine == PLANNER => planner_item(brain, level),
        (Some(brain), _) if is_pipeline(engine) => standard_item_with(hearing.unwrap_or(DEFAULT_PIPELINE_HEARING), engine, brain, level),
        (Some(brain), _) => partner_item(engine, brain, level),
        (None, _) => live_item(engine, level),
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Runs {
    pub engine: String,
    pub hearing: Option<String>,
    pub brain: Option<String>,
    pub thinking: Option<String>,
    pub live: Option<LiveModel>,
    pub talker: Option<String>,
    pub item: String,
    pub instead: Option<(String, String)>,
}

impl Runs {
    pub fn talks(&self) -> &str {
        self.talker.as_deref().or(self.live.as_ref().map(|live| live.id.as_str())).unwrap_or(&self.engine)
    }

    pub fn parts(&self) -> Value {
        json!({
            "engine": self.engine,
            "hearing": self.hearing,
            "brain": self.brain,
            "thinking": self.thinking,
            "talker": (self.engine == PLANNER).then(|| self.talks()),
            "liveModel": self.live.as_ref().map(|live| json!({ "id": live.id, "vertex": live.vertex })),
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Prices {
    pub fresh: BTreeSet<String>,
    pub listed: bool,
}

impl Prices {
    async fn read(ctx: &Ctx) -> Result<Self, Error> {
        let fresh = priced_voice_items(ctx).await?;
        let listed = !fresh.is_empty() || ctx.services.seams().find::<dyn Reservations>().is_some_and(|r| r.routes().and_then(|routes| routes.imported(PRICE_LIST)) == Some(true));
        Ok(Self { fresh, listed })
    }
}

#[derive(Clone, Debug)]
pub struct Models {
    served: Vec<LiveModel>,
    live: Vec<LiveModel>,
    partners: Vec<Partner>,
    off: BTreeSet<String>,
    brains: Vec<ListedModel>,
    prices: Prices,
    chirp: Value,
}

impl Models {
    pub fn new(says: &Value, brains: Vec<ListedModel>, prices: Prices) -> Self {
        let listed = says["live"].as_array().map(Vec::as_slice).unwrap_or_default();
        let off = says["off"].as_array().into_iter().flatten().filter_map(|o| o["engine"].as_str().map(str::to_owned)).collect();
        let served: Vec<LiveModel> = listed
            .iter()
            .filter(|m| m["maker"].is_null())
            .filter_map(|m| {
                let levels = m["levels"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|l| LEVELS.contains(l)).map(str::to_owned).collect();
                Some(LiveModel { id: m["id"].as_str()?.to_owned(), name: m["name"].as_str()?.to_owned(), levels, vertex: m["vertex"] == true })
            })
            .collect();
        let mut partners: Vec<Partner> = listed.iter().filter_map(Partner::of).collect();
        for id in UNLISTED {
            if !partners.iter().any(|p| p.id == id) {
                partners.push(Partner::named(id, Vec::new()));
            }
        }
        partners.sort_by_key(|p| family_at(&p.id).unwrap_or(PARTNERS.len()));
        let mut models = Self { served, live: Vec::new(), partners: Vec::new(), off, brains: Vec::new(), prices, chirp: says["chirp"].clone() };
        models.live = models.offered_live();
        models.partners = models.offered_partners(partners);
        models.brains = models.offered_brains(brains);
        models
    }

    pub async fn read(ctx: &Ctx, says: &Value) -> Result<Self, Error> {
        Ok(Self::new(says, our_text_models(ctx, RECOMMENDED_BRAIN).await?, Prices::read(ctx).await?))
    }

    pub async fn for_call(ctx: &Ctx, rooms: Option<&dyn RoomsPort>, voice: &Value) -> Result<Runs, Error> {
        Ok(Self::new(&worker_says(rooms, ENGINES).await?, Vec::new(), Prices::read(ctx).await?).runs(voice))
    }

    fn own_price(&self, item: &str) -> bool {
        !self.prices.listed || self.prices.fresh.contains(item)
    }

    fn offered_live(&self) -> Vec<LiveModel> {
        let latest = newest(self.served.iter().map(|m| m.id.clone()));
        let mut offered = self.served.clone();
        offered.retain_mut(|m| {
            m.levels.retain(|level| self.own_price(&live_item(&m.id, Some(level))));
            latest.contains(&m.id) && self.own_price(&live_item(&m.id, None))
        });
        if !offered.iter().any(|m| m.id == EVERY_SERVER) {
            offered.push(named(EVERY_SERVER));
        }
        offered
    }

    fn offered_partners(&self, mut partners: Vec<Partner>) -> Vec<Partner> {
        partners.retain_mut(|p| {
            if p.brains.is_empty() {
                return self.own_price(&live_item(&p.id, None));
            }
            let id = p.id.clone();
            p.brains.retain_mut(|b| {
                b.levels.retain(|level| self.own_price(&partner_item(&id, &b.id, Some(level))));
                !b.levels.is_empty()
            });
            !p.brains.is_empty()
        });
        partners
    }

    fn offered_brains(&self, mut brains: Vec<ListedModel>) -> Vec<ListedModel> {
        if !self.prices.listed {
            for id in PIPELINE_BRAINS {
                if !brains.iter().any(|m| m.id == id) {
                    brains.push(brain_named(id));
                }
            }
        }
        brains.retain_mut(|m| {
            m.levels.retain(|level| self.own_price(&standard_item(&m.id, Some(level))));
            !m.levels.is_empty()
        });
        if brains.is_empty() { vec![ListedModel { levels: vec![USUAL_LEVEL.to_owned()], ..brain_named(RECOMMENDED_BRAIN) }] } else { brains }
    }

    fn priced_brains(&self, voice: &str) -> Vec<ListedModel> {
        let under = format!("{}.", live_item(voice, None));
        let ids: BTreeSet<&str> = self.prices.fresh.iter().filter_map(|item| Some(item.strip_prefix(&under)?.rsplit_once('.')?.0)).collect();
        ids.into_iter()
            .map(|id| ListedModel { id: id.to_owned(), name: model_name(id), levels: LEVELS.iter().filter(|level| self.prices.fresh.contains(&partner_item(voice, id, Some(level)))).map(|level| (*level).to_owned()).collect() })
            .collect()
    }

    pub fn live(&self) -> &[LiveModel] {
        &self.live
    }

    pub fn partners(&self) -> &[Partner] {
        &self.partners
    }

    pub fn fronts(&self) -> impl Iterator<Item = &Partner> {
        self.partners.iter().filter(|p| !p.brains.is_empty())
    }

    pub fn partner(&self, id: &str) -> Option<Cow<'_, Partner>> {
        let family = family_at(id)?;
        if let Some(listed) = self.partners.iter().find(|p| p.id == id).or_else(|| self.partners.iter().find(|p| family_at(&p.id) == Some(family))) {
            return Some(Cow::Borrowed(listed));
        }
        let brains = if self.off.iter().any(|id| family_at(id) == Some(family)) { Vec::new() } else { self.priced_brains(id) };
        (!brains.is_empty()).then(|| Cow::Owned(Partner::named(id, brains)))
    }

    pub fn chirp_speaks(&self, voice: &str, language: &str) -> bool {
        let Some(listed) = self.chirp.as_object() else { return true };
        let locales: Vec<&Value> = match listed.get(language) {
            Some(own) => vec![own],
            None => listed.iter().filter(|(locale, _)| base_of(locale) == base_of(language)).map(|(_, voices)| voices).collect(),
        };
        locales.iter().any(|voices| voices.as_array().is_some_and(|names| names.iter().any(|name| name == voice)))
    }

    pub fn on_key(&self) -> bool {
        self.served.iter().any(|m| !m.vertex)
    }

    pub fn brains(&self) -> &[ListedModel] {
        &self.brains
    }

    pub fn offers_engine(&self, engine: &str) -> bool {
        if is_partner(engine) {
            return self.partner(engine).is_some_and(|p| p.id == engine);
        }
        if is_pipeline(engine) {
            return PIPELINES.contains(&engine);
        }
        engine == PLANNER || self.live.iter().any(|m| m.id == engine) || self.served.is_empty() && VOICE_ENGINES.contains(&engine)
    }

    pub fn offers_talker(&self, talker: &str) -> bool {
        self.live[0].id == talker || self.fronts().any(|p| p.id == talker)
    }

    pub fn any_language(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.live.iter().map(|m| m.id.clone()).collect();
        let kept = if self.served.is_empty() { &["gemini-live-1"][..] } else { &[] };
        for id in kept.iter().chain(&[PLANNER]) {
            if !ids.iter().any(|i| i == id) {
                ids.push((*id).to_owned());
            }
        }
        ids
    }

    pub fn levels(&self, engine: &str, brain: Option<&str>) -> Option<Vec<String>> {
        if is_pipeline(engine) || engine == PLANNER {
            return Some(TEXT_LEVELS.map(str::to_owned).to_vec());
        }
        if is_partner(engine) {
            let partner = self.partner(engine)?;
            return Some(partner.brain(brain).map(|b| b.levels.clone()).unwrap_or_default());
        }
        if engine == EVERY_SERVER {
            return Some(Vec::new());
        }
        self.served.iter().find(|m| m.id == engine).map(|m| m.levels.clone())
    }

    fn serving(&self, id: &str) -> Option<LiveModel> {
        let own = named(id);
        self.served.iter().find(|m| m.id == id).cloned().or_else(|| (self.served.is_empty() || own.vertex).then_some(own))
    }

    pub fn runs(&self, voice: &Value) -> Runs {
        let runs = self.resolved(voice);
        let picked = |key: &str| voice[key].as_str().filter(|id| !PARTNERS.iter().any(|(family, _)| family == id) || OWN_VOICE.contains(id));
        let engine = picked("engine").filter(|id| *id != PLANNER && !is_pipeline(id)).or_else(|| picked("talker").filter(|_| voice["engine"] == PLANNER));
        let talks = runs.talks();
        let elsewhere = |brain: &str| self.prices.fresh.contains(&standard_item(brain, Some(USUAL_LEVEL))) || self.partners.iter().any(|p| p.brains.iter().any(|b| b.id == brain));
        let instead = match (engine, picked("brain"), &runs.brain) {
            (Some(picked), ..) if picked != talks => Some((picked.to_owned(), format!("{} isn't available any more, so calls run on {}.", model_name(picked), model_name(talks)))),
            (_, Some(picked), Some(brain)) if picked != brain && !elsewhere(picked) => Some((picked.to_owned(), format!("{} isn't available any more, so {} thinks on calls.", model_name(picked), model_name(brain)))),
            _ => None,
        };
        Runs { instead, ..runs }
    }

    fn standing<'a>(&self, hearing: &'a str, engine: &'a str, voice: &Value) -> (&'a str, &'a str) {
        let deaf = hearing == "deepgram-flux" && voice["languages"][0].as_str().is_some_and(|language| !FLUX_LANGUAGES.contains(&base_of(language).as_str()));
        (if deaf || self.off.contains(hearing) { DEFAULT_PIPELINE_HEARING } else { hearing }, if self.off.contains(engine) { DEFAULT_VOICE_ENGINE } else { engine })
    }

    fn resolved(&self, voice: &Value) -> Runs {
        let engine = voice["engine"].as_str().unwrap_or(DEFAULT_VOICE_ENGINE);
        let (saved, picked) = (voice["thinking"].as_str(), voice["brain"].as_str());
        if is_partner(engine) {
            let Some(partner) = self.partner(engine) else { return self.resolved(&json!({ "engine": self.live[0].id })) };
            let brain = partner.brain(picked);
            return self.priced(None, Runs { engine: partner.id.clone(), brain: brain.map(|b| b.id.clone()), thinking: brain.and_then(|b| level_in(&b.levels, saved)), ..Runs::default() });
        }
        if !is_live(engine) {
            let front = voice["talker"].as_str().filter(|_| engine == PLANNER);
            let talker = front.and_then(|id| self.partner(id)).filter(|talker| !talker.brains.is_empty()).map(|talker| talker.id.clone());
            let live = (engine == PLANNER && talker.is_none()).then(|| front.filter(|id| is_live(id)).and_then(|id| self.serving(id)).unwrap_or_else(|| self.live[0].clone()));
            let mut level = saved.filter(|level| TEXT_LEVELS.contains(level)).unwrap_or(USUAL_LEVEL);
            let mut brain = picked.unwrap_or(DEFAULT_PIPELINE_BRAIN);
            let usual = if engine == PLANNER { engine } else { DEFAULT_VOICE_ENGINE };
            let item = |hearing, engine, brain, level| item_of(engine, hearing, talker.as_deref(), Some(brain), Some(level));
            if !self.own_price(&item(None, usual, brain, level)) || (!self.prices.listed && !PIPELINE_BRAINS.contains(&brain)) {
                brain = RECOMMENDED_BRAIN;
            }
            if !self.own_price(&item(None, usual, brain, level)) {
                level = USUAL_LEVEL;
            }
            if usual == PLANNER && !self.own_price(&item(None, usual, brain, level)) {
                return self.resolved(&json!({ "engine": EVERY_SERVER }));
            }
            let (mut hearing, mut engine) = (voice["hearing"].as_str().unwrap_or(DEFAULT_PIPELINE_HEARING), engine);
            let (hears, speaks) = self.standing(hearing, engine, voice);
            let mut runs = item(Some(hears), speaks, brain, level);
            if usual != PLANNER && !self.own_price(&runs) {
                runs = item(None, usual, brain, level);
                if !self.own_price(&runs) {
                    (hearing, engine) = (DEFAULT_PIPELINE_HEARING, DEFAULT_VOICE_ENGINE);
                }
            }
            return self.priced(Some(runs), Runs { engine: engine.to_owned(), hearing: (usual != PLANNER).then(|| hearing.to_owned()), brain: Some(brain.to_owned()), thinking: Some(level.to_owned()), live, talker, ..Runs::default() });
        }
        let mut live = self.serving(engine).unwrap_or_else(|| self.live[0].clone());
        let mut thinking = match self.levels(&live.id, None) {
            Some(levels) => level_in(&levels, saved),
            None => saved.map(str::to_owned),
        };
        if !self.own_price(&live_item(&live.id, thinking.as_deref())) {
            if live.id != "gemini-live-1" {
                live = named(EVERY_SERVER);
            }
            thinking = self.levels(&live.id, None).map_or(Some("minimal".to_owned()), |levels| levels.into_iter().next());
        }
        self.priced(None, Runs { engine: live.id.clone(), thinking, live: Some(live), ..Runs::default() })
    }

    fn priced(&self, item: Option<String>, runs: Runs) -> Runs {
        let item = item.unwrap_or_else(|| item_of(&runs.engine, None, None, runs.brain.as_deref(), runs.thinking.as_deref()));
        Runs { item: if self.prices.fresh.contains(&item) { item } else { VOICE_ITEM.to_owned() }, ..runs }
    }
}

pub fn wanted_item(voice: &Value) -> String {
    let engine = voice["engine"].as_str().unwrap_or(DEFAULT_VOICE_ENGINE);
    if OWN_VOICE.contains(&engine) {
        return live_item(engine, None);
    }
    let brain = (!is_live(engine)).then(|| voice["brain"].as_str().unwrap_or(DEFAULT_PIPELINE_BRAIN));
    item_of(engine, voice["hearing"].as_str(), voice["talker"].as_str(), brain, voice["thinking"].as_str().or(brain.and(Some(USUAL_LEVEL))))
}

pub fn named(id: &str) -> LiveModel {
    LiveModel { id: id.to_owned(), name: model_name(id), levels: Vec::new(), vertex: ON_VERTEX.contains(&id) }
}

pub fn brain_named(id: &str) -> ListedModel {
    ListedModel { id: id.to_owned(), name: model_name(id), levels: TEXT_LEVELS.map(str::to_owned).to_vec() }
}

pub async fn worker_says(rooms: Option<&dyn RoomsPort>, method: &str) -> Result<Value, Error> {
    Ok(match rooms {
        Some(rooms) if rooms.has(method).await? => rooms.call(method, Vec::new()).await.unwrap_or(Value::Null),
        _ => Value::Null,
    })
}

pub async fn minute_prices(ctx: &Ctx, items: &[String]) -> Result<BTreeMap<String, Money>, Error> {
    let Some(pricing) = pricing(ctx) else { return Ok(BTreeMap::new()) };
    let asks: Vec<UnitsAsk> = items.iter().map(|item| UnitsAsk { item: item.clone(), units: 1.0 }).collect();
    let Ok(ours) = pricing.ours(&ctx.tenant.account_id, &asks).await else { return Ok(BTreeMap::new()) };
    let ours: Vec<Option<Money>> = ours.into_iter().map(|price| price.map(|n| (n as i64, "USD".to_owned()))).collect();
    let units: Vec<(String, f64)> = items.iter().map(|item| (item.clone(), 1.0)).collect();
    let shown = ctx.services.shown_prices(&units, ours.clone()).await?.unwrap_or(ours);
    Ok(items.iter().cloned().zip(shown).filter_map(|(item, price)| Some((item, price?))).collect())
}

pub fn money(price: Option<&Money>) -> Value {
    price.map_or(Value::Null, |(amount, currency)| json!({ "amountMicros": amount, "currency": currency }))
}

pub fn opened_with(runs: &Runs, voice: &Value, test: bool) -> Value {
    let mut parts = runs.parts();
    if test {
        parts["voiceId"] = voice["voiceId"].clone();
        parts["elevenVoiceId"] = voice["elevenVoiceId"].clone();
        parts["talkerVoiceId"] = voice["talkerVoiceId"].clone();
    }
    parts
}

pub fn as_opened(voice: &mut Value, opened: &Value) {
    let (Value::Object(voice), Value::Object(opened)) = (voice, opened) else { return };
    for (key, part) in opened {
        if part.is_null() {
            voice.shift_remove(key);
        } else {
            voice.insert(key.clone(), part.clone());
        }
    }
}
