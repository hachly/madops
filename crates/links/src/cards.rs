// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::clock::SharedClock;
use madops_base::context::Ctx;
use madops_base::db::{Db, Row};
use madops_base::error::{Error, ErrorCode, FieldProblem};
use madops_base::ids::new_id;
use madops_base::indexmap::IndexSet;
use madops_base::json::{iso_ms, same_value};
use madops_base::params;
use madops_base::record::{
    Place, RecordUndoTarget, Restored, acting_user, changed, db_of, forbidden, invalid, is_admin,
    kept, not_found, one, place_of, require_right,
};
use madops_base::shared::{
    email::normalise_email,
    js::{len16, slice},
    phone::normalise_phone,
};
use madops_base::tool::RoleAction;
use serde_json::{Value, json};

use crate::{
    destinations::{refuse, web_address},
    store::{self, CARD_PATH, LINK_KIND, SCAN_PATH, address, event, version},
};

pub const CARD_KIND: &str = "link-card";
const SELECT: &str = "SELECT id, link_id, user_id, is_on, show, name, title, phone, email, website, address, version::text AS version, deleted_at FROM link_cards";

async fn card_of(
    db: &Db,
    place: &Place,
    user: Option<&str>,
    lock: bool,
) -> Result<Option<Row>, Error> {
    let suffix = if lock { " FOR UPDATE" } else { "" };
    one(db,&format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND user_id IS NOT DISTINCT FROM $3::uuid{suffix}"),
        params![&place.sub_account_id,&place.account_id,user]).await
}

pub async fn of_link(db: &Db, place: &Place, link_id: &str) -> Result<Option<Row>, Error> {
    one(
        db,
        &format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND link_id = $3"),
        params![&place.sub_account_id, &place.account_id, link_id],
    )
    .await
}

fn state(row: &Row) -> Value {
    json!({"on":row.value("is_on"),"show":row.value("show"),"name":row.value("name"),"title":row.value("title"),
        "phone":row.value("phone"),"email":row.value("email"),"website":row.value("website"),"address":row.value("address"),"deletedAt":row.value("deleted_at")})
}

async fn save(db: &Db, place: &Place, id: &str, next: &Value, now: &str) -> Result<i64, Error> {
    one(db,"UPDATE link_cards SET is_on = $4, show = $5, name = $6, title = $7, phone = $8, email = $9, website = $10, address = $11, deleted_at = $13,
       updated_at = greatest($12::timestamptz, updated_at + interval '1 millisecond'), version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
     params![&place.sub_account_id,&place.account_id,id,&next["on"],&next["show"],&next["name"],&next["title"],&next["phone"],&next["email"],&next["website"],&next["address"],now,&next["deletedAt"]])
     .await?.as_ref().map(version).ok_or_else(||Error::other(format!("card {id} vanished during the call")))
}

pub async fn live(ctx: &Ctx, card: &Row, link: &Row) -> Result<bool, Error> {
    if card.bool("is_on") != Some(true)
        || !card.value("deleted_at").is_null()
        || store::status(link, ctx.now()) != "active"
    {
        return Ok(false);
    }
    let Some(user) = card.str("user_id") else {
        return Ok(true);
    };
    Ok(ctx
        .tools()
        .call("users.get", json!({"id":user}))
        .await?
        .data()
        .is_some_and(|u| u["status"] == "active"))
}

async fn whose(
    ctx: &Ctx,
    place: &Place,
    input: &Value,
    changing: bool,
) -> Result<Option<String>, Error> {
    let acting = acting_user(&ctx.tenant);
    if input["business"] == true {
        if input.get("userId").is_some() {
            return Err(invalid(
                "userId",
                "The business's card belongs to no User: leave userId out.",
            )
            .into());
        }
        if changing {
            require_right(
                ctx,
                place,
                "sites",
                RoleAction::ManageSettings,
                "changing the business's card",
            )
            .await?;
        }
        return Ok(None);
    }
    let user = input["userId"]
        .as_str()
        .or(acting.as_deref())
        .ok_or_else(|| invalid("userId", "Name the User whose card this is."))?;
    if changing && Some(user) != acting.as_deref() && !is_admin(ctx, place, Some("sites")).await? {
        return Err(forbidden(
            "No permission: only the card's own User and Admins change it.",
            None,
        )
        .into());
    }
    Ok(Some(user.into()))
}

