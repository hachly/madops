// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Value, json};

use crate::error::Error;
use crate::js::{date_parse, js_keys};
use crate::json::iso_ms;
use crate::seams::declared::billing::PlanMargins;

pub const NEON_ITEM: &str = "ai.neon";
pub const MODEL_ITEMS: &str = "ai.m.";
pub const VOICE_ITEMS: &str = "ai.voice.";

pub async fn text_item(ctx: &crate::context::Ctx) -> Result<&'static str, Error> {
    use crate::seams::declared::wallet::{UnitsAsk, UsagePricing};
    if let Some(pricing) = ctx.services.seams().find::<dyn UsagePricing>() {
        let ask = UnitsAsk { item: NEON_ITEM.into(), units: 1.0 };
        let prices = pricing.ours(&ctx.tenant.account_id, &[ask]).await?;
        if prices.first().is_some_and(Option::is_none) {
            return Ok("ai");
        }
    }
    Ok(NEON_ITEM)
}

pub const WORDS_MODEL: &str = "gemini-3.5-transcribe";

pub async fn words_item(ctx: &crate::context::Ctx) -> Result<String, Error> {
    let own = format!("{MODEL_ITEMS}{WORDS_MODEL}");
    if let Some(pricing) = ctx.services.seams().find::<dyn crate::seams::declared::wallet::UsagePricing>() {
        if pricing.imported(&own).await?.len() >= 2 {
            return Ok(own);
        }
    }
    text_item(ctx).await.map(str::to_owned)
}

pub async fn say_whole_cost(ctx: &crate::context::Ctx, requests: &[(String, i64)], description: String) -> Result<(), Error> {
    if !ctx.not_by_a_person() {
        return Ok(());
    }
    let Some(wallet) = ctx.services.seams().find::<dyn crate::reservations::Reservations>() else { return Ok(()) };
    let mut amount_micros = 0;
    for (item, count) in requests {
        if let Some(one) = wallet.estimate(&ctx.tenant, None, item, 1.0).await.transpose()?.flatten() {
            amount_micros += one.amount_micros * count;
        }
    }
    if ctx.cost_estimate.as_ref().is_some_and(|said| said.amount_micros >= amount_micros) {
        return Ok(());
    }
    Err(crate::kit::cost_known(crate::tool::CostEstimate { amount_micros, currency: "USD".to_owned(), description }))
}

pub async fn our_price(ctx: &crate::context::Ctx, item: &str, typed: i64) -> Result<i64, Error> {
    use crate::seams::declared::wallet::{UnitsAsk, UsagePricing};
    let Some(pricing) = ctx.services.seams().find::<dyn UsagePricing>() else { return Ok(typed) };
    let prices = pricing.ours(&ctx.tenant.account_id, &[UnitsAsk { item: item.into(), units: 1.0 }]).await?;
    Ok(prices.first().copied().flatten().map_or(typed, |price| price as i64))
}

pub struct PriceList {
    pub book: Value,
    pub supplier: Value,
    pub plan_margins: IndexMap<String, PlanMargins>,
}

pub fn with_margins<P>(
    mut plans: Vec<P>,
    margins: &IndexMap<String, PlanMargins>,
    fields: impl Fn(&mut P) -> (&str, &mut Option<PlanMargins>),
) -> Result<Vec<P>, Error> {
    let unknown = margins
        .keys()
        .filter(|id| !plans.iter_mut().any(|plan| fields(plan).0 == *id))
        .cloned()
        .collect::<Vec<_>>();
    if !unknown.is_empty() {
        return Err(Error::other(format!(
            "The price list sets margins for {}, which the install's Plans do not offer",
            unknown.join(", ")
        )));
    }
    for plan in &mut plans {
        let (id, current) = fields(plan);
        if current.is_none() {
            *current = margins.get(id).copied();
        }
    }
    Ok(plans)
}

fn price_line(per: Option<&Value>, price: &str, cost: &str, provider: &str) -> Value {
    let mut line = json!({});
    if let Some(per) = per {
        line["per"] = per.clone();
    }
    line["price"] = json!(price);
    line["cost"] = json!(cost);
    line["provider"] = json!(provider);
    line
}

