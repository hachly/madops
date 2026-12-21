// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, Place};
use madops_base::db::{DbError, Param};
use madops_base::error::Error;
use madops_base::record::{db_of, forbidden, invalid, json_object, not_found};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{
    ActionClass, CopyRule, Permission, RoleAction, Tool, ToolScope, UndoRule, handler,
};
use madops_base::z;
use base64::Engine as _;
use serde_json::{Value, json};

const ADMIN: &[&str] = &[
    "settings",
    "plan",
    "invite",
    "status",
    "waiver",
    "discount",
    "resource",
    "attribute",
    "resolve",
    "risk",
    "pay",
    "buyout",
    "quote",
];
const MEMBER: &[&str] = &[
    "sign",
    "campaign",
    "archive",
    "grant",
    "claim",
    "preferences",
    "payoutDetails",
];
const LISTS: &[&str] = &[
    "partners",
    "plans",
    "campaigns",
    "referrals",
    "ledger",
    "agreements",
    "payouts",
    "resources",
    "claims",
    "discounts",
    "waivers",
    "team",
    "visits",
    "buyouts",
    "notifications",
];

pub fn tools() -> Vec<Tool> {
    vec![
        endpoint(
            "partners.access",
            "Check Partner Program access",
            "Whether this Account user can open the Partner Program and which programmes are available.",
            false,
            false,
        ),
        endpoint(
            "partners.dashboard",
            "Read the Partner Program",
            "Read your Account's own partnership, campaign results, eligible referrals and financial statements, limited by the Owner's grants.",
            false,
            false,
        ),
        endpoint(
            "partners.admin",
            "Review the Partner Program",
            "Installation Operators can review Account enrolments, signed terms, commissions, payouts and claims.",
            true,
            false,
        ),
        endpoint(
            "partners.update",
            "Manage your partnership",
            "Accept a pending operator-signed offer as Owner, manage referral links and permissions, submit claims or set notification and payout preferences.",
            false,
            true,
        ),
        endpoint(
            "partners.manage",
            "Administer the Partner Program",
            "Configure the programme and plans, sign invitations, resolve referrals and review or record completed manual settlements. Amounts use millionths and rates use basis points.",
            true,
            true,
        ),
    ]
}

fn endpoint(
    name: &'static str,
    title: &'static str,
    description: &'static str,
    staff: bool,
    write: bool,
) -> Tool {
    let probe = name == "partners.access";
    let input = if write {
        z::object([
            ("action", z::enumeration(if staff { ADMIN } else { MEMBER })),
            ("data", z::record(z::string(), z::unknown())),
        ])
    } else {
        z::object([])
    };
    Tool {
        name,
        title,
        description,
        input,
        output: z::object([]).loose(),
        scope: ToolScope::Account,
        principals: vec![if staff {
            PrincipalKind::Operator
        } else {
            PrincipalKind::User
        }],
        // partners.permissions() also requires agency ownership or a specific grant.
        for_agencies: !staff,
        permission: Permission {
            module: if staff { "operations" } else { "clients" },
            action: if staff && write {
                RoleAction::Edit
            } else {
                RoleAction::View
            },
        },
        action_class: if write {
            ActionClass::Irreversible
        } else {
            ActionClass::Read
        },
        undo: UndoRule::none(if write {
            "Signed terms and settlements are historical records. Make a new amendment or adjustment."
        } else {
            "Read only."
        }),
        tables: if write {
            vec![
                "partners.partners",
                "partners.history",
                "partners.campaigns",
                "partners.settings",
                "partners.plans",
                "partners.ledger",
                "partners.payouts",
                "partners.agreements",
                "partners.team",
                "partners.waivers",
                "partners.discounts",
                "partners.resources",
                "partners.buyouts",
                "partners.referrals",
                "partners.claims",
                "partners.notifications",
                "billing.mail",
            ]
        } else {
            vec![]
        },
        copy: CopyRule::not_applicable(
            "A partnership belongs to its Account and cannot be copied.",
        ),
        examples: vec![if !write {
            json!({})
        } else if staff {
            json!({"action":"quote","data":{"partnerId":"11111111-1111-4111-8111-111111111111"}})
        } else {
            json!({"action":"preferences","data":{"digest":"weekly","email":true,"inApp":true,"events":["signup","paid"]}})
        }],
        handler: handler(move |input, ctx| async move {
            if write {
                change(input, ctx, staff).await
            } else {
                dashboard(ctx, staff, probe).await
            }
        }),
        ..Tool::default()
    }
}

