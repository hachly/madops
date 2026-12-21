// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::outbox::{ActionInput, AppendOptions, append_action};
use madops_base::record::Place;
use madops_base::tool::ActionClass;
use serde_json::{Map, Value, json};

use crate::marketing::common::{CAMPAIGN, MARKETING};

const STEPS: [&str; 5] = ["campaign", "ad-set", "creative", "ad", "unknown"];

#[derive(Clone, Debug)]
pub struct PublishIntent {
    pub at: String,
    pub state: String,
    pub unsure: Option<String>,
    pub reason: Option<String>,
    pub made: Map<String, Value>,
    pub planned: Option<(String, String)>,
}

impl PublishIntent {
    pub fn to_json(&self) -> Value {
        json!({
            "at": self.at,
            "state": self.state,
            "unsure": self.unsure,
            "reason": self.reason,
            "made": self.made,
            "planned": self.planned.as_ref().map(|(campaign, set)| json!({ "campaign": campaign, "set": set })),
        })
    }
}

pub fn intent_of(value: &Value) -> Option<PublishIntent> {
    let v = value.as_object()?;
    let state = v.get("state").and_then(Value::as_str).filter(|s| matches!(*s, "asking" | "unsure" | "stopped"))?;
    let empty = Map::new();
    let made = v.get("made").and_then(Value::as_object).unwrap_or(&empty);
    let mut refs = Map::new();
    for key in ["campaignRef", "adSetRef", "creativeRef"] {
        if let Some(Value::String(r)) = made.get(key) {
            refs.insert(key.into(), json!(r));
        }
    }
    let planned = v.get("planned").and_then(|p| match (p.get("campaign").and_then(Value::as_str), p.get("set").and_then(Value::as_str)) {
        (Some(c), Some(s)) => Some((c.to_owned(), s.to_owned())),
        _ => None,
    });
    Some(PublishIntent {
        at: v.get("at").and_then(Value::as_str).map_or_else(|| "1970-01-01T00:00:00.000Z".to_owned(), str::to_owned),
        state: state.to_owned(),
        unsure: v.get("unsure").and_then(Value::as_str).filter(|u| STEPS.contains(u)).map(str::to_owned),
        reason: v.get("reason").and_then(Value::as_str).map(str::to_owned),
        made: refs,
        planned,
    })
}

pub fn unsure_of(intent: Option<&PublishIntent>) -> Option<String> {
    let intent = intent?;
    if intent.state == "asking" { Some("unknown".into()) } else { intent.unsure.clone() }
}

pub fn unsure_key(id: &str) -> String {
    format!("ad-unsure:ad:{id}")
}

pub fn step_words(step: &str) -> &'static str {
    match step {
        "campaign" => "Ad campaign",
        "ad-set" => "Ad set",
        "creative" => "creative",
        _ => "ad",
    }
}

pub async fn write_intent(db: &Db, place: &Place, ad_id: &str, intent: Option<&PublishIntent>) -> Result<(), Error> {
    db.query(
        "UPDATE ads SET publish_intent = $4::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(ad_id),
            intent.map_or(Param::Null, |i| Param::from(madops_base::json::stringify(&i.to_json()))),
        ],
    )
    .await?;
    Ok(())
}

pub struct Raise {
    pub name: String,
    pub label: String,
    pub step: String,
    pub reason: String,
}

pub enum Note {
    Raise(Raise),
    Resolve,
}

fn data(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

pub fn keep_intent(ctx: &Ctx, place: &Place, ad_id: &str, intent: Option<PublishIntent>, note: Option<Note>) {
    let tenant = ctx.tenant.clone();
    let url = fix_page(ctx.tenant.sub_account_id.as_deref(), &format!("marketing/ads/{ad_id}"));
    let place = place.clone();
    let ad_id = ad_id.to_owned();
    ctx.keep(Box::new(move |db: Db| {
        Box::pin(async move {
            write_intent(&db, &place, &ad_id, intent.as_ref()).await?;
            let Some(note) = note else { return Ok(()) };
            let input = match note {
                Note::Resolve => ActionInput {
                    action: "ads.answer-found".into(),
                    action_class: Some(ActionClass::Irreversible),
                    reason: Some("An ad whose publish lost its answer is settled".into()),
                    lines: Vec::new(),
                    events: vec![BusinessEventInput::new("marketing.ad.answer-settled", data(json!({ "campaignId": ad_id, "attentionResolved": unsure_key(&ad_id) })))],
                    entry_id: None,
                    undo_of: None,
                    needs: Vec::new(),
                },
                Note::Raise(Raise { name, label, step, reason }) => {
                    let what = step_words(&step);
                    ActionInput {
                        action: "ads.answer-lost".into(),
                        action_class: Some(ActionClass::Irreversible),
                        reason: Some(format!("{label} may hold the {what} of the ad \"{name}\": {reason}")),
                        lines: Vec::new(),
                        events: vec![BusinessEventInput::new(
                            "marketing.ad.answer-lost",
                            data(json!({
                                "campaignId": ad_id,
                                "step": step,
                                "reason": reason,
                                "attention": {
                                    "key": unsure_key(&ad_id),
                                    "kind": "ad-answer-lost",
                                    "title": format!("Check whether {label} holds the ad \"{name}\""),
                                    "detail": format!("{reason} Publishing it again checks {label} first, so it is not made twice."),
                                    "about": { "kind": CAMPAIGN.kind, "id": ad_id },
                                    "fix": { "label": "Check the ad", "tool": "ads.publish", "input": { "id": ad_id }, "url": url },
                                    "right": { "module": MARKETING, "action": "publish" },
                                },
                            })),
                        )],
                        entry_id: None,
                        undo_of: None,
                        needs: Vec::new(),
                    }
                }
            };
            append_action(&db, &tenant, &input, &AppendOptions { tenant_entered: true, continues: None }).await?;
            Ok(())
        })
    }));
}
