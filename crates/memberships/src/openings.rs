// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Platform;
use madops_base::error::Error;
use madops_base::front::log::report_error;
use madops_base::ids::new_id;
use madops_base::runtime::CallOptions;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::Surface;
use serde_json::json;

use crate::access::held_now;
use crate::tools::communities::GROUPS_ADMIT;
use crate::tools::learn::LESSONS_ANNOUNCE;
use crate::util::at;

pub const OPENED: &str = "memberships.opened";
pub const WORKER: &str = "memberships.openings";
pub const EVERY_MS: u64 = 60_000;

const WAITING: &str = concat!(
    "
  SELECT DISTINCT m.account_id, m.sub_account_id, m.contact_id, x.kind
    FROM membership_members m
    JOIN membership_entitlements e ON e.sub_account_id = m.sub_account_id AND e.account_id = m.account_id AND e.contact_id = m.contact_id
    LEFT JOIN membership_objects o ON o.sub_account_id = e.sub_account_id AND o.account_id = e.account_id AND o.id = e.offer_id
   CROSS JOIN LATERAL jsonb_to_recordset(coalesce(o.data -> 'items', jsonb_build_array(jsonb_build_object('kind', e.item_kind, 'id', e.item_id)))) AS i(kind text, id uuid)
    JOIN membership_objects x ON x.sub_account_id = e.sub_account_id AND x.account_id = e.account_id AND x.id = i.id AND x.kind = i.kind AND x.deleted_at IS NULL
   WHERE m.status IN ('invited', 'active') AND ",
    held_now!(),
    " AND NOT e.surfaces ? 'paused' AND engine.place_frozen(m.account_id, m.sub_account_id) IS NULL
     AND CASE x.kind
           WHEN 'community' THEN NOT EXISTS (
             SELECT 1 FROM membership_group_members g
              WHERE g.sub_account_id = m.sub_account_id AND g.account_id = m.account_id AND g.community_id = x.id AND g.contact_id = m.contact_id AND g.status NOT IN ('requested', 'declined'))
           WHEN 'course' THEN x.status = 'published' AND EXISTS (
             SELECT 1 FROM membership_objects u
               JOIN membership_objects l ON l.sub_account_id = u.sub_account_id AND l.account_id = u.account_id AND l.parent_id = u.id AND l.kind = 'lesson' AND l.deleted_at IS NULL
              CROSS JOIN LATERAL (
                SELECT max(CASE r.rule ->> 'kind' WHEN 'date' THEN (r.rule ->> 'at')::timestamptz WHEN 'days' THEN e.starts_at + (r.rule ->> 'days')::int * interval '24 hours' END) AS at
                  FROM (VALUES (u.data -> 'release'), (l.data -> 'release')) AS r(rule)) opens
              WHERE u.sub_account_id = x.sub_account_id AND u.account_id = x.account_id AND u.parent_id = x.id AND u.kind = 'module' AND u.deleted_at IS NULL
                AND opens.at > greatest(m.lessons_told_at, e.starts_at) AND opens.at <= $1::timestamptz)
           ELSE false
         END
   ORDER BY 1, 2, 3, 4"
);

pub async fn follow(platform: Platform) -> Result<(), Error> {
    let now = at(platform.now());
    let waiting = platform.database.system(|db| async move { Ok(db.query(WAITING, &[now]).await?) }).await?;
    for row in waiting {
        let tool = if row.string("kind") == "community" { GROUPS_ADMIT } else { LESSONS_ANNOUNCE };
        let place = row.string("sub_account_id");
        let tenant = TenantContext::new(row.string("account_id"), Some(place.clone()), Principal::new(PrincipalKind::System, WORKER), 1);
        let mut call = CallOptions::new(tenant, Surface::Workflow);
        let id = new_id();
        call.operation_id = Some(json!(format!("{WORKER}-{id}")));
        let input = json!({ "eventId": id, "type": OPENED, "recordKind": "contact", "recordId": row.string("contact_id") });
        if let Err(error) = platform.runtime().run(tool, input, call).await.into_result() {
            report_error(WORKER, &format!("{tool} in {place}: {}: {}", error.code.as_str(), error.message));
        }
    }
    Ok(())
}
