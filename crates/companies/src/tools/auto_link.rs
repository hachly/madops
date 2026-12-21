// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::record::{
    EXAMPLE_ID, ID, LinkLabel, NewLink, Place, Taken, VisibleOptions, add_links, changed, db_of, find_records, invalid, link_snapshot, load_link_label, lock_standard_link_label,
    not_found, place_of, record_tool, rows, seen_ids, standard_link_label, standard_values, take_again, take_records, text, visible_record,
};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::company::{Extras, add_company, domain_holder};
use crate::store::{KIND, Typed};
use crate::tools::settings::load_settings;
use crate::values::{business_domain, checked_domain, is_webmail};

const CONTACT: &str = "contact";
pub const LINK_BATCH: usize = 1000;

async fn label_for(ctx: &Ctx, db: &Db, place: &Place, chosen: Option<&str>) -> Result<LinkLabel, Error> {
    if let Some(chosen) = chosen {
        let label = load_link_label(db, place, chosen).await?;
        if let Some(label) = label {
            let mut kinds = [label.from_kind.clone(), label.to_kind.clone()];
            kinds.sort_by(|a, b| js::cmp16(a, b));
            if label.deleted_at.is_none() && kinds.join(",") == format!("{KIND},{CONTACT}") {
                return Ok(label);
            }
        }
    }
    standard_link_label(ctx, db, place, "employee", "company", CONTACT, KIND).await
}

struct Live {
    from: String,
    to: String,
}

async fn live_links(db: &Db, place: &Place, label_id: &str, ids: &[String]) -> Result<Vec<Live>, Error> {
    let found = rows(
        db,
        "SELECT from_id AS \"from\", to_id AS \"to\" FROM record_links WHERE sub_account_id = $1 AND account_id = $2 AND label_id = $3 AND deleted_at IS NULL
       AND (from_id = ANY ($4::uuid[]) OR to_id = ANY ($4::uuid[]))",
        &[text(&place.sub_account_id), text(&place.account_id), text(label_id), Param::array(ids)],
    )
    .await?;
    Ok(found.iter().map(|r| Live { from: r.string("from"), to: r.string("to") }).collect())
}

fn unique(list: impl IntoIterator<Item = String>) -> Vec<String> {
    list.into_iter().collect::<IndexSet<_>>().into_iter().collect()
}