fn provider_costs() -> PriceList {
    let mut items = json!({});
    for (key, cost, provider, per) in [
        ("a2p.brand.standard", "46000000", "twilio", 0),
        ("a2p.brand.low-volume", "4500000", "twilio", 0),
        ("a2p.brand.sole-proprietor", "4500000", "twilio", 0),
        ("a2p.brand.vetting", "41500000", "twilio", 0),
        ("a2p.brand.appeal", "11000000", "twilio", 0),
        ("a2p.brand.authentication-retry", "12500000", "twilio", 0),
        ("a2p.campaign", "15000000", "twilio", 0),
        ("a2p.campaign.month.standard", "10000000", "twilio", 0),
        ("a2p.campaign.month.low-volume", "1500000", "twilio", 0),
        ("a2p.campaign.month.sole-proprietor", "2000000", "twilio", 0),
        ("a2p.campaign.month.charity", "3000000", "twilio", 0),
        ("a2p.campaign.month.emergency", "5000000", "twilio", 0),
        (
            "a2p.campaign.month.agents-franchises",
            "30000000",
            "twilio",
            0,
        ),
        ("number.local.month", "1150000", "twilio", 0),
        ("number.mobile.month", "1150000", "twilio", 0),
        ("number.toll-free.month", "2150000", "twilio", 0),
        ("lookup", "8000", "twilio", 0),
        ("email.validation", "10000", "ses", 0),
        ("sms.out", "13300", "twilio", 0),
        ("sms.in", "11800", "twilio", 0),
        ("mms.out", "32000", "twilio", 0),
        ("mms.in", "30000", "twilio", 0),
        ("voice.out", "14000", "twilio", 0),
        ("voice.in", "8500", "twilio", 0),
        ("voice.tollfree.in", "22000", "twilio", 0),
        ("voice.app", "4000", "twilio", 0),
        ("voice.sip", "0", "livekit", 0),
        ("sms.failed", "1000", "twilio", 0),
        ("voice.conference", "4000", "twilio", 0),
        ("voice.conference.us1", "1800", "twilio", 0),
        ("voice.conference.us2", "1800", "twilio", 0),
        ("voice.conference.ie1", "2500", "twilio", 0),
        ("voice.conference.de1", "2500", "twilio", 0),
        ("voice.conference.jp1", "3000", "twilio", 0),
        ("voice.conference.sg1", "3000", "twilio", 0),
        ("voice.conference.au1", "3000", "twilio", 0),
        ("voice.conference.br1", "4000", "twilio", 0),
        ("voice.drop", "13000", "twilio", 0),
        ("voice.amd", "7500", "twilio", 0),
        ("voice.recording", "2500", "twilio", 0),
        ("voice.transcript", "10000", "vertex", 0),
        ("voice.transcript.live", "27000", "twilio", 0),
        ("ai.in", "1500", "vertex", 1_000),
        ("ai.out", "7500", "vertex", 1_000),
        ("ai.cached", "150", "vertex", 1_000),
        ("ai.embed", "250", "vertex", 10_000),
        ("ai.speech", "30000", "vertex", 1_000),
        ("ai.neon.in", "3000", "vertex", 1_000),
        ("ai.neon.out", "15000", "vertex", 1_000),
        ("ai.neon.cached", "150", "vertex", 1_000),
        ("ai.pro.cached", "200", "vertex", 1_000),
        ("ai.pro.in", "4000", "vertex", 1_000),
        ("ai.pro.out", "20000", "vertex", 1_000),
        ("ai.image", "40725", "vertex", 0),
        ("ai.search", "14000", "search", 0),
        ("ai.video", "70404", "vertex", 0),
        ("ai.voice", "51501", "vertex", 0),
        ("ai.hearing.chirp-3", "16000", "google", 0),
        ("ai.hearing.deepgram-flux", "7800", "deepgram", 0),
        ("ai.hearing.elevenlabs-scribe", "3667", "elevenlabs", 0),
        ("ai.hearing.gemini-transcribe", "9000", "google", 0),
        ("ai.hearing.fish-transcribe", "4334", "fish", 0),
        ("ai.speaking.pipeline", "30000", "google", 1_000),
        ("ai.speaking.pipeline-elevenlabs-v4", "80000", "elevenlabs", 1_000),
        ("ai.speaking.pipeline-elevenlabs-v4-turbo", "40000", "elevenlabs", 1_000),
        ("ai.speaking.pipeline-gemini-flash-tts", "31800", "google", 1_000),
        ("ai.speaking.pipeline-gemini-tts", "21300", "google", 1_000),
        ("ai.speaking.pipeline-fish", "30000", "fish", 1_000),
        ("code.run", "0", "code-runtime", 1_000),
        ("email.out", "100", "ses", 0),
    ] {
        items[key] = price_line((per > 0).then(|| json!(per)).as_ref(), cost, cost, provider);
    }
    PriceList {
        book: json!({"version":999999,"validFrom":"2000-01-01T00:00:00.000Z","items":items}),
        supplier: json!({"marginBps":{"usage":0,"fees":0},"freshForMs":604800000,"everyMs":21600000}),
        plan_margins: IndexMap::new(),
    }
}

