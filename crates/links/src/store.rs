// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::clock::SharedClock;
use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Db, Row};
use madops_base::error::Error;
use madops_base::front::start::url_host;
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::record::{Place, RecordUndoTarget, Restored, changed, json_object, one};
use madops_base::seams::{Seams, declared::brands::brands};
use madops_base::shared::links::{LinkPlace, link_origin};
use rand::RngExt;
use serde_json::{Value, json};

pub const LINK_KIND: &str = "short-link";
pub const CLICK_PATH: &str = "/go/";
pub const SCAN_PATH: &str = "/qr/";
pub const CARD_PATH: &str = "/card/";
pub const LINK_CHANGED: &str = "links.link.changed";

pub fn default_style() -> Value {
    json!({"foreground":"#000000","background":"#ffffff","logo":false})
}

pub fn valid_code(code: &str) -> bool {
    (6..=16).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub async fn host_now(seams: &Seams, place: &Place) -> Result<String, Error> {
    let provider = brands(seams).map(|b| b.link_host(true));
    let here = LinkPlace {
        account_id: place.account_id.clone(),
        sub_account_id: Some(place.sub_account_id.clone()),
        brand_id: None,
    };
    let origin = link_origin(provider.as_deref(), &here, "https://localhost").await;
    url_host(&origin).ok_or_else(|| Error::other("Invalid URL"))
}

pub const SELECT: &str = "SELECT id, code, host, kind, name, destination, target, style, expires_at, fallback_url, version::text AS version, created_at, deleted_at FROM links";

pub async fn load(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Row>, Error> {
    let suffix = if lock { " FOR UPDATE" } else { "" };
    one(
        db,
        &format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3{suffix}"),
        params![&place.sub_account_id, &place.account_id, id],
    )
    .await
}

pub fn state(row: &Row) -> Value {
    json!({
        "name":row.value("name"), "destination":row.value("destination"), "target":row.value("target"),
        "style":row.value("style"), "expiresAt":row.value("expires_at"), "fallbackUrl":row.value("fallback_url"),
        "deletedAt":row.value("deleted_at")
    })
}

fn new_code() -> String {
    const LETTERS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let mut rng = rand::rng();
    (0..8)
        .map(|_| LETTERS[rng.random_range(0..LETTERS.len())] as char)
        .collect()
}

pub async fn insert(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    kind: &str,
    given: &Value,
    now: &str,
) -> Result<Row, Error> {
    let host = host_now(&ctx.services.seams(), place).await?;
    let destination = if kind == "card" && given["destination"].is_null() {
        json!({"url":format!("https://{host}/")})
    } else {
        given["destination"].clone()
    };
    let id = new_id();
    for attempt in 0..5 {
        let code = new_code();
        let target = if kind == "card" {
            json!(format!("https://{host}{CARD_PATH}{code}"))
        } else {
            given["target"].clone()
        };
        db.query("SAVEPOINT link_code", &[]).await?;
        let result = db.query(
            "INSERT INTO links (sub_account_id, account_id, id, code, host, kind, name, destination, target, style, expires_at, fallback_url, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $13)",
            params![&place.sub_account_id,&place.account_id,&id,&code,&host,kind,&given["name"],&destination,target,&given["style"],&given["expiresAt"],&given["fallbackUrl"],now]
        ).await;
        if let Err(error) = result {
            db.query("ROLLBACK TO SAVEPOINT link_code", &[]).await?;
            if attempt == 4
                || error.code() != Some("23505")
                || error.constraint() != Some("links_code_key")
            {
                return Err(error.into());
            }
            continue;
        }
        db.query("RELEASE SAVEPOINT link_code", &[]).await?;
        break;
    }
    let row = load(db, place, &id, false)
        .await?
        .ok_or_else(|| Error::other(format!("link {id} vanished as it was made")))?;
    changed(ctx, LINK_KIND, &id, None, (&state(&row), version(&row)));
    Ok(row)
}

pub fn version(row: &Row) -> i64 {
    row.i64("version").unwrap_or_default()
}

pub async fn save(
    db: &Db,
    place: &Place,
    current: &Row,
    next: &Value,
    now: &str,
    ctx: Option<&Ctx>,
) -> Result<i64, Error> {
    let id = current.string("id");
    let saved = one(db,
        "UPDATE links SET name = $4, destination = $5, target = $6, style = $7, expires_at = $8, fallback_url = $9, deleted_at = $10,
         updated_at = greatest($11::timestamptz, updated_at + interval '1 millisecond'), version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        params![&place.sub_account_id,&place.account_id,&id,&next["name"],&next["destination"],&next["target"],&next["style"],&next["expiresAt"],&next["fallbackUrl"],&next["deletedAt"],now]
    ).await?.ok_or_else(|| Error::other(format!("link {id} vanished during the call")))?;
    let deleted = !next["deletedAt"].is_null();
    let was_deleted = !current.value("deleted_at").is_null();
    if let Some(ctx) = ctx
        && deleted != was_deleted
    {
        event(
            ctx,
            LINK_CHANGED,
            LINK_KIND,
            &id,
            json!({"linkId":id,"deleted":deleted}),
        );
    }
    Ok(version(&saved))
}

pub fn address(row: &Row, path: &str) -> String {
    format!("https://{}{path}{}", row.string("host"), row.string("code"))
}

pub fn status(row: &Row, now: i64) -> &'static str {
    if !row.value("deleted_at").is_null() {
        "deleted"
    } else if row.ms("expires_at").is_some_and(|t| t <= now) {
        "expired"
    } else {
        "active"
    }
}

pub fn output(row: &Row, now: i64) -> Value {
    json!({
        "id":row.value("id"), "name":row.value("name"), "kind":row.value("kind"),
        "destination":row.value("destination"), "target":row.value("target"),
        "shortUrl":address(row,CLICK_PATH), "qrUrl":address(row,SCAN_PATH), "style":row.value("style"),
        "expiresAt":row.value("expires_at"), "fallbackUrl":row.value("fallback_url"),
        "status":status(row,now), "createdAt":row.value("created_at")
    })
}

pub fn event(ctx: &Ctx, name: &str, kind: &str, id: &str, data: Value) {
    ctx.activity.event(BusinessEventInput {
        record_kind: Some(kind.into()),
        record_id: Some(id.into()),
        ..BusinessEventInput::new(name, json_object(&data))
    });
}

pub struct LinkUndo(pub SharedClock);

#[async_trait]
impl RecordUndoTarget for LinkUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        Ok(one(db,"SELECT version::text AS version FROM links WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
            params![&place.sub_account_id,&place.account_id,id]).await?.as_ref().map(version))
    }

    async fn restore(
        &self,
        db: &Db,
        place: &Place,
        id: &str,
        previous: &Value,
        _: Option<&Value>,
        ctx: Option<&Ctx>,
    ) -> Result<Restored, Error> {
        let row = load(db, place, id, true)
            .await?
            .ok_or_else(|| Error::other(format!("link {id} is gone")))?;
        let mut next = previous.clone();
        if next.is_null() {
            next = state(&row);
            if next["deletedAt"].is_null() {
                next["deletedAt"] = json!(iso_ms(self.0.now()));
            }
        }
        Ok(Restored {
            version: save(db, place, &row, &next, &iso_ms(self.0.now()), ctx).await?,
            ..Restored::default()
        })
    }
}
