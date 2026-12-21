// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::record::{EXAMPLE_ID, Place, changed, db_of, place_of, record_tool};
use madops_base::shared::wall_clock;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z::{self, value_string};
use serde_json::{Value, json};

use crate::marketing::ads::common::ad_networks_of;
use crate::objects::{Row, field, id_of, number, obj, rows_of, utf16_len};
use crate::providers::Net;

pub const NOTE_TOOL: &str = "ad-clicks.note";
pub const ATTRIBUTION: &str = "attribution.get";
const CLICK_KINDS: [&str; 4] = ["gclid", "fbclid", "msclkid", "ttclid"];
const DAY_MS: i64 = 86_400_000;
const WAITS_MS: i64 = DAY_MS;
const ASKED_MS: i64 = 3 * DAY_MS;
const READ_AT_ONCE: i64 = 100;
const ASK_AT_ONCE: i64 = 500;
pub const LINKED_EVENT: &str = "ads.contact.linked";
const CLICK_CONTACT: &str = "ad-click-contact";

pub fn names_clicks(network: Option<&Net>) -> bool {
    network.is_some_and(|n| n.has("clicks"))
}

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

async fn first_touch(ctx: &Ctx, contact_id: &str, waited: bool) -> Result<Option<Value>, Error> {
    let got = ctx.tools().call(ATTRIBUTION, json!({ "contactId": contact_id })).await?;
    let a = match got {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(_) => Value::Null,
    };
    let none = || json!({ "contact_id": contact_id, "status": "none" });
    if !a["touches"].as_array().is_some_and(|ts| ts.iter().any(|t| t["via"] == "form")) {
        return Ok(waited.then(none));
    }
    let first = &a["first"];
    let click_id = first["clickId"].as_str().map(crate::objects::js_trim).unwrap_or_default();
    let made_at = first["at"].as_str().and_then(date_parse).map(iso_ms);
    if first["via"] != "form" || click_id.is_empty() || utf16_len(&click_id) > 500 || made_at.is_none() {
        return Ok(Some(none()));
    }
    let kind = first["clickKind"].as_str().filter(|k| CLICK_KINDS.contains(k));
    Ok(Some(json!({ "contact_id": contact_id, "status": "clicked", "made_at": made_at, "click_id": click_id, "click_kind": kind })))
}

pub async fn read_first_touches(ctx: &Ctx, db: &Db, place: &Place) -> Result<Vec<Value>, Error> {
    let noted = rows_of(
        &db.query(
            &format!("SELECT contact_id, noted_at FROM ad_click_contacts WHERE sub_account_id = $1 AND account_id = $2 AND status = 'pending' ORDER BY noted_at, contact_id LIMIT {READ_AT_ONCE} FOR UPDATE SKIP LOCKED"),
            &place_params(place),
        )
        .await?,
    );
    let now = ctx.now();
    let mut touches = Vec::new();
    for n in &noted {
        let contact_id = value_string(field(n, "contact_id"));
        let noted_at = field(n, "noted_at").as_str().and_then(date_parse);
        let waited = noted_at.is_some_and(|at| now - at > WAITS_MS);
        if let Some(touch) = first_touch(ctx, &contact_id, waited).await? {
            touches.push(touch);
        }
    }
    Ok(touches)
}

pub async fn save_first_touches(ctx: &Ctx, db: &Db, place: &Place, touches: &[Value]) -> Result<(), Error> {
    let mut current = Vec::new();
    for touch in touches {
        if touch["status"] == "clicked" && first_touch(ctx, &value_string(&touch["contact_id"]), false).await?.as_ref() != Some(touch) {
            continue;
        }
        current.push(touch);
    }
    if current.is_empty() {
        return Ok(());
    }
    let mut params = place_params(place);
    params.push(Param::json(&json!(current)));
    let updated = db.query(
        "UPDATE ad_click_contacts c SET status = t.status, made_at = t.made_at, click_id = t.click_id, click_kind = t.click_kind
           FROM jsonb_to_recordset($3::jsonb) t(contact_id uuid, status text, made_at timestamptz, click_id text, click_kind text)
          WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.contact_id = t.contact_id AND c.status = 'pending'
          RETURNING c.contact_id, c.status",
        &params,
    ).await?;
    for row in updated {
        changed(ctx, CLICK_CONTACT, &row.string("contact_id"), Some((&json!({ "status": "pending" }), 1)), (&json!({ "status": row.string("status") }), 2));
    }
    Ok(())
}