async fn output(ctx: &Ctx, place: &Place, card: &Row, link: &Row) -> Result<Value, Error> {
    let status = if live(ctx, card, link).await? {
        "on"
    } else if card.bool("is_on") == Some(true) && link.value("deleted_at").is_null() {
        "ended"
    } else {
        "off"
    };
    let url = address(link, CARD_PATH);
    let counts = one(db_of(ctx)?,"SELECT count(*) FILTER (WHERE via = 'scan' AND NOT scanner)::int AS scans, count(*) FILTER (WHERE via = 'save' AND NOT scanner)::int AS saves
       FROM link_hits WHERE sub_account_id = $1 AND account_id = $2 AND link_id = $3",
        params![&place.sub_account_id,&place.account_id,link.string("id")]).await?;
    let count = |key| counts.as_ref().and_then(|r| r.i64(key)).unwrap_or_default();
    Ok(
        json!({"id":card.value("id"),"userId":card.value("user_id"),"status":status,"show":card.value("show"),
        "url":url,"vcfUrl":format!("{url}.vcf"),"qrUrl":address(link,SCAN_PATH),"scans":count("scans"),"saves":count("saves")}),
    )
}

async fn profile(ctx: &Ctx, place: &Place, user: Option<&str>) -> Result<Value, Error> {
    if let Some(id) = user {
        let mut profile = ctx
            .tools()
            .call("users.get", json!({"id":id}))
            .await?
            .into_result()
            .map_err(|e| {
                if e.code == ErrorCode::NotFound {
                    not_found()
                } else {
                    e
                }
            })?;
        if profile["status"] != "active" {
            return Err(not_found().into());
        }
        if profile["name"].as_str().is_none_or(str::is_empty) {
            profile["name"] = profile["email"].clone();
        }
        Ok(profile)
    } else {
        let client = ctx
            .tools()
            .call("clients.get", json!({"id":place.sub_account_id}))
            .await?
            .into_result()?;
        Ok(
            json!({"name":client["name"].as_str().filter(|s| !s.is_empty()).unwrap_or("Our business"),"email":null,"phone":null}),
        )
    }
}

