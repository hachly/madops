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
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, UndoRule, handler, WhenPaused};
use madops_base::z::{self, value_string};
use serde_json::{Value, json};

use crate::marketing::ads::common::{AD, AD_ACCOUNT, ad_networks_of};
use crate::objects::{Row, field, id_of, load_row, number, obj, rows_of, utf16_len};
use crate::providers::Net;

const DAY_MS: i64 = 86_400_000;
const ASKED_MS: i64 = 3 * DAY_MS;
const ASK_AT_ONCE: i64 = 500;
const ARRIVAL: &str = "contacts.arrival.get";
pub const LINKED_EVENT: &str = "ads.contact.linked";
const ARRIVED: &str = "contacts.arrived-by-ad";
const CLICK_CONTACT: &str = "ad-click-contact";
const MESSAGE: &str = "conversations.messages.get";

pub fn names_clicks(network: Option<&Net>) -> bool {
    network.is_some_and(|n| n.has("clicks"))
}

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

pub async fn clicks_to_ask(db: &Db, place: &Place, network: &Net, now: i64) -> Result<Vec<String>, Error> {
    if !names_clicks(Some(network)) {
        return Ok(Vec::new());
    }
    let kinds = network.fact("clickKinds");
    let mut params = place_params(place);
    params.push(Param::from(iso_ms(now - ASKED_MS)));
    params.push(if kinds.is_array() { Param::from_value(kinds) } else { Param::Null });
    let found = rows_of(
        &db.query(
            &format!(
                "SELECT click_id FROM ad_click_contacts
      WHERE sub_account_id = $1 AND account_id = $2 AND status = 'clicked' AND ad_id IS NULL AND click_id IS NOT NULL AND made_at > $3::timestamptz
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

async fn note_opened_ad(ctx: &Ctx, message_id: &Value) -> Result<bool, Error> {
    let CallResult::Ok { data: message, .. } = ctx.tools().call(MESSAGE, json!({ "id": message_id })).await? else { return Ok(false) };
    let (Some(ad_ref), Some(contact_id)) = (message["shared"]["adRef"].as_str(), message["contactId"].as_str()) else { return Ok(false) };
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut params = place_params(&place);
    params.push(Param::from(ad_ref));
    let found = rows_of(
        &db.query(
            "SELECT a.id AS ad_id, c.id, c.network FROM ads a JOIN ad_accounts c ON c.sub_account_id = a.sub_account_id AND c.account_id = a.account_id AND c.id = a.ad_account_id
              WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.external_ref = $3 AND c.network = 'meta-ads' LIMIT 1",
            &params,
        )
        .await?,
    );
    let Some(ad) = found.first() else { return Ok(false) };
    link_contact(ctx, db, &place, ad, &value_string(field(ad, "ad_id")), contact_id, &iso_ms(ctx.now()), "message").await?;
    Ok(true)
}

async fn ad_clicks_note(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if input["type"] == "conversations.ad.opened" {
        let out = json!({ "noted": note_opened_ad(&ctx, &input["recordId"]).await? });
        return Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) });
    }
    if input["type"].as_str() != Some(ARRIVED) || input["recordKind"].as_str() != Some("contact") || input["recordId"].is_null() {
        return Ok(kept(&ctx, json!({ "noted": false })));
    }
    let contact_id = value_string(&input["recordId"]);
    let not_noted = || Ok(kept(&ctx, json!({ "noted": false })));
    let CallResult::Ok { data: contact, .. } = ctx.tools().call(ARRIVAL, json!({ "id": contact_id })).await? else { return not_noted() };
    let (from, made_at) = (&contact["attribution"], contact["createdAt"].as_str().unwrap_or_default());
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let ad = match from["adId"].as_str().filter(|id| z::uuid().parse(&json!(id)).is_ok()) {
        Some(id) => load_row(db, &place, &AD, id, false).await?,
        None => None,
    };
    let account = match &ad {
        Some(ad) => load_row(db, &place, &AD_ACCOUNT, &value_string(field(ad, "ad_account_id")), false).await?,
        None => None,
    };
    let click_id = from["clickId"].as_str().map(crate::objects::js_trim).filter(|id| !id.is_empty());
    if account.is_none() {
        let accounts = rows_of(&db.query("SELECT DISTINCT network FROM ad_accounts WHERE sub_account_id = $1 AND account_id = $2 AND status <> 'disconnected'", &place_params(&place)).await?);
        if click_id.is_none() || !accounts.iter().any(|a| names_clicks(nets.get(&value_string(field(a, "network"))))) {
            return not_noted();
        }
    }
    let ad_id = account.as_ref().and(ad.as_ref()).map(id_of);
    let mut params = place_params(&place);
    params.extend([
        Param::from(contact_id.as_str()),
        Param::from(iso_ms(ctx.now())),
        Param::from(made_at),
        Param::from(click_id),
        Param::from_value(&from["clickKind"]),
        Param::from(account.as_ref().map(id_of)),
        Param::from(ad_id.clone()),
    ]);
    let made = db
        .query(
            "INSERT INTO ad_click_contacts (sub_account_id, account_id, contact_id, noted_at, status, made_at, click_id, click_kind, ad_account_id, ad_id)
       VALUES ($1, $2, $3, $4, 'clicked', $5, $6, $7, $8, $9) ON CONFLICT DO NOTHING RETURNING contact_id",
            &params,
        )
        .await?;
    if made.is_empty() {
        return not_noted();
    }
    changed(&ctx, CLICK_CONTACT, &contact_id, None, (&json!({ "status": "clicked" }), 1));
    if let (Some(account), Some(ad_id)) = (&account, &ad_id) {
        link_contact(&ctx, db, &place, account, ad_id, &contact_id, made_at, "click").await?;
    }
    Ok(json!({ "noted": true }))
}

pub fn new_contact_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "ad-clicks.note",
            title: "Note a Contact an ad brought in",
            description: "The platform's own job: a Contact whose message came from one of the Sub-account's own ads counts for that ad; a new one who filled in a form, booked, bought or wrote in the chat after a click on an ad is noted at once where the link names the ad, else while the Sub-account has an ad account whose network can say which ad a click came from, so the ad sync counts them as a new Contact of the ad whose click brought them in.",
            input: z::object([("eventId", z::uuid()), ("type", z::string().min(1)), ("recordKind", z::string().min(1).nullable()), ("recordId", z::uuid().nullable()), ("missed", z::boolean().optional())]),
            output: z::object([("noted", z::boolean())]),
            tables: vec!["ad_click_contacts"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Only which ad brought a Contact in is noted; deleting the Contact leaves it uncounted."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Which ad brought each of one Sub-account's own new Contacts.") },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "contacts.arrived-by-ad", "recordKind": "contact", "recordId": EXAMPLE_ID })],
            platform_calls: vec![ARRIVAL, MESSAGE],
            on_events: vec![ARRIVED, "conversations.ad.opened"],
            when_paused: Some(WhenPaused::Drop),
            handler: handler(ad_clicks_note),
            ..Tool::default()
        }),
    ]
}