pub async fn clicks_to_ask(db: &Db, place: &Place, network: &Net, now: i64, touches: &[Value]) -> Result<Vec<String>, Error> {
    if !names_clicks(Some(network)) {
        return Ok(Vec::new());
    }
    let kinds = network.fact("clickKinds");
    let mut params = place_params(place);
    params.push(Param::from(iso_ms(now - ASKED_MS)));
    params.push(if kinds.is_array() { Param::from_value(kinds) } else { Param::Null });
    params.push(Param::json(&json!(touches)));
    let found = rows_of(
        &db.query(
            &format!(
                "SELECT click_id FROM (
          SELECT click_id, click_kind, made_at FROM ad_click_contacts
           WHERE sub_account_id = $1 AND account_id = $2 AND status = 'clicked' AND ad_id IS NULL
          UNION ALL
          SELECT * FROM jsonb_to_recordset($5::jsonb) t(click_id text, click_kind text, made_at timestamptz)
        ) clicks
      WHERE click_id IS NOT NULL AND made_at > $3::timestamptz
        AND ($4::text[] IS NULL OR click_kind = ANY ($4::text[]))
      GROUP BY click_id ORDER BY min(made_at), click_id LIMIT {ASK_AT_ONCE}"
            ),
            &params,
        )
        .await?,
    );
    Ok(found.iter().map(|f| value_string(field(f, "click_id"))).collect())
}

pub async fn link_contact(ctx: &Ctx, db: &Db, place: &Place, account: &Row, ad_id: &str, contact_id: &str, at: &str, via: &str) -> Result<(), Error> {
    let mut params = place_params(place);
    params.push(Param::from(ad_id));
    let levels = rows_of(
        &db.query(
            "SELECT a.ad_set_id, s.ad_campaign_id FROM ads a LEFT JOIN ad_sets s ON s.sub_account_id = a.sub_account_id AND s.account_id = a.account_id AND s.id = a.ad_set_id
      WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.id = $3",
            &params,
        )
        .await?,
    );
    let level = levels.first();
    let mut event = BusinessEventInput::new(
        LINKED_EVENT,
        obj(vec![
            ("contactId", json!(contact_id)),
            ("adId", json!(ad_id)),
            ("adSetId", level.map_or(Value::Null, |l| field(l, "ad_set_id").clone())),
            ("adCampaignId", level.map_or(Value::Null, |l| field(l, "ad_campaign_id").clone())),
            ("adAccountId", json!(id_of(account))),
            ("network", json!(value_string(field(account, "network")))),
            ("via", json!(via)),
            ("at", json!(at)),
        ]),
    );
    event.record_kind = Some("contact".into());
    event.record_id = Some(contact_id.to_owned());
    ctx.activity.event(event);
    Ok(())
}

pub async fn take_clicks(ctx: &Ctx, db: &Db, place: &Place, account: &Row, named: &serde_json::Map<String, Value>) -> Result<(), Error> {
    for (click_id, ref_) in named {
        let Some(ref_) = ref_.as_str() else { continue };
        if ref_.is_empty() || click_id.is_empty() || utf16_len(click_id) > 500 {
            continue;
        }
        let mut params = place_params(place);
        params.extend([Param::from(id_of(account)), Param::from(click_id.as_str()), Param::from(ref_)]);
        let taken = rows_of(
            &db.query(
                "UPDATE ad_click_contacts k SET ad_id = a.id, ad_account_id = a.ad_account_id FROM ads a
        WHERE k.sub_account_id = $1 AND k.account_id = $2 AND k.click_id = $4 AND k.status = 'clicked' AND k.ad_id IS NULL
          AND a.sub_account_id = $1 AND a.account_id = $2 AND a.ad_account_id = $3 AND a.external_ref = $5
        RETURNING k.contact_id, k.ad_id, k.made_at",
                &params,
            )
            .await?,
        );
        for t in &taken {
            let at = field(t, "made_at").as_str().and_then(date_parse).map_or_else(|| iso_ms(ctx.now()), iso_ms);
            link_contact(ctx, db, place, account, &value_string(field(t, "ad_id")), &value_string(field(t, "contact_id")), &at, "click").await?;
        }
    }
    Ok(())
}