fn failure(e: DbError) -> Error {
    match e.code() {
        Some("42501") => forbidden(
            "You do not have permission to perform this partner action.",
            None,
        )
        .into(),
        Some("P0001") => invalid("data", e.message().to_owned()).into(),
        Some("P0002") => not_found().into(),
        Some("23505") => invalid(
            "data",
            "This code, name or payment reference is already in use.",
        )
        .into(),
        Some(code) if code.starts_with("22") || code.starts_with("23") => invalid(
            "data",
            "Check the partner details, identifiers, dates and amounts.",
        )
        .into(),
        _ => e.into(),
    }
}

fn day(at: &Value) -> String {
    at.as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.format("%-d %b %Y").to_string())
        .unwrap_or_default()
}

async fn signed_copies(ctx: &Ctx, id: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let read = db
        .query_opt(
            "SELECT partners.dashboard($1,$2) AS answer",
            &[Param::from("false"), Param::from("false")],
        )
        .await
        .map_err(failure)?
        .map(|row| row.value("answer"));
    let agreement = read.and_then(|data| {
        data["agreements"]
            .as_array()
            .and_then(|list| list.iter().find(|a| a["id"].as_str() == Some(id)).cloned())
    });
    let mut pdf = None;
    if let Some(a) = agreement {
        let signed = crate::agreement_pdf::SignedAgreement {
            id: id.to_owned(),
            body: a["body"].as_str().unwrap_or_default().to_owned(),
            program_signature: a["signature"].as_str().unwrap_or_default().to_owned(),
            program_signed: day(&a["created_at"]),
            owner_signature: a["owner_signature"].as_str().unwrap_or_default().to_owned(),
            owner_signed: day(&a["signed_at"]),
            digest: a["digest"].as_str().unwrap_or_default().to_owned(),
        };
        if let Ok(bytes) = crate::agreement_pdf::signed_pdf(&ctx.services.seams(), &signed).await {
            pdf = Some(base64::engine::general_purpose::STANDARD.encode(bytes));
        }
    }
    db.query_opt(
        "SELECT partners.mail_signed($1::uuid, $2)",
        &[Param::from(id), pdf.as_deref().map_or(Param::Null, Param::from)],
    )
    .await
    .map_err(failure)?;
    Ok(())
}

fn camel(key: &str) -> String {
    let mut parts = key.split('_');
    let mut name = parts.next().unwrap_or_default().to_owned();
    for word in parts {
        let mut chars = word.chars();
        if let Some(c) = chars.next() {
            name.push(c.to_ascii_uppercase());
            name.extend(chars);
        }
    }
    name
}

async fn dashboard(ctx: Ctx, staff: bool, probe: bool) -> Result<Value, Error> {
    let row = db_of(&ctx)?
        .query_opt(
            "SELECT partners.dashboard($1,$2) AS answer",
            &[
                Param::from(probe.to_string()),
                Param::from(staff.to_string()),
            ],
        )
        .await
        .map_err(failure)?
        .ok_or_else(not_found)?;
    let mut result = row.value("answer");
    if probe {
        return Ok(result);
    }
    for &list in LISTS {
        if !result[list].is_array() {
            result[list] = json!([]);
        }
        if let Some(items) = result[list].as_array_mut() {
            for item in items {
                if let Some(map) = item.as_object_mut() {
                    *map = std::mem::take(map)
                        .into_iter()
                        .map(|(k, v)| (camel(&k), v))
                        .collect();
                }
            }
        }
    }
    Ok(result)
}

async fn change(input: Value, ctx: Ctx, staff: bool) -> Result<Value, Error> {
    let action = input["action"].as_str().unwrap_or_default();
    let data = &input["data"];
    if let Some(pdf) = data["pdf"].as_str().filter(|s| !s.is_empty()) {
        let payload = pdf
            .strip_prefix("data:application/pdf;base64,")
            .unwrap_or(pdf);
        if !payload.starts_with("JVBERi0") || payload.len() > 2_796_204 {
            return Err(invalid("data.pdf", "Provide a PDF up to 2 MiB.").into());
        }
    }
    let row = db_of(&ctx)?
        .query_opt(
            "SELECT partners.change($1,$2,$3) AS answer",
            &[
                Param::from(staff.to_string()),
                Param::from(action),
                Param::json(data),
            ],
        )
        .await
        .map_err(failure)?
        .ok_or_else(not_found)?;
    let result = row.value("answer");
    if !staff && action == "sign" {
        if let Some(id) = result["id"].as_str() {
            signed_copies(&ctx, id).await?;
        }
    }
    let audit = json_object(&json!({"action":action,"changeId":result["changeId"]}));
    let mut change = ChangeLine::new(
        "partner-change",
        result["changeId"].as_str().unwrap_or_default().to_owned(),
        None,
        Some(audit.clone()),
        None,
        1,
    );
    change.sub_account = Place::Account;
    ctx.activity.change(change);
    ctx.activity
        .event(BusinessEventInput::new("partners.program.changed", audit));
    Ok(result)
}