fn sorted(mut list: Vec<String>) -> Vec<String> {
    list.sort_by(|a, b| js::cmp16(a, b));
    list
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

fn link_out(contact_id: &str, company_id: &str, added: bool) -> Value {
    json!({ "contactId": contact_id, "companyId": company_id, "companyAdded": added })
}

fn pair(contact_first: bool, contact_id: &str, company_id: &str, label_id: &str) -> NewLink {
    if contact_first {
        NewLink { from_id: contact_id.to_owned(), to_id: company_id.to_owned(), label_id: label_id.to_owned() }
    } else {
        NewLink { from_id: company_id.to_owned(), to_id: contact_id.to_owned(), label_id: label_id.to_owned() }
    }
}

async fn add_pairs(ctx: &Ctx, db: &Db, place: &Place, pairs: &[NewLink]) -> Result<(), Error> {
    for made in add_links(db, place, pairs).await? {
        changed(ctx, "link", &made.id, None, (&link_snapshot(&made), made.version));
    }
    Ok(())
}

struct Wanted {
    wanted: IndexMap<String, String>,
    holders: IndexMap<String, Option<String>>,
}

async fn take_domains(ctx: &Ctx, db: &Db, place: &Place, ids: &[String], later: &[String], given: Option<&str>) -> Result<Taken<Wanted>, Error> {
    let mut all = ids.to_vec();
    all.extend(later.iter().cloned());
    let first_read = wanted_domains(db, place, &all, given).await?;
    let taken: Vec<String> = unique(companies_holding(db, place, &unique(first_read.values().cloned())).await?);
    let taken_set: HashSet<String> = taken.iter().cloned().collect();
    let mut both = taken.clone();
    both.extend(all.iter().cloned());
    take_records(db, place, &both, &both).await?;
    visible_contacts(ctx, place, ids).await?;
    let domains = wanted_domains(db, place, &all, given).await?;
    let mut held: IndexMap<String, Option<String>> = IndexMap::new();
    for domain in sorted(unique(domains.values().cloned())) {
        let holder = domain_holder(db, place, &domain, &[]).await?;
        if let Some(holder) = &holder
            && !taken_set.contains(holder)
        {
            return Ok(Taken::MovedSince);
        }
        held.insert(domain, holder);
    }
    let mut linking: IndexMap<String, String> = IndexMap::new();
    for id in ids {
        if let Some(domain) = domains.get(id) {
            linking.insert(id.clone(), domain.clone());
        }
    }
    Ok(Taken::Done(Wanted { wanted: linking, holders: held }))
}

async fn link(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let ids = unique(strings(input.get("contactIds")));
    let own: HashSet<String> = ids.iter().cloned().collect();
    let later: Vec<String> = unique(strings(input.get("later"))).into_iter().filter(|id| !own.contains(id)).collect();
    if let Some(company_id) = input.get("companyId").and_then(Value::as_str) {
        if input.get("domain").is_some() {
            return Err(invalid("companyId", "Give a companyId or a domain, not both.").into());
        }
        let mut all = vec![company_id.to_owned()];
        all.extend(ids.iter().cloned());
        all.extend(later.iter().cloned());
        take_records(db, &place, &all, &all).await?;
        visible_contacts(&ctx, &place, &ids).await?;
        return link_to_company(&ctx, db, &place, &ids, company_id).await;
    }
    let mut given: Option<String> = None;
    if let Some(domain) = input.get("domain").and_then(Value::as_str) {
        let checked = checked_domain(domain, "domain")?;
        if is_webmail(&checked) {
            return Err(invalid("domain", format!("{checked} is a public webmail domain, which never matches or makes a Company.")).into());
        }
        given = Some(checked);
    }
    let Wanted { wanted, holders } = take_again(
        db,
        "The Companies with these domains are being changed. Link these Contacts again.",
        || take_domains(&ctx, db, &place, &ids, &later, given.as_deref()),
        None,
    )
    .await?;
    if wanted.is_empty() {
        return Ok(kept(&ctx, json!({ "links": [] })));
    }
    let label = label_for(&ctx, db, &place, load_settings(db, &place, false).await?.link_label_id.as_deref()).await?;
    let contact_first = label.from_kind == CONTACT;
    let existing = live_links(db, &place, &label.id, &wanted.keys().cloned().collect::<Vec<_>>()).await?;
    let contact_side = |l: &Live| if contact_first { l.from.clone() } else { l.to.clone() };
    let contact_one = if contact_first { !label.from_many } else { !label.to_many };
    let company_one = if contact_first { !label.to_many } else { !label.from_many };
    let linked_contacts: HashSet<String> = existing.iter().map(contact_side).collect();
    let mut by_domain: IndexMap<String, Vec<String>> = IndexMap::new();
    for (contact_id, domain) in &wanted {
        if contact_one && linked_contacts.contains(contact_id) {
            continue;
        }
        by_domain.entry(domain.clone()).or_default().push(contact_id.clone());
    }
    let mut out: Vec<Value> = Vec::new();
    let mut pairs: Vec<NewLink> = Vec::new();
    for domain in sorted(by_domain.keys().cloned().collect()) {
        let contact_ids = by_domain.get(&domain).cloned().unwrap_or_default();
        let mut company_id = holders.get(&domain).cloned().flatten();
        let added = company_id.is_none();
        if let (Some(given), Some(company_id)) = (&given, &company_id) {
            refuse_unseen(&ctx, &place, company_id, given).await?;
        }
        let company_id = match company_id.take() {
            Some(id) => id,
            None => {
                let typed = Typed { name: domain.clone(), domain: Some(domain.clone()), phone: None, email: None, city: None, address: None, auto_created: true };
                add_company(&ctx, db, &place, &typed, Extras::default(), "").await?
            }
        };
        let taken = live_links(db, &place, &label.id, std::slice::from_ref(&company_id)).await?;
        let mut company_free = !company_one || taken.iter().all(|l| (if contact_first { &l.to } else { &l.from }) != &company_id);
        for contact_id in contact_ids {
            if taken.iter().any(|l| contact_side(l) == contact_id) {
                continue;
            }
            if !company_free {
                break;
            }
            pairs.push(pair(contact_first, &contact_id, &company_id, &label.id));
            out.push(link_out(&contact_id, &company_id, added));
            if company_one {
                company_free = false;
            }
        }
    }
    if pairs.is_empty() {
        return Ok(kept(&ctx, json!({ "links": [] })));
    }
    add_pairs(&ctx, db, &place, &pairs).await?;
    Ok(json!({ "links": out }))
}

async fn link_to_company(ctx: &Ctx, db: &Db, place: &Place, contact_ids: &[String], company_id: &str) -> Result<Value, Error> {
    let record = find_records(db, place, &[company_id.to_owned()], false).await?.get(company_id).cloned();
    let Some(record) = record.filter(|r| r.kind == KIND && r.deleted_at.is_none()) else { return Err(not_found().into()) };
    if !seen_ids(ctx, place, std::slice::from_ref(&record)).await?.contains(company_id) {
        return Err(not_found().into());
    }
    let label = label_for(ctx, db, place, load_settings(db, place, false).await?.link_label_id.as_deref()).await?;
    let contact_first = label.from_kind == CONTACT;
    let contact_one = if contact_first { !label.from_many } else { !label.to_many };
    let company_one = if contact_first { !label.to_many } else { !label.from_many };
    let mut ids = contact_ids.to_vec();
    ids.push(company_id.to_owned());
    let existing = live_links(db, place, &label.id, &ids).await?;
    let contact_side = |l: &Live| if contact_first { l.from.clone() } else { l.to.clone() };
    let company_side = |l: &Live| if contact_first { l.to.clone() } else { l.from.clone() };
    let mut company_free = !company_one || !existing.iter().any(|l| company_side(l) == company_id);
    let mut pairs: Vec<NewLink> = Vec::new();
    let mut out: Vec<Value> = Vec::new();
    for contact_id in contact_ids {
        if existing.iter().any(|l| contact_side(l) == *contact_id && company_side(l) == company_id) {
            continue;
        }
        if contact_one && existing.iter().any(|l| contact_side(l) == *contact_id) {
            continue;
        }
        if !company_free {
            break;
        }
        pairs.push(pair(contact_first, contact_id, company_id, &label.id));
        out.push(link_out(contact_id, company_id, false));
        if company_one {
            company_free = false;
        }
    }
    if pairs.is_empty() {
        return Ok(kept(ctx, json!({ "links": [] })));
    }
    add_pairs(ctx, db, place, &pairs).await?;
    Ok(json!({ "links": out }))
}

async fn wanted_domains(db: &Db, place: &Place, ids: &[String], given: Option<&str>) -> Result<IndexMap<String, String>, Error> {
    let emails = match given {
        None => standard_values(db, place, CONTACT, ids, &["email".to_owned()], false).await?,
        Some(_) => IndexMap::new(),
    };
    let mut wanted = IndexMap::new();
    for id in ids {
        let domain = match given {
            Some(given) => Some(given.to_owned()),
            None => business_domain(emails.get(id).and_then(|e| e.get("email")).and_then(Value::as_str)),
        };
        if let Some(domain) = domain {
            wanted.insert(id.clone(), domain);
        }
    }
    Ok(wanted)
}

async fn companies_holding(db: &Db, place: &Place, domains: &[String]) -> Result<Vec<String>, Error> {
    if domains.is_empty() {
        return Ok(Vec::new());
    }
    let found = rows(
        db,
        "SELECT c.id FROM companies c JOIN records r ON r.sub_account_id = c.sub_account_id AND r.account_id = c.account_id AND r.id = c.id AND r.deleted_at IS NULL
     WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.domain = ANY ($3::text[])",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(domains)],
    )
    .await?;
    Ok(found.iter().map(|r| r.string("id")).collect())
}

async fn refuse_unseen(ctx: &Ctx, place: &Place, company_id: &str, domain: &str) -> Result<(), Error> {
    let record = find_records(db_of(ctx)?, place, &[company_id.to_owned()], false).await?.get(company_id).cloned();
    if let Some(record) = record
        && seen_ids(ctx, place, std::slice::from_ref(&record)).await?.contains(company_id)
    {
        return Ok(());
    }
    Err(invalid("domain", format!("A Company you may not see has the domain {domain}, so these Contacts cannot be linked to it.")).into())
}

async fn visible_contacts(ctx: &Ctx, place: &Place, ids: &[String]) -> Result<(), Error> {
    let records = find_records(db_of(ctx)?, place, ids, false).await?;
    let contacts: Vec<_> = records.into_values().filter(|r| r.kind == CONTACT && r.deleted_at.is_none()).collect();
    let seen = seen_ids(ctx, place, &contacts).await?;
    if let Some(id) = ids.iter().find(|id| !seen.contains(*id)) {
        visible_record(ctx, place, id, VisibleOptions::default()).await?;
        return Err(not_found().into());
    }
    Ok(())
}

async fn holders(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    if !load_settings(db, &place, false).await?.auto_link {
        return Ok(json!({ "ids": [] }));
    }
    let emails = strings(input.get("emails"));
    let domains = sorted(unique(emails.iter().filter_map(|e| business_domain(Some(e)))));
    if input.get("hold") != Some(&Value::Bool(true)) {
        return Ok(json!({ "ids": companies_holding(db, &place, &domains).await? }));
    }
    let mut ids: Vec<String> = Vec::new();
    for domain in &domains {
        if let Some(id) = domain_holder(db, &place, domain, &[]).await? {
            ids.push(id);
        }
    }
    if !domains.is_empty() {
        lock_standard_link_label(db, &place, CONTACT, KIND).await?;
    }
    Ok(json!({ "ids": ids }))
}

pub fn auto_link_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "companies.contacts.link",
            title: "Link Contacts to the Companies of their email domains",
            description: "Links each Contact to the Company whose domain is its primary email's domain (or to the one with the domain given), with the link label of the setting for linking Contacts automatically (or the label marked automatic; a Sub-account with no label between Contacts and Companies gets the standard \"employee\" one), adding a Company named after the domain when none has it. Public webmail domains never match or make a Company. Contacts already linked with that label are left as they are. The Contacts tools call it when they add or import Contacts with the setting on.",
            input: z::object([
                ("contactIds", z::array(ID.clone()).min(1).max(LINK_BATCH)),
                ("domain", z::string().max(2048).optional().describe("Link every one of these Contacts to the Company with this domain, whatever their emails, instead of each to its own email's.")),
                ("companyId", ID.clone().optional().describe("Link every one of these Contacts to this Company (one the caller sees), whatever their emails: how a person links a Contact to a Company by hand.")),
                (
                    "later",
                    z::array(ID.clone()).optional().describe(
                        "Contacts the caller links in its later calls of this tool in the same transaction (an import's later batches): this call takes their Companies and domains with its own, so no later call takes one after this call's, out of the order a merge takes them. This call links none of them.",
                    ),
                ),
            ]),
            output: z::object([("links", z::array(z::object([("contactId", ID.clone()), ("companyId", ID.clone()), ("companyAdded", z::boolean())])))]),
            tables: vec!["records", "companies", "record_state", "record_links"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "companies", action: RoleAction::Create },
            examples: vec![json!({ "contactIds": [EXAMPLE_ID] }), json!({ "contactIds": [EXAMPLE_ID], "domain": "northwind.example" })],
            handler: handler(link),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "companies.contacts.holders",
            title: "Find the Companies a batch of new Contacts may link to",
            description: "For adding prospects to the CRM with automatic Company links enabled. The caller takes these Companies before the Contacts, then checks the domains again under their locks. It never hands these ids to its caller.",
            input: z::object([("emails", z::array(z::string().max(320)).max(100)), ("hold", z::boolean())]),
            output: z::object([("ids", z::array(ID.clone()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "companies", action: RoleAction::Create },
            nested_in: Some(vec!["prospects.add-to-crm"]),
            examples: vec![json!({ "emails": ["lee@example.com"], "hold": false })],
            handler: handler(holders),
            ..Tool::default()
        }),
    ]
}
