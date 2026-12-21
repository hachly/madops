// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::record::{
    EXAMPLE_ID, ID, NewLink, VisibleOptions, add_links, changed, db_of, hold_records, invalid, link_snapshot, one, place_of, record_tool, require_kind_right, rows,
    standard_link_label, text, visible_record,
};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::store::{KIND, MODULE, visible_opportunity};

const CONTACT: &str = "contact";
pub const MAX_ADDITIONAL: i64 = 10;

fn str_of<'a>(input: &'a Value, key: &str) -> &'a str {
    input.get(key).and_then(Value::as_str).unwrap_or("")
}

async fn add(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = str_of(&input, "contactId").to_owned();
    hold_records(db, &place, std::slice::from_ref(&contact_id)).await?;
    let (_, row) = visible_opportunity(&ctx, &place, str_of(&input, "id"), true, false).await?;
    let contact = visible_record(&ctx, &place, &contact_id, VisibleOptions::default()).await?;
    if contact.kind != CONTACT {
        return Err(invalid("contactId", "That Record is no Contact; give the id of a Contact.").into());
    }
    require_kind_right(&ctx, &place, CONTACT, RoleAction::Edit, Some(MODULE), None).await?;
    if row.typed.contact_id.as_deref() == Some(contact.id.as_str()) {
        return Err(invalid("contactId", "This Opportunity is already for that Contact; additional Contacts are others.").into());
    }
    let linked = one(
        db,
        "SELECT id, label_id FROM record_links WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
           AND ((from_id = $3 AND to_id = $4) OR (from_id = $4 AND to_id = $3)) ORDER BY created_at, id LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(&row.id), text(&contact.id)],
    )
    .await?;
    if let Some(linked) = linked {
        return Ok(kept(&ctx, json!({ "id": linked.string("id"), "opportunityId": row.id, "contactId": contact.id, "labelId": linked.string("label_id") })));
    }
    let counted = one(
        db,
        "SELECT count(DISTINCT o.id) AS n FROM record_links l
         JOIN records o ON o.sub_account_id = l.sub_account_id AND o.account_id = l.account_id
           AND o.id = CASE WHEN l.from_id = $3 THEN l.to_id ELSE l.from_id END AND o.kind = 'contact' AND o.deleted_at IS NULL
         WHERE l.sub_account_id = $1 AND l.account_id = $2 AND (l.from_id = $3 OR l.to_id = $3) AND l.deleted_at IS NULL
           AND o.id IS DISTINCT FROM $4::uuid",
        &[text(&place.sub_account_id), text(&place.account_id), text(&row.id), Param::from(row.typed.contact_id.clone())],
    )
    .await?;
    if counted.and_then(|r| r.i64("n")).unwrap_or(0) >= MAX_ADDITIONAL {
        return Err(invalid("contactId", format!("This Opportunity has {MAX_ADDITIONAL} additional Contacts already, the most it takes. Remove one before adding another.")).into());
    }
    let label = standard_link_label(&ctx, db, &place, "contact", "opportunity", CONTACT, KIND).await?;
    let contact_first = label.from_kind == CONTACT;
    let contact_one = if contact_first { !label.from_many } else { !label.to_many };
    let opportunity_one = if contact_first { !label.to_many } else { !label.from_many };
    if contact_one || opportunity_one {
        let taken = rows(
            db,
            "SELECT from_id, to_id FROM record_links WHERE sub_account_id = $1 AND account_id = $2 AND label_id = $3 AND deleted_at IS NULL
             AND (from_id = ANY ($4::uuid[]) OR to_id = ANY ($4::uuid[]))",
            &[text(&place.sub_account_id), text(&place.account_id), text(&label.id), Param::array(&[row.id.clone(), contact.id.clone()])],
        )
        .await?;
        let side = |r: &madops_base::db::Row, first: bool| if first { r.string("from_id") } else { r.string("to_id") };
        if contact_one && taken.iter().any(|l| side(l, contact_first) == contact.id) {
            return Err(invalid("contactId", format!("The label \"{}\" links a Contact to one Opportunity, and this Contact has one already. Remove that link first.", label.name)).into());
        }
        if opportunity_one && taken.iter().any(|l| side(l, !contact_first) == row.id) {
            return Err(invalid("contactId", format!("The label \"{}\" links an Opportunity to one Contact, and this Opportunity has one already. Remove that link first.", label.name)).into());
        }
    }
    let (from_id, to_id) = if contact_first { (contact.id.clone(), row.id.clone()) } else { (row.id.clone(), contact.id.clone()) };
    let link = add_links(db, &place, &[NewLink { from_id, to_id, label_id: label.id.clone() }]).await?.into_iter().next().ok_or_else(|| Error::other("a new link came back empty"))?;
    changed(&ctx, "link", &link.id, None, (&link_snapshot(&link), link.version));
    Ok(json!({ "id": link.id, "opportunityId": row.id, "contactId": contact.id, "labelId": label.id }))
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "opportunities.contacts.add",
        title: "Add a Contact to an Opportunity",
        description: "Use this to add another Contact to an Opportunity besides the one it is for (contactId), such as a second decision maker, up to 10 of them. They are linked as Records link, so records.links.list shows them and records.links.remove takes one off. A Contact already linked to it is left as it is.",
        input: z::object([("id", ID.clone().describe("The Opportunity.")), ("contactId", ID.clone().describe("The Contact to add."))]),
        output: z::object([
            ("id", ID.clone().describe("The link, which records.links.remove takes off.")),
            ("opportunityId", ID.clone()),
            ("contactId", ID.clone()),
            ("labelId", ID.clone()),
        ]),
        tables: vec!["record_links", "link_labels"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID, "contactId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c" })],
        handler: handler(add),
        ..Tool::default()
    })]
}
