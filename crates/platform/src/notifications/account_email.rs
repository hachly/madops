// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use madops_base::context::{BusinessEventInput, CallResult, Ctx};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::kit::app_link;
use madops_base::record::country::reader_language;
use madops_base::record::{invalid, not_found, one};
use madops_base::seams::declared::platform::{MailAttachment, OutgoingEmail};
use madops_base::shared::words::language_of;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::emails::{account_email, signup_taken_email};
use super::signup_code::signup_code_email;
use super::mail::{FromOf, from_of, send_mail};
use crate::sign_in::{Who, sign_in_user};
use crate::util::{defaults, id, js_trim, migrator, platform_of, platform_tool};
use madops_base::json::text_of as str_at;

const SUPPRESSION_CHECK: &str = "email-suppressions.check";
const MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;
const SENT_NONE: &str = "An email that went cannot be called back.";

fn base64_byte_length(text: &str) -> usize {
    let mut bytes = text.encode_utf16().count();
    let units: Vec<u16> = text.encode_utf16().collect();
    if bytes > 0 && units[bytes - 1] == u16::from(b'=') {
        bytes -= 1;
    }
    if bytes > 1 && units[bytes - 1] == u16::from(b'=') {
        bytes -= 1;
    }
    (bytes * 3) >> 2
}

async fn page_link(platform: &madops_base::runtime::Platform, account_id: &str, page: &str) -> Option<String> {
    if !madops_base::kit::is_app_page(page) {
        return None;
    }
    let brands = madops_base::seams::declared::brands::brands(&platform.seams)?;
    let host = brands.app_host(account_id, None, true).await.ok().flatten().filter(|h| madops_base::shared::domain_name::routable(h))?;
    app_link(&host, page).ok()
}

async fn send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let platform = platform_of(&ctx)?;
    let db = migrator(&platform).await?;
    let account_id = ctx.tenant.account_id.clone();
    let asked = input.get("to").cloned().unwrap_or(Value::Null);
    let to = match asked.get("userId").and_then(Value::as_str) {
        Some(user_id) => {
            let user = one(&db, "SELECT email FROM users WHERE account_id = $1 AND id = $2 AND deactivated_at IS NULL", &[Param::from(account_id.as_str()), Param::from(user_id)]).await?;
            let Some(user) = user else { return Err(not_found().into()) };
            js_trim(&user.string("email")).to_lowercase()
        }
        None => js_trim(str_at(&asked, "email")).to_lowercase(),
    };
    let attachment = input.get("attachment").filter(|a| a.is_object());
    if let Some(attachment) = attachment
        && base64_byte_length(str_at(attachment, "contentBase64")) > MAX_ATTACHMENT_BYTES
    {
        return Err(invalid("attachment", "An attachment is at most 10 MB.").into());
    }
    let checked = match ctx.tools().call(SUPPRESSION_CHECK, json!({ "addresses": [to] })).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => return Err(error.into()),
    };
    let Some(suppressed) = checked.get("suppressed").and_then(Value::as_array) else {
        return Err(Error::other("Cannot read properties of undefined (reading 'length')"));
    };
    if !suppressed.is_empty() {
        ctx.activity.event(BusinessEventInput::new("account-emails.skipped", Map::from_iter([("purpose".to_owned(), json!(str_at(&input, "purpose")))])));
        return Ok(json!({ "to": to, "outcome": "suppressed" }));
    }
    let FromOf { from, look, .. } = from_of(&platform, &db, &account_id, None, None).await?;
    let subject = str_at(&input, "subject");
    let purpose = str_at(&input, "purpose");
    let unsubscribe = input.get("unsubscribe").and_then(Value::as_str);
    let link = match input.get("action").filter(|a| a.is_object()) {
        Some(action) => page_link(&platform, &account_id, str_at(action, "page")).await.map(|url| (str_at(action, "label").to_owned(), url)),
        None => None,
    };
    let language = reader_language(&db, &account_id, None, None).await?;
    let mail = account_email(&look, language, subject, str_at(&input, "text"), unsubscribe, link.as_ref().map(|(label, url)| (label.as_str(), url.as_str())));
    let headers = unsubscribe.map(|url| BTreeMap::from([("List-Unsubscribe".to_owned(), format!("<{url}>")), ("List-Unsubscribe-Post".to_owned(), "List-Unsubscribe=One-Click".to_owned())]));
    let attachments = attachment.map(|a| {
        vec![MailAttachment { file_name: str_at(a, "fileName").to_owned(), content_type: str_at(a, "contentType").to_owned(), content_base64: str_at(a, "contentBase64").to_owned() }]
    });
    let email = OutgoingEmail { from, to: vec![to.clone()], subject: subject.to_owned(), text: mail.text, html: mail.html, headers, attachments, ..OutgoingEmail::default() };
    send_mail(&platform, &email).await?;
    let mut data = Map::new();
    data.insert("purpose".into(), json!(purpose));
    data.insert("attachments".into(), json!(if attachment.is_some() { 1 } else { 0 }));
    ctx.activity.event(BusinessEventInput::new("account-emails.sent", data));
    Ok(json!({ "to": to, "outcome": "sent" }))
}