pub async fn new_contacts_by_day(db: &Db, place: &Place, ad_id: &str, zone: &str) -> Result<HashMap<String, f64>, Error> {
    let mut params = place_params(place);
    params.extend([Param::from(ad_id), Param::from(if wall_clock::is_time_zone(zone) { zone } else { "UTC" })]);
    let found = rows_of(
        &db.query(
            "SELECT to_char(x.day, 'YYYY-MM-DD') AS day, count(*)::text AS n FROM (
        SELECT (l.answered_at AT TIME ZONE $4)::date AS day FROM ad_leads l
          JOIN ad_lead_forms f ON f.sub_account_id = l.sub_account_id AND f.account_id = l.account_id AND f.id = l.form_id
          JOIN ad_accounts a ON a.sub_account_id = f.sub_account_id AND a.account_id = f.account_id AND a.id = f.ad_account_id
         WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.made_contact
           AND (l.ad_id = $3 OR (l.ad_id IS NULL AND a.network <> 'google-ads' AND f.ad_id = $3))
        UNION ALL
        SELECT (c.made_at AT TIME ZONE $4)::date FROM ad_click_contacts c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.ad_id = $3
      ) x GROUP BY x.day",
            &params,
        )
        .await?,
    );
    Ok(found.iter().map(|f| (value_string(field(f, "day")), number(field(f, "n")))).collect())
}

async fn ad_clicks_note(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if input["type"].as_str() != Some("sites.form.submitted") || input["recordKind"].as_str() != Some("contact") || input["recordId"].is_null() {
        return Ok(kept(&ctx, json!({ "noted": false })));
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let accounts = rows_of(&db.query("SELECT DISTINCT network FROM ad_accounts WHERE sub_account_id = $1 AND account_id = $2 AND status <> 'disconnected'", &place_params(&place)).await?);
    if !accounts.iter().any(|a| names_clicks(nets.get(&value_string(field(a, "network"))))) {
        return Ok(kept(&ctx, json!({ "noted": false })));
    }
    let mut params = place_params(&place);
    params.extend([Param::from_value(&input["recordId"]), Param::from(iso_ms(ctx.now()))]);
    let made = db.query("INSERT INTO ad_click_contacts (sub_account_id, account_id, contact_id, noted_at) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING RETURNING contact_id", &params).await?;
    let Some(row) = made.first() else { return Ok(kept(&ctx, json!({ "noted": false }))) };
    changed(&ctx, CLICK_CONTACT, &row.string("contact_id"), None, (&json!({ "status": "pending" }), 1));
    Ok(json!({ "noted": true }))
}

pub fn new_contact_tools() -> Vec<Tool> {
    vec![
        // ad-clicks.note
        record_tool(Tool {
            name: "ad-clicks.note",
            title: "Note a Contact a form brought in",
            description: "The platform's own job: a Contact who submitted a form is noted while the Sub-account has an ad account whose network can say which ad a click came from, so the ad sync counts them as a new Contact of the ad whose click brought them in.",
            input: z::object([("eventId", z::uuid()), ("type", z::string().min(1)), ("recordKind", z::string().min(1).nullable()), ("recordId", z::uuid().nullable()), ("missed", z::boolean().optional())]),
            output: z::object([("noted", z::boolean())]),
            tables: vec!["ad_click_contacts"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Only which ad brought a Contact in is noted; deleting the Contact leaves it uncounted."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Which ad brought each of one Sub-account's own new Contacts.") },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "sites.form.submitted", "recordKind": "contact", "recordId": EXAMPLE_ID })],
            on_events: vec!["sites.form.submitted"],
            handler: handler(ad_clicks_note),
            ..Tool::default()
        }),
    ]
}
