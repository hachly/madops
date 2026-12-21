// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::{JsonObject, js_cmp};
use madops_base::record::{Place, changed, one, require_account_plan_room};
use madops_base::seams::pages::{BrandTheme, resolve_tokens};
use serde_json::{Value, json};

use crate::format::{Files, SITE_TYPES, is_site, keys};
use crate::save::publisher;
use crate::starters::brand_tokens;
use crate::store::{NewVersion, PROJECT_KIND, insert_project, insert_version};

pub async fn brand_styles(ctx: &Ctx) -> Result<JsonObject, Error> {
    let theme = match ctx.tools().call("brands.theme.get", json!({})).await? {
        CallResult::Ok { data, .. } => serde_json::from_value::<BrandTheme>(data).ok(),
        CallResult::Err(_) => None,
    };
    let tokens = resolve_tokens(theme.as_ref(), Some(&JsonObject::new()));
    Ok(brand_tokens(&serde_json::to_value(tokens).unwrap_or(Value::Null)))
}

pub async fn require_site_room(ctx: &Ctx, db: &Db, place: &Place, path: &str) -> Result<(), Error> {
    require_account_plan_room(ctx, "sites", path, || async {
        let found = one(
            db,
            "SELECT count(*)::int AS n FROM sites_projects WHERE sub_account_id = $1 AND account_id = $2 AND type = ANY ($3::text[]) AND deleted_at IS NULL",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&SITE_TYPES)],
        )
        .await?;
        Ok(found.and_then(|r| r.i64("n")).unwrap_or(0))
    })
    .await
}

pub struct NewProject<'a> {
    pub name: &'a str,
    pub type_: &'a str,
    pub origin: Value,
}

pub async fn insert_new_project(ctx: &Ctx, db: &Db, place: &Place, id: &str, state: NewProject<'_>, files: &Files, at: &str) -> Result<Value, Error> {
    if is_site(state.type_) {
        require_site_room(ctx, db, place, "type").await?;
    }
    let project = json!({
        "name": state.name,
        "type": state.type_,
        "origin": state.origin,
        "draftVersion": 1,
        "lastVersion": 1,
        "live": null,
        "deletedAt": null,
        "purgeAt": null,
    });
    insert_project(db, place, id, &id.replace('-', ""), &project, at).await?;
    let mut paths = keys(files);
    paths.sort_by(|a, b| js_cmp(a, b));
    let by = publisher(ctx);
    insert_version(db, place, id, &NewVersion { version: 1, name: state.name, files, note: "Created", changed: &paths, restored_from: None, by: &by, at }).await?;
    changed(ctx, PROJECT_KIND, id, None, (&project, 1));
    Ok(project)
}
