// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::{Error, ErrorCode};
use madops_base::js::date_parse;
use madops_base::kit::staff_mail::{MailReader, cut, mail_input, mail_output, one_line, told, unseen, user_name, written};
use madops_base::kit::{fix_page, hide_secrets, reader_as};
use madops_base::record::{EXAMPLE_ID, db_of, may_do, place_country, place_of, place_zone, record_tool};
use madops_base::shared::email_layout::EmailBlock;
use madops_base::shared::wall_clock::{date_of, time_in_words};
use madops_base::shared::words::{joined, long_day};
use madops_base::tenant::{Principal, PrincipalKind};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use super::str_of;
use crate::store::{VisibleOptions, visible_task};
use crate::task::{Source, hidden_own, name_linked, read_task};

const TITLE: usize = 200;

async fn describe(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let me = str_of(&input, "userId").unwrap_or_default().to_owned();
    let user = Principal { kind: PrincipalKind::User, id: me.clone(), on_behalf_of: None };
    let Some(reader) = reader_as(&ctx, user, "tasks.get").await? else { return Ok(unseen(&input)) };
    if !may_do(&reader, &place, "tasks", RoleAction::View).await? {
        return Ok(unseen(&input));
    }
    let id = str_of(&input, "id").unwrap_or_default();
    let found = match visible_task(&reader, &place, id, VisibleOptions::default()).await {
        Ok(found) => found,
        Err(Error::Tool(error)) if matches!(error.code, ErrorCode::NotFound | ErrorCode::Forbidden) => return Ok(unseen(&input)),
        Err(error) => return Err(error),
    };
    let mut task = read_task(db, &place, Source::Loaded(found.record, found.row), &reader.visibility, ctx.now()).await?;
    name_linked(&reader, &place, std::slice::from_mut(&mut task)).await?;
    let mail = MailReader::of(&input, ctx.now());
    let zone = place_zone(db, &place).await?;
    let title = cut(&one_line(&hide_secrets(str_of(&task, "title").unwrap_or_default())), TITLE);
    let country = place_country(db, &place).await?;
    let what = str_of(&input, "what").unwrap_or_default();
    let due_at = str_of(&task, "dueAt").and_then(date_parse);
    let hides_due = hidden_own(&reader.visibility).contains("dueAt");
    if due_at.is_none() && !hides_due && matches!(what, "due" | "reminded") {
        return Ok(unseen(&input));
    }
    let due = due_at.map(|at| {
        let (day, time) = (date_of(at, &zone), time_in_words(at, &zone, mail.clock));
        if day == date_of(mail.now, &zone) { mail.notice("today", &[("time", &time)]) } else { format!("{}, {time}", long_day(&mail.language, day.as_str(), country.as_deref())) }
    });
    let giver = match str_of(&input, "by").filter(|by| *by != me) {
        Some(by) => user_name(db, &place.account_id, by).await?,
        None => None,
    };
    let (subject, head) = match (what, giver) {
        ("assigned", Some(by)) => (mail.subject(&mail.notice("taskFrom", &[("name", &by)]), &title), mail.teammate(&by, mail.notice("taskGiven", &[]), mail.now)),
        _ => {
            let head = match (what, &due) {
                ("due", _) if due_at.is_none_or(|at| at <= mail.now) => mail.notice("dueNow", &[]),
                ("due" | "reminded", Some(due)) => mail.notice("dueAt", &[("when", due)]),
                ("reminded", None) => mail.notice("due", &[]),
                ("can-start", _) => mail.notice("canStart", &[]),
                _ => mail.notice("taskGiven", &[]),
            };
            (mail.subject(&head, &title), EmailBlock::Heading { text: head })
        }
    };
    let description = written(str_of(&task, "description").unwrap_or_default());
    let mut blocks = vec![head, EmailBlock::Message { text: description, label: None, quote: None, title: Some(title.clone()) }];
    let about: Vec<String> = task["about"].as_array().into_iter().flatten().filter_map(|r| r["name"].as_str()).filter(|name| !name.is_empty()).map(str::to_owned).collect();
    let mut rows: Vec<(String, String)> = due.filter(|_| what != "reminded").into_iter().map(|due| (mail.notice("due", &[]), due)).collect();
    if !about.is_empty() {
        rows.push((mail.notice("about", &[]), joined(&mail.language, &about)));
    }
    if !rows.is_empty() {
        blocks.push(EmailBlock::Rows { rows });
    }
    told(&subject, &title, &blocks, Some(fix_page(Some(place.sub_account_id.as_str()), &format!("tasks/{id}"))), &mail.open("task"))
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "tasks.notification.describe",
        title: "Describe a Task for a Notification's email",
        description: "For the Notifications mailer only: a Task as a User may see it now: who gave it, its description, when it is due and whom it is about. One that was deleted, or that they may not see, is answered as not seen.",
        input: mail_input(vec![("what", z::enumeration(&["assigned", "can-start", "reminded", "due"]))]),
        output: mail_output(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "tasks", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        examples: vec![json!({ "userId": EXAMPLE_ID, "id": EXAMPLE_ID, "title": "You were assigned a Task", "timeZone": "America/New_York", "clock": "12h", "language": "en", "what": "assigned" })],
        handler: handler(describe),
        ..Tool::default()
    })]
}
