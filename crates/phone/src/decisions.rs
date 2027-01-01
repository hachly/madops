// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::JsonObject;
use madops_base::shared::js::trim;
use madops_base::shared::provider_details::split_details;
use madops_base::shared::regions::region_name;
use serde_json::{Value, json};

use crate::campaigns::campaign_status;
use crate::store::Where;

pub const DECISION_KIND: &str = "phone.registration";
const EMERGENCY: &str = "emergency-address";

fn standing(kind: &str, data: &JsonObject) -> Option<String> {
    if kind == "regulatory-bundle" || kind == "a2p-brand" {
        return data.get("status").and_then(Value::as_str).map(str::to_owned);
    }
    if kind == "a2p-campaign" {
        return Some(campaign_status(data));
    }
    if kind == "toll-free" {
        let status = data.get("tollFree").and_then(Value::as_object).and_then(|t| t.get("status")).filter(|s| !s.is_null());
        return match status {
            None => None,
            Some(Value::String(s)) if s == "verified" => Some("approved".into()),
            Some(Value::String(s)) => Some(s.clone()),
            Some(other) => Some(other.to_string()),
        };
    }
    if kind == EMERGENCY {
        return data.get("emergencyAddress").and_then(|e| e.get("status")).and_then(Value::as_str).filter(|s| *s == "rejected").map(str::to_owned);
    }
    None
}

const QUIET_FROM: [&str; 4] = ["suspended", "expired", "deleting", "deleted"];

pub fn decision_of(kind: &str, before: &JsonObject, after: &JsonObject) -> Option<&'static str> {
    let was = standing(kind, before);
    let now = standing(kind, after);
    if now == was || was.as_deref().is_some_and(|w| QUIET_FROM.contains(&w)) {
        return None;
    }
    if now.as_deref() == Some("rejected") {
        return Some(if was.as_deref() == Some("approved") { "withdrawn" } else { "rejected" });
    }
    if now.as_deref() == Some("approved") { Some("approved") } else { None }
}

pub async fn told_of(db: &Db, where_: &Where) -> Result<Vec<String>, Error> {
    let Some(sub_account_id) = &where_.sub_account_id else { return Ok(Vec::new()) };
    let rows = db
        .query(
            "SELECT r.user_id::text AS user_id FROM (
       SELECT user_id FROM sub_account_user_roles WHERE account_id = $1 AND sub_account_id = $2 AND built_in IN ('owner', 'admin')
       UNION SELECT user_id FROM account_user_roles WHERE account_id = $1 AND built_in = 'owner'
     ) r JOIN users u ON u.account_id = $1 AND u.id = r.user_id AND u.deactivated_at IS NULL
     ORDER BY 1",
            &[Param::from(where_.account_id.as_str()), Param::from(sub_account_id.as_str())],
        )
        .await?;
    Ok(rows.iter().map(|r| r.string("user_id")).collect())
}

fn place_name(country: &str) -> String {
    let named = crate::routes::country_name(country);
    if named != country { named } else { region_name(country).unwrap_or(country).to_owned() }
}

fn plain_reason(reason: Option<&Value>, fallback: &str) -> String {
    let Some(Value::String(reason)) = reason else { return fallback.to_owned() };
    if trim(reason).is_empty() {
        return fallback.to_owned();
    }
    let split = split_details(reason);
    if split.details.is_none() || trim(&split.plain).is_empty() { fallback.to_owned() } else { trim(&split.plain).to_owned() }
}

fn text_of<'a>(value: Option<&'a Value>, fallback: &'a str) -> &'a str {
    match value {
        Some(Value::String(text)) if !text.is_empty() => text,
        _ => fallback,
    }
}

pub struct DecisionWords {
    pub title: String,
    pub body: String,
    pub record_kind: &'static str,
}

pub fn decision_words(kind: &str, decision: &str, data: &JsonObject) -> Result<DecisionWords, Error> {
    let approved = decision == "approved";
    let withdrawn = decision == "withdrawn";
    let reason = match data.get("rejectionReason").filter(|r| !r.is_null()) {
        Some(reason) => Some(reason),
        None => data.get("tollFree").and_then(Value::as_object).and_then(|t| t.get("rejectionReason")),
    };
    let why = |fallback: &str, back: &str| plain_reason(reason, if withdrawn { back } else { fallback });
    let verdict = |yes: &'static str, gone: &'static str, no: &'static str| if approved { yes } else if withdrawn { gone } else { no };
    if kind == "regulatory-bundle" {
        let place = place_name(text_of(data.get("country"), ""));
        let type_ = text_of(data.get("numberType"), "local");
        return Ok(DecisionWords {
            title: format!("Your papers for {place} {}", verdict("were approved", "are no longer approved", "were not approved")),
            body: if approved {
                format!("You can now buy {type_} numbers in {place}.")
            } else {
                why("Correct them and submit them again", "Correct them and submit them again")
            },
            record_kind: if approved { "regulatory-bundle-approved" } else { "regulatory-bundle" },
        });
    }
    if kind == "a2p-brand" {
        return Ok(DecisionWords {
            title: format!("Your business {} for texting US numbers", verdict("was approved", "is no longer approved", "was not approved")),
            body: if approved {
                "Texts to US numbers go out once the carriers approve what you text about too.".to_owned()
            } else {
                why("Correct its details and resubmit", "Correct its details and resubmit")
            },
            record_kind: "a2p-brand",
        });
    }
    if kind == "a2p-campaign" {
        return Ok(DecisionWords {
            title: format!("Your texting registration {}", verdict("was approved", "is no longer approved", "was not approved")),
            body: if approved {
                "Texts to US numbers now go out from the numbers added to it.".to_owned()
            } else {
                why("Correct it and resubmit", "Texts to US numbers from its numbers stop. Correct it and resubmit.")
            },
            record_kind: "a2p-campaign",
        });
    }
    if kind == EMERGENCY {
        let name = text_of(data.get("name"), text_of(data.get("number"), "Your number"));
        return Ok(DecisionWords {
            title: format!("The emergency address of {name} was not accepted"),
            body: text_of(data.get("emergencyAddress").and_then(|e| e.get("rejectionReason")), "Correct it and save it again.").to_owned(),
            record_kind: "phone-number",
        });
    }
    let name = text_of(data.get("name"), text_of(data.get("number"), "Your toll-free number"));
    Ok(DecisionWords {
        title: if approved {
            format!("{name} was verified for texting")
        } else if withdrawn {
            format!("{name} is no longer verified for texting")
        } else {
            format!("{name} was not verified for texting")
        },
        body: if approved {
            "Its texts to US and Canadian numbers now go out.".to_owned()
        } else {
            why("Correct the verification and submit it again", "Its texts stop. Correct the verification and submit it again.")
        },
        record_kind: "phone-number",
    })
}

pub async fn decision_notice(db: &Db, where_: &Where, kind: &str, id: &str, before: &JsonObject, after: &JsonObject) -> Result<JsonObject, Error> {
    let mut out = JsonObject::new();
    let Some(decision) = decision_of(kind, before, after) else { return Ok(out) };
    let user_ids = told_of(db, where_).await?;
    if user_ids.is_empty() {
        return Ok(out);
    }
    let words = decision_words(kind, decision, after)?;
    out.insert(
        "notify".into(),
        json!({ "userIds": user_ids, "kind": DECISION_KIND, "title": words.title, "body": words.body, "recordId": id, "recordKind": words.record_kind }),
    );
    Ok(out)
}