fn whole(value: &Value, min: u64, max: u64) -> bool {
    value
        .as_f64()
        .is_some_and(|n| n.fract() == 0. && n >= min as f64 && n <= max as f64)
}

fn only(value: &Value, fields: &[&str], at: &str, faults: &mut Vec<String>) {
    if let Some(map) = value.as_object() {
        for k in js_keys(map) {
            if !fields.contains(&k.as_str()) {
                faults.push(format!("{at}{k}: not a field"));
            }
        }
    }
}

fn valid_from(text: &str) -> Option<i64> {
    static DATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^([0-9]{4})-([0-9]{2})-([0-9]{2})T[0-9]{2}:[0-9]{2}(:[0-9]{2}(\.[0-9]{1,3})?)?(Z|[+-][0-9]{2}:[0-9]{2})$").unwrap()
    });
    let fields = DATE.captures(text)?;
    let year = fields[1].parse::<i32>().ok()?;
    chrono::NaiveDate::from_ymd_opt(
        if year < 100 { year + 1900 } else { year },
        fields[2].parse().ok()?,
        fields[3].parse().ok()?,
    )?;
    date_parse(text)
}

pub fn parse_price_list(input: &Value) -> Result<PriceList, Vec<String>> {
    static ITEM: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("^[a-z0-9][a-z0-9.-]{0,63}$").unwrap());
    static PROVIDER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("^[a-z][a-z0-9-]{0,31}$").unwrap());
    static PLAN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("^[a-z0-9][a-z0-9-]{0,63}$").unwrap());
    if !input.is_object() {
        return Err(vec!["not an object".into()]);
    }
    let mut faults = Vec::new();
    only(
        input,
        &["about", "book", "supplier", "planMargins"],
        "",
        &mut faults,
    );
    let mut book = input["book"].clone();
    if !book.is_object() {
        faults.push("book: not an object".into());
    } else {
        only(
            &book,
            &["version", "validFrom", "items"],
            "book.",
            &mut faults,
        );
        if !whole(&book["version"], 1, 999998) {
            faults.push("book.version: not a whole number from 1 to 999998 (the default book's is 999999, the import's start at 1000000)".into());
        }
        if let Some(date) = book["validFrom"].as_str().and_then(valid_from) {
            book["validFrom"] = json!(iso_ms(date));
        } else {
            faults.push("book.validFrom: not a date and time with its offset".into());
        }
        if let Some(items) = book["items"]
            .as_object_mut()
            .filter(|items| !items.is_empty())
        {
            let keys: Vec<_> = js_keys(items).into_iter().cloned().collect();
            for item in keys {
                let line = &mut items[&item];
                let at = format!("book.items.{item}");
                if !ITEM.is_match(&item) {
                    faults.push(format!("{at}: not an item name"));
                }
                if !line.is_object() {
                    faults.push(format!("{at}: not an object"));
                    continue;
                }
                only(
                    line,
                    &["per", "price", "cost", "provider"],
                    &format!("{at}."),
                    &mut faults,
                );
                if line.get("per").is_some_and(|n| !whole(n, 1, 2147483647)) {
                    faults.push(format!("{at}.per: not a whole number from 1 to 2147483647"));
                }
                for field in ["price", "cost"] {
                    if let Some(s) = line[field].as_str().filter(|s| {
                        (1..=15).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
                    }) {
                        line[field] = json!(s.parse::<u64>().unwrap().to_string());
                    } else {
                        faults.push(format!(
                            "{at}.{field}: not a whole number of millionths, as a string"
                        ));
                    }
                }
                if let Some(provider) = line["provider"].as_str().filter(|s| PROVIDER.is_match(s)) {
                    if let (Some(price), Some(cost)) =
                        (line["price"].as_str(), line["cost"].as_str())
                    {
                        *line = price_line(line.get("per"), price, cost, provider);
                    }
                } else {
                    faults.push(format!("{at}.provider: not a provider's name"));
                }
            }
        } else {
            faults.push("book.items: prices nothing".into());
        }
    }
    let supplier = &input["supplier"];
    if !supplier.is_object() {
        faults.push("supplier: not an object".into());
    } else {
        only(
            supplier,
            &["marginBps", "freshForMs", "everyMs"],
            "supplier.",
            &mut faults,
        );
        let m = &supplier["marginBps"];
        if !whole(&m["usage"], 0, 100000) || !whole(&m["fees"], 0, 100000) || ["ai", "texts"].iter().any(|k| !(m[*k].is_null() || whole(&m[*k], 0, 100000))) {
            faults.push("supplier.marginBps: not { usage, fees } in basis points from 0".into());
        } else {
            only(m, &["usage", "fees", "ai", "texts"], "supplier.marginBps.", &mut faults);
        }
        for k in ["freshForMs", "everyMs"] {
            if !whole(&supplier[k], 60000, 3650 * 86400000) {
                faults.push(format!(
                    "supplier.{k}: not a whole number of milliseconds from a minute to ten years"
                ));
            }
        }
    }
    let mut plan_margins = IndexMap::new();
    if let Some(plans) = input["planMargins"].as_object() {
        for plan in js_keys(plans) {
            let m = &plans[plan];
            if !PLAN.is_match(plan) {
                faults.push(format!("planMargins.{plan}: not a Plan's id"));
            } else if !whole(&m["usage"], 0, 100000) || !whole(&m["ai"], 0, 100000) {
                faults.push(format!(
                    "planMargins.{plan}: not {{ usage, ai }} in basis points from 0"
                ));
            } else {
                only(
                    m,
                    &["usage", "ai"],
                    &format!("planMargins.{plan}."),
                    &mut faults,
                );
                plan_margins.insert(
                    plan.clone(),
                    PlanMargins {
                        usage: m["usage"].as_f64().unwrap(),
                        ai: m["ai"].as_f64().unwrap(),
                    },
                );
            }
        }
    } else {
        faults.push("planMargins: not an object (give {} for none)".into());
    }
    if !faults.is_empty() {
        faults.truncate(20);
        return Err(faults);
    }
    Ok(PriceList {
        book: json!({"version":book["version"],"validFrom":book["validFrom"],"items":book["items"]}),
        supplier: json!({
            "marginBps":{"usage":supplier["marginBps"]["usage"],"fees":supplier["marginBps"]["fees"],"ai":supplier["marginBps"]["ai"],"texts":supplier["marginBps"]["texts"]},
            "freshForMs":supplier["freshForMs"],"everyMs":supplier["everyMs"]
        }),
        plan_margins,
    })
}

