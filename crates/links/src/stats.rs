// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::indexmap::IndexSet;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::record::{
    Place, TimelineEntry, TimelineSubject, db_of, find_records, invalid, may_do, not_found,
    place_of,
};
use madops_base::shared::{
    js::{slice, trim},
    local_time::is_time_zone,
};
use madops_base::tool::RoleAction;
use serde_json::{Value, json};

use crate::cards;
use crate::store::{LINK_KIND, event, load, status};

pub const OPENINGS: &str = "links.openings.address";

async fn zone_here(ctx: &Ctx) -> Result<String, Error> {
    let got = ctx
        .tools()
        .call("settings.get", json!({"key":"general.time-zone"}))
        .await?;
    Ok(got
        .data()
        .and_then(|v| v["value"].as_str())
        .filter(|s| is_time_zone(s))
        .unwrap_or("UTC")
        .to_owned())
}

pub async fn stats(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let from = input["from"].as_str().unwrap_or_default();
    let to = input["to"].as_str().unwrap_or_default();
    if date_parse(to) < date_parse(from) {
        return Err(invalid("to", "The period ends before it starts.").into());
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let link = load(db, &place, input["id"].as_str().unwrap_or_default(), false)
        .await?
        .ok_or_else(not_found)?;
    let by = input["by"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<IndexSet<_>>();
    let zone = if by.contains("day") {
        zone_here(&ctx).await?
    } else {
        "UTC".into()
    };
    let mut select = Vec::new();
    for key in &by {
        select.push(match *key {
            "day" => "to_char(at AT TIME ZONE $5::text, 'YYYY-MM-DD') AS day",
            "device" => "device",
            "country" => "country",
            "city" => "city",
            _ => unreachable!(),
        });
    }
    select.extend([
        "count(*) FILTER (WHERE NOT scanner AND via = 'scan')::int AS scans",
        "count(*) FILTER (WHERE NOT scanner AND via = 'click')::int AS clicks",
        "count(*) FILTER (WHERE scanner)::int AS scanners",
    ]);
    let mut sql = format!(
        "SELECT {} FROM link_hits WHERE sub_account_id = $1 AND account_id = $2 AND link_id = $3 AND at >= $4::timestamptz AND at < $6::timestamptz AND $5::text IS NOT NULL",
        select.join(", ")
    );
    if !by.is_empty() {
        let order = (1..=by.len())
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        sql.push_str(&format!(" GROUP BY {order} ORDER BY {order}"));
    }
    let found = db
        .query(
            &sql,
            params![
                place.sub_account_id,
                place.account_id,
                link.string("id"),
                from,
                zone,
                to
            ],
        )
        .await?;
    let total = |column| found.iter().filter_map(|r| r.i64(column)).sum::<i64>();
    let mut rows = vec![];
    if !by.is_empty() {
        for row in &found {
            if row.i64("scans").unwrap_or_default() + row.i64("clicks").unwrap_or_default() == 0 {
                continue;
            }
            let mut key = json!({});
            for field in &by {
                key[*field] = row.value(field);
            }
            rows.push(json!({"key":key,"scans":row.value("scans"),"clicks":row.value("clicks")}));
        }
    }
    Ok(
        json!({"scans":total("scans"),"clicks":total("clicks"),"scanners":total("scanners"),"rows":rows}),
    )
}

pub async fn record(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = load(
        db,
        &place,
        input["linkId"].as_str().unwrap_or_default(),
        false,
    )
    .await?
    .ok_or_else(not_found)?;
    let id = row.string("id");
    let kind = row.string("kind");
    let mut status = status(&row, ctx.now());
    if status == "active" && kind == "card" {
        match cards::of_link(db, &place, &id).await? {
            Some(card) if cards::live(&ctx, &card, &row).await? => (),
            _ => status = "ended",
        }
    }
    let target = row.value(if status == "active" {
        "target"
    } else {
        "fallback_url"
    });
    let at = iso_ms(ctx.now());
    let mut contact = None;
    if let Some(named) = input["contactId"]
        .as_str()
        .filter(|_| input["scanner"] == false)
    {
        if find_records(db, &place, &[named.to_owned()], false)
            .await?
            .get(named)
            .is_some_and(|r| r.kind == "contact")
        {
            let skipped = match &ctx.client_address {
                Some(addr) => ctx
                    .services
                    .count_attempt(OPENINGS, &format!("{id}:{addr}"))
                    .await?
                    .get("skipped")
                    .is_some(),
                None => false,
            };
            if !skipped {
                contact = Some(named);
            }
        }
    }
    let clean = |field: &str| input[field].as_str().map(trim).filter(|s| !s.is_empty());
    let country = clean("country");
    db.query("INSERT INTO link_hits (sub_account_id, account_id, id, link_id, at, via, scanner, device, country, region, city, contact_id) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
        params![place.sub_account_id,place.account_id,new_id(),&id,&at,&input["via"],&input["scanner"],&input["device"],country,clean("region"),clean("city"),contact]).await?;
    event(
        &ctx,
        "links.link.opened",
        LINK_KIND,
        &id,
        json!({"linkId":id,"kind":kind,"via":input["via"],"scanner":input["scanner"],"status":status,"device":input["device"],"country":country,"at":at}),
    );
    if let Some(contact) = contact.filter(|_| kind == "trigger" && status == "active") {
        event(
            &ctx,
            "links.trigger-link.clicked",
            "contact",
            contact,
            json!({"contactId":contact,"linkId":id,"url":row.value("target"),"at":at}),
        );
    }
    Ok(json!({"target":target,"status":status,"kind":kind}))
}

pub async fn timeline(
    ctx: Ctx,
    place: Place,
    subject: TimelineSubject,
) -> Result<Vec<TimelineEntry>, Error> {
    if subject.record.kind != "contact"
        || !subject.types.iter().any(|t| t == "link-click")
        || !may_do(&ctx, &place, "sites", RoleAction::View).await?
    {
        return Ok(vec![]);
    }
    let hits = db_of(&ctx)?.query(
        "SELECT h.id, h.link_id, l.name, h.at FROM link_hits h JOIN links l ON l.sub_account_id = h.sub_account_id AND l.account_id = h.account_id AND l.id = h.link_id
         WHERE h.sub_account_id = $1 AND h.account_id = $2 AND h.contact_id = $3 AND NOT h.scanner ORDER BY h.at DESC, h.id DESC LIMIT 200",
        params![place.sub_account_id,place.account_id,subject.record.id]).await?;
    Ok(hits
        .iter()
        .map(|r| TimelineEntry {
            id: format!("link-click:{}", r.string("id")),
            type_: "link-click".into(),
            at: r.string("at"),
            ref_id: r.str("link_id"),
            field: None,
            summary: slice(
                &format!("Clicked the link '{}'", r.string("name")),
                0,
                Some(140),
            ),
        })
        .collect())
}
