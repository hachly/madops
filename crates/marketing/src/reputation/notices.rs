// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::{Error, ErrorCode};
use madops_base::js::date_parse;
use madops_base::kit::staff_mail::{IN_MESSAGE, MailReader, cut, mail_input, mail_output, one_line, told, unseen};
use madops_base::kit::{fix_page, reader_as};
use madops_base::record::{EXAMPLE_ID, db_of, may_do, place_of, record_tool};
use madops_base::shared::email_layout::EmailBlock;
use madops_base::tenant::{Principal, PrincipalKind};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use serde_json::{Value, json};

use crate::objects::{field, text};
use crate::reputation::common::{MANUAL, live_review, review_out, sites_of};

async fn describe(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let user = Principal { kind: PrincipalKind::User, id: text(&input["userId"]), on_behalf_of: None };
    let Some(reader) = reader_as(&ctx, user, "reviews.get").await? else { return Ok(unseen(&input)) };
    if !may_do(&reader, &place, "reputation", RoleAction::View).await? {
        return Ok(unseen(&input));
    }
    let row = match live_review(db, &place, &text(&input["id"]), false).await {
        Ok(row) if field(&row, "removed_at").is_null() => row,
        Ok(_) => return Ok(unseen(&input)),
        Err(Error::Tool(error)) if error.code == ErrorCode::NotFound => return Ok(unseen(&input)),
        Err(error) => return Err(error),
    };
    let review = review_out(&sites_of(&ctx).await?, &row);
    let mail = MailReader::of(&input, ctx.now());
    let rating = review["rating"].as_f64().unwrap_or_default().round().clamp(0.0, 5.0) as usize;
    let new = mail.notice("newReview", &[]);
    let author = Some(one_line(&text(&review["author"]))).filter(|name| !name.is_empty()).unwrap_or_else(|| new.clone());
    let site = if field(&row, "site").as_str() == Some(MANUAL) {
        field(&row, "platform").as_str().filter(|p| !p.is_empty()).map_or_else(|| mail.notice("byHand", &[]), str::to_owned)
    } else {
        text(&review["siteLabel"])
    };
    let said = cut(&text(&review["body"]), IN_MESSAGE);
    let stars = format!("{}{}", "★".repeat(rating), "☆".repeat(5 - rating));
    let left = review["leftAt"].as_str().and_then(date_parse).unwrap_or(mail.now);
    let mut blocks = vec![EmailBlock::Sender { name: author.clone(), at: mail.at(left), source: format!("{stars} · {site}"), picture: None, mark: None }];
    if !said.is_empty() {
        blocks.push(EmailBlock::Message { text: said.clone(), label: None, quote: None, title: None });
    }
    let subject = mail.subject(&format!("{author}, {rating}★"), if said.is_empty() { &new } else { &said });
    told(&subject, &said, &blocks, Some(fix_page(Some(place.sub_account_id.as_str()), "reputation")), &mail.notice("openReviews", &[]))
}

pub fn notice_tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "reviews.notification.describe",
        title: "Describe a review for a Notification's email",
        description: "For the Notifications mailer only: a new review as a User may see it now: who left it, where, its stars and its words. One that was deleted or taken down, or that they may not see, is answered as not seen.",
        input: mail_input(Vec::new()),
        output: mail_output(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "reputation", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        examples: vec![json!({ "userId": EXAMPLE_ID, "id": EXAMPLE_ID, "title": "New review", "timeZone": "America/New_York", "clock": "12h", "language": "en" })],
        handler: handler(describe),
        ..Tool::default()
    })]
}