pub fn read_price_list(path: &Path) -> Result<PriceList, Error> {
    let file = path.display();
    let failed = |e: String| Error::other(format!("The price list {file} could not be read: {e}"));
    let data = std::fs::read(path).map_err(|e| {
        failed(match e.kind() {
            std::io::ErrorKind::NotFound => {
                format!("ENOENT: no such file or directory, open '{file}'")
            }
            _ => e.to_string(),
        })
    })?;
    let input =
        serde_json::from_str(&String::from_utf8_lossy(&data)).map_err(|e| failed(e.to_string()))?;
    parse_price_list(&input).map_err(|v| {
        Error::other(format!(
            "The price list {file} is not one: {}",
            v.join("; ")
        ))
    })
}

pub fn price_list_from(
    env: &BTreeMap<String, String>,
    environment: &str,
    cloud_file: Option<&Path>,
) -> Result<PriceList, Error> {
    if let Some(named) = env
        .get("MADOS_PRICE_LIST")
        .map(|s| crate::z::js_trim(s))
        .filter(|s| !s.is_empty())
    {
        return read_price_list(Path::new(named));
    }
    if !matches!(environment, "staging" | "production" | "preview") {
        return Ok(provider_costs());
    }
    let path = cloud_file.map(Path::to_owned).unwrap_or_else(|| {
        crate::front::migrate::workspace_root()
            .unwrap_or_default()
            .join("infra/pricing/price-list.json")
    });
    if !path.exists() {
        return Err(Error::other(format!(
            "No price list: MADOS_ENVIRONMENT={environment} needs {} or MADOS_PRICE_LIST, so that nothing is priced at cost",
            path.display()
        )));
    }
    read_price_list(&path)
}