fn next_state(
    input: &Value,
    before: &Value,
    profile: &Value,
    business: bool,
) -> Result<Value, Error> {
    let mut problems = vec![];
    let text = |key: &str| {
        input
            .get(key)
            .unwrap_or(&before[key])
            .as_str()
            .filter(|s| !s.is_empty())
    };
    let phone = if input.get("phone").is_none() {
        before["phone"]
            .as_str()
            .or_else(|| profile["phone"].as_str())
            .map(str::to_owned)
    } else {
        text("phone").and_then(|s| {
            let value = normalise_phone(s,None);
            if value.is_none() { problems.push(FieldProblem::new("phone",format!("\"{s}\" is not a phone number; write it with its country code, such as +12025550111."))); }
            value
        })
    };
    let mut website = text("website").map(str::to_owned);
    if let (Some(raw), Some(_)) = (&website, input.get("website")) {
        match web_address(raw) {
            None => problems.push(FieldProblem::new(
                "website",
                "A website is an http or https address.",
            )),
            Some(url) if len16(&url) > 2048 => problems.push(FieldProblem::new(
                "website",
                "A website address is at most 2048 characters, written out.",
            )),
            Some(url) => website = Some(url),
        }
    }
    let mut email = if business {
        text("email")
    } else {
        profile["email"].as_str()
    }
    .map(str::to_owned);
    if business && input.get("email").is_some() {
        if let Some(raw) = &email {
            match normalise_email(raw) {
                Some(value) => email = Some(value),
                None => problems.push(FieldProblem::new(
                    "email",
                    format!(
                        "\"{raw}\" is not an email address; write one such as hello@acme.example."
                    ),
                )),
            }
        }
    }
    let defaults = if business {
        json!(["name", "phone", "email", "website", "address"])
    } else {
        json!(["name", "title", "phone", "email"])
    };
    let fields = input
        .get("show")
        .or_else(|| before.get("show"))
        .unwrap_or(&defaults);
    let show = fields
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<IndexSet<_>>();
    let on = input["on"].as_bool().unwrap_or_else(|| {
        !before["deletedAt"].is_null() || before["on"].as_bool().unwrap_or(true)
    });
    let next = json!({"on":on,"show":show.iter().collect::<Vec<_>>(),"name":slice(profile["name"].as_str().unwrap_or_default(),0,Some(200)),
        "title":text("title"),"phone":phone,"email":email,"website":website,"address":text("address"),"deletedAt":null});
    let visible = shown(&next);
    if !["phone", "email", "address", "website"]
        .iter()
        .any(|&field| show.contains(field) && (!on || visible[field].is_string()))
    {
        problems.push(FieldProblem::new("show","A card needs at least one way to reach its owner: show their phone, email, address or website."));
    }
    if !problems.is_empty() {
        return Err(refuse(problems));
    }
    Ok(next)
}

pub async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let user = whose(&ctx, &place, &input, true).await?;
    let profile = profile(&ctx, &place, user.as_deref()).await?;
    let existing = card_of(db, &place, user.as_deref(), true).await?;
    let before = existing.as_ref().map(state).unwrap_or_default();
    let next = next_state(&input, &before, &profile, user.is_none())?;
    let now = iso_ms(ctx.now());
    if let Some(card) = existing {
        let id = card.string("id");
        let link = store::load(db, &place, &card.string("link_id"), false)
            .await?
            .ok_or_else(|| Error::other(format!("the link of card {id} is gone")))?;
        if same_value(&next, &before) {
            return Ok(kept(&ctx, output(&ctx, &place, &card, &link).await?));
        }
        let v = save(db, &place, &id, &next, &now).await?;
        changed(
            &ctx,
            CARD_KIND,
            &id,
            Some((&before, version(&card))),
            (&next, v),
        );
        let fresh = card_of(db, &place, user.as_deref(), false)
            .await?
            .ok_or_else(|| Error::other(format!("card {id} vanished during the call")))?;
        return output(&ctx, &place, &fresh, &link).await;
    }
    let name = slice(profile["name"].as_str().unwrap_or_default(), 0, Some(180));
    let link = store::insert(&ctx,db,&place,"card",&json!({"name":format!("{name}'s card"),"destination":user.as_ref().map(|id|json!({"cardUserId":id})),"style":store::default_style()}),&now).await?;
    let id = new_id();
    db.query("INSERT INTO link_cards (sub_account_id, account_id, id, link_id, user_id, is_on, show, name, title, phone, email, website, address, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $14)",
        params![&place.sub_account_id,&place.account_id,&id,link.string("id"),user,&next["on"],&next["show"],&next["name"],&next["title"],&next["phone"],&next["email"],&next["website"],&next["address"],&now]).await?;
    let made = one(
        db,
        &format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"),
        params![&place.sub_account_id, &place.account_id, &id],
    )
    .await?
    .ok_or_else(|| Error::other(format!("card {id} vanished as it was made")))?;
    changed(&ctx, CARD_KIND, &id, None, (&next, version(&made)));
    output(&ctx, &place, &made, &link).await
}