async fn signup(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let platform = platform_of(&ctx)?;
    let db = migrator(&platform).await?;
    let account_id = ctx.tenant.account_id.clone();
    let FromOf { from, look, .. } = from_of(&platform, &db, &account_id, None, None).await?;
    let to = js_trim(str_at(&input, "to")).to_lowercase();
    let host = str_at(&input, "host");
    let place = one(&db, "SELECT account_id, brand_id FROM identity.host_brand($1) WHERE kind = 'app' AND account_id <> $2", &[Param::from(host), Param::from(account_id.as_str())]).await?;
    let user = match &place {
        Some(place) => sign_in_user(&db, &place.string("account_id"), &place.string("brand_id"), Who::Email(&to)).await?,
        None => None,
    };
    let sign_in = match user {
        Some(_) => Some(app_link(host, "/sign-in")?),
        None => None,
    };
    let laid = signup_taken_email(&look, reader_language(&db, &account_id, None, None).await?, sign_in.as_deref());
    let email = OutgoingEmail { from, to: vec![to.clone()], subject: laid.subject, text: laid.text, html: laid.html, ..OutgoingEmail::default() };
    send_mail(&platform, &email).await?;
    let mut data = Map::new();
    data.insert("purpose".into(), json!("transactional:signup"));
    data.insert("attachments".into(), json!(0));
    ctx.activity.event(BusinessEventInput::new("account-emails.sent", data));
    Ok(json!({ "to": to }))
}

async fn signup_code(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let platform = platform_of(&ctx)?;
    let db = migrator(&platform).await?;
    let account_id = ctx.tenant.account_id.clone();
    let FromOf { from, look, .. } = from_of(&platform, &db, &account_id, None, None).await?;
    let to = js_trim(str_at(&input, "to")).to_lowercase();
    let language = match input.get("language").and_then(Value::as_str) {
        Some(asked) => language_of(Some(asked)),
        None => reader_language(&db, &account_id, None, None).await?,
    };
    let laid = signup_code_email(&look, language, str_at(&input, "code"));
    let email = OutgoingEmail { from, to: vec![to.clone()], subject: laid.subject, text: laid.text, html: laid.html, ..OutgoingEmail::default() };
    send_mail(&platform, &email).await?;
    let mut data = Map::new();
    data.insert("purpose".into(), json!("transactional:signup-code"));
    data.insert("attachments".into(), json!(0));
    ctx.activity.event(BusinessEventInput::new("account-emails.sent", data));
    Ok(json!({ "to": to }))
}

pub fn account_email_tools() -> Vec<Tool> {
    let send_tool = platform_tool(Tool {
        name: "account-emails.send",
        title: "Send an Account's system email",
        description: "The platform's own job only: emails one of the Account's Users (by id) or one outside address from the Account's Brand, with text, at most one PDF and at most one button to a page of the app, for an informational purpose such as a scheduled report or a warning the Account set up, never marketing. It keeps the signed unsubscribe link it is given and skips a suppressed address. Each recipient is one call, so an operation key per recipient sends it once.",
        input: z::object([
            ("to", z::union(vec![z::object([("userId", id())]), z::object([("email", z::email().max(320))])])),
            ("subject", z::string().trim().min(1).max(300)),
            ("text", z::string().min(1).max(100_000)),
            ("purpose", z::enumeration(&["informational:report", "informational:warning"])),
            ("attachment", z::object([("fileName", z::string().trim().min(1).max(200)), ("contentType", z::literal("application/pdf")), ("contentBase64", z::base64())]).optional()),
            ("unsubscribe", z::url().max(2_000).optional()),
            ("action", z::object([("label", z::string().trim().min(1).max(80)), ("page", z::string().min(1).max(300))]).optional()),
        ]),
        output: z::object([("to", z::string()), ("outcome", z::enumeration(&["sent", "suppressed"]))]),
        tables: vec!["activity_log"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none(SENT_NONE),
        scope: ToolScope::Account,
        principals: vec![PrincipalKind::System],
        permission: Permission { module: "settings", action: RoleAction::View },
        includes: vec![SUPPRESSION_CHECK],
        examples: vec![json!({ "to": { "email": "owner@example.com" }, "subject": "Your report", "text": "Booked appointments: 12", "purpose": "informational:report" })],
        handler: handler(send),
        ..defaults()
    });
    let signup_tool = platform_tool(Tool {
        name: "account-emails.signup",
        title: "Email a sign-up whose email is in use",
        description: "Part of signing up for an Account on our neutral host, when the email is in use already: emails that address an offer to sign in instead, from the install's own Brand. Anywhere else there is no such tool.",
        input: z::object([("to", z::email().max(320)), ("accountName", z::string().trim().min(1).max(200).optional()), ("host", z::string().min(1).max(253))]),
        output: z::object([("to", z::string())]),
        tables: vec!["activity_log"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none(SENT_NONE),
        scope: ToolScope::Account,
        principals: vec![PrincipalKind::Visitor],
        permission: Permission { module: "users", action: RoleAction::Create },
        nested_in: Some(vec!["accounts.signup.create", "accounts.signup.email-code.send"]),
        examples: vec![json!({ "to": "pat@northwind.example", "accountName": "Northwind Digital", "host": "app.madops.example" })],
        handler: handler(signup),
        ..defaults()
    });
    let code_tool = platform_tool(Tool {
        name: "account-emails.signup-code",
        title: "Email a sign-up code",
        description: "Part of signing up for an Account on our neutral host with an email: emails that address the 6-digit code that confirms it, from the install's own Brand. Anywhere else there is no such tool.",
        input: z::object([("to", z::email().max(320)), ("code", madops_base::typed_secrets::not_a_guess(z::string().regex("^[0-9]{6}$", None))), ("language", z::string().max(35).optional())]),
        output: z::object([("to", z::string())]),
        tables: vec!["activity_log"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none(SENT_NONE),
        scope: ToolScope::Account,
        principals: vec![PrincipalKind::Visitor],
        permission: Permission { module: "users", action: RoleAction::Create },
        nested_in: Some(vec!["accounts.signup.email-code.send"]),
        examples: vec![json!({ "to": "pat@northwind.example", "code": "123456" })],
        handler: handler(signup_code),
        ..defaults()
    });
    vec![send_tool, signup_tool, code_tool]
}