pub async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let user = whose(&ctx, &place, &input, false).await?;
    let card = card_of(db, &place, user.as_deref(), false)
        .await?
        .filter(|c| c.value("deleted_at").is_null())
        .ok_or_else(not_found)?;
    let link = store::load(db, &place, &card.string("link_id"), false)
        .await?
        .ok_or_else(not_found)?;
    output(&ctx, &place, &card, &link).await
}

fn shown(card: &Value) -> Value {
    let mut shown = json!({});
    for field in card["show"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if field != "photo" && card[field].as_str().is_some_and(|s| !s.is_empty()) {
            shown[field] = card[field].clone();
        }
    }
    shown
}

fn vcard(shown: &Value) -> String {
    let esc = |v: &str| {
        v.replace('\\', "\\\\")
            .replace("\r\n", "\n")
            .replace('\n', "\\n")
            .replace(',', "\\,")
            .replace(';', "\\;")
    };
    let name = esc(shown["name"].as_str().unwrap_or_default());
    let mut text = format!("BEGIN:VCARD\r\nVERSION:3.0\r\nFN:{name}\r\nN:{name};;;;\r\n");
    for (field, prefix, suffix) in [
        ("title", "TITLE:", ""),
        ("phone", "TEL;TYPE=CELL:", ""),
        ("email", "EMAIL;TYPE=INTERNET:", ""),
        ("website", "URL:", ""),
        ("address", "ADR;TYPE=WORK:;;", ";;;;"),
    ] {
        if let Some(value) = shown[field].as_str() {
            text.push_str(&format!("{prefix}{}{suffix}\r\n", esc(value)));
        }
    }
    text.push_str("END:VCARD\r\n");
    text
}

pub async fn open(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let link = store::load(
        db,
        &place,
        input["linkId"].as_str().unwrap_or_default(),
        false,
    )
    .await?
    .filter(|l| l.value("kind") == "card")
    .ok_or_else(not_found)?;
    let id = link.string("id");
    let card = of_link(db, &place, &id).await?.ok_or_else(not_found)?;
    let live = live(&ctx, &card, &link).await?;
    let at = iso_ms(ctx.now());
    let via = if input["as"] == "vcf" {
        "save"
    } else {
        "click"
    };
    db.query("INSERT INTO link_hits (sub_account_id, account_id, id, link_id, at, via, scanner, device) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
      params![place.sub_account_id,place.account_id,new_id(),&id,&at,via,&input["scanner"],&input["device"]]).await?;
    event(
        &ctx,
        "links.link.opened",
        LINK_KIND,
        &id,
        json!({"linkId":id,"kind":"card","via":via,"scanner":input["scanner"],"live":live,"at":at}),
    );
    let state = state(&card);
    let shown = if live { shown(&state) } else { json!({}) };
    Ok(json!({"live":live,"shown":shown,"vcard":(live && via=="save").then(||vcard(&shown))}))
}

pub struct CardUndo(pub SharedClock);

#[async_trait]
impl RecordUndoTarget for CardUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        Ok(one(db,"SELECT version::text AS version FROM link_cards WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
            params![&place.sub_account_id,&place.account_id,id]).await?.as_ref().map(version))
    }

    async fn restore(
        &self,
        db: &Db,
        place: &Place,
        id: &str,
        previous: &Value,
        _: Option<&Value>,
        _: Option<&Ctx>,
    ) -> Result<Restored, Error> {
        let row = one(
            db,
            &format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"),
            params![&place.sub_account_id, &place.account_id, id],
        )
        .await?
        .ok_or_else(|| Error::other(format!("card {id} is gone")))?;
        let mut next = previous.clone();
        if next.is_null() {
            next = state(&row);
            if next["deletedAt"].is_null() {
                next["deletedAt"] = json!(iso_ms(self.0.now()));
            }
        }
        Ok(Restored {
            version: save(db, place, id, &next, &iso_ms(self.0.now())).await?,
            ..Restored::default()
        })
    }
}
