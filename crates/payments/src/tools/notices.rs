// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::kit::staff_mail::{IN_QUOTE, MailReader, cut, mail_input, mail_output, one_line, told, unseen};
use madops_base::kit::{fix_page, hide_secrets, reader_as};
use madops_base::record::kinds::{kind_spec, standard_values};
use madops_base::record::asked::unseen_ids;
use madops_base::record::{hidden_keys, may_do, names_shown, place_country, place_zone, reads_contacts};
use madops_base::shared::email_layout::EmailBlock;
use madops_base::shared::phone::display_phone;
use madops_base::shared::wall_clock::date_of;
use madops_base::shared::words::{long_day, money_said, words};
use madops_base::tenant::{Principal, PrincipalKind};
use madops_base::tool::{RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::common::{db_of, pay_tool, place_of};
use crate::schemas::{EXAMPLE_ID, id};
use crate::invoice_terms::{part_name, parts_of};
use crate::ledger::REFUSED;
use crate::store::{invoice_row, payment_row, subscription_row};
use crate::tools::subscriptions::product_name;
use crate::util::{arr, get, ms_of, n, s, st};

async fn describe(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx)?;
    let user = Principal { kind: PrincipalKind::User, id: st(&input, "userId"), on_behalf_of: None };
    let Some(reader) = reader_as(&ctx, user, "contacts.get").await? else { return Ok(unseen(&input)) };
    let contact = st(&input, "id");
    if unseen_ids(&reader, &place, std::slice::from_ref(&contact)).await?.contains(&contact) {
        return Ok(unseen(&input));
    }
    let mail = MailReader::of(&input, ctx.now());
    let what = st(&input, "what");
    let paid = may_do(&reader, &place, "payments", RoleAction::View).await?;
    let label = mail.notice(match what.as_str() { "overdue" => "overdue", "lost" => "subscriptionEnded", _ => "paymentFailed" }, &[]);

    let mut amount = input["amount"].as_i64().zip(s(&input, "currency"));
    let mut rows: Vec<(String, String)> = Vec::new();
    let mut add = |label: String, value: String| if !value.is_empty() { rows.push((label, value)) };
    if paid {
        let mut reason = s(&input, "reason");
        let country = place_country(db, &place).await?;
        if let Some(id) = s(&input, "paymentId")
            && let Some(payment) = payment_row(db, &place, &id, false).await?
        {
            amount = Some((n(&payment, "amount_micros"), st(&payment, "currency")));
            reason = s(&payment, "failure");
        }
        if let Some((amount, currency)) = &amount {
            add(mail.notice("amount", &[]), money_said(&mail.language, *amount, currency));
        }
        if let Some(id) = s(&input, "invoiceId")
            && let Some(invoice) = invoice_row(db, &place, &id, false).await?
        {
            let part = arr(&invoice, "payment_schedule").iter().position(|part| s(part, "id").is_some_and(|id| Some(id) == s(&input, "partId")));
            let part = part.map(|at| part_name(&mail.language, &parts_of(get(&invoice, "payment_schedule")), at));
            add(mail.notice("invoice", &[]), [s(&invoice, "number"), part].into_iter().flatten().collect::<Vec<_>>().join(" · "));
        }
        if let Some(on) = s(&input, "dueOn") {
            add(mail.notice("dueOn", &[]), long_day(&mail.language, &on, country.as_deref()));
        }
        if let Some(id) = s(&input, "subscriptionId")
            && let Some(row) = subscription_row(db, &place, &id, false, None).await?
        {
            add(mail.notice("subscription", &[]), product_name(db, &place, &row).await?.unwrap_or_default());
            if what == "lost" {
                add(mail.notice("tries", &[]), (n(&row, "retry_count") + 1).to_string());
            } else if let Some(at) = ms_of(get(&row, "next_try_at")).filter(|_| st(&row, "status") == "past-due") {
                add(mail.notice("nextTry", &[]), long_day(&mail.language, date_of(at, &place_zone(db, &place).await?).as_str(), country.as_deref()));
            }
        }
        if let Some(reason) = reason {
            add(mail.notice("reason", &[]), cut(&hide_secrets(&one_line(reason.strip_prefix(REFUSED).unwrap_or(&reason))), IN_QUOTE));
        }
    }
    let name = names_shown(&reader, &place, std::slice::from_ref(&contact)).await?.get(&contact).cloned().filter(|name| !name.is_empty() && *name != format!("this {}", kind_spec("contact").word));
    if reads_contacts(&reader, &place).await? {
        let hidden = hidden_keys(&[], &reader.visibility);
        let fields: Vec<String> = ["phone", "email"].into_iter().filter(|key| !hidden.contains(*key)).map(str::to_owned).collect();
        let values = standard_values(db, &place, "contact", std::slice::from_ref(&contact), &fields, true).await?.swap_remove(&contact).map(Value::Object).unwrap_or_default();
        add(words(&mail.language, "server.chat.phone", &[]), s(&values, "phone").map(|phone| display_phone(&phone, None)).unwrap_or_default());
        add(words(&mail.language, "server.chat.email", &[]), s(&values, "email").unwrap_or_default());
    }
    let short = match amount.filter(|_| paid) {
        Some((amount, currency)) => mail.notice(if what == "overdue" { "amountOverdue" } else { "amountFailed" }, &[("amount", &money_said(&mail.language, amount, &currency))]),
        None => label.clone(),
    };
    let subject = name.as_ref().map_or_else(|| short.clone(), |name| mail.subject(name, &short));
    let mut blocks = vec![match name {
        Some(name) => EmailBlock::Sender { name, at: mail.at(mail.now), source: label, picture: None, mark: None },
        None => EmailBlock::Heading { text: label },
    }];
    if !rows.is_empty() {
        blocks.push(EmailBlock::Rows { rows });
    }
    told(&subject, "", &blocks, Some(fix_page(Some(place.sub_account_id.as_str()), &format!("contacts/{contact}"))), &mail.open("contact"))
}

pub fn tools() -> Vec<Tool> {
    let said = || z::string().optional();
    vec![pay_tool(
        RoleAction::View,
        Tool {
            name: "payments.notification.describe",
            title: "Describe a failed payment for a Notification's email",
            description: "For the Notifications mailer only: money of a Contact that did not come in, as a User may see it: how much, for what, why, when it is tried again and how to reach the Contact. Amounts are left out for a User who may not view payments.",
            input: mail_input(vec![
                ("what", z::enumeration(&["failed", "overdue", "lost"])),
                ("paymentId", id().optional()),
                ("subscriptionId", id().optional()),
                ("amount", z::number().int().optional()),
                ("currency", said()),
                ("reason", said()),
                ("invoiceId", id().optional()),
                ("partId", said()),
                ("dueOn", said()),
            ]),
            output: mail_output(),
            principals: vec![PrincipalKind::System],
            examples: vec![json!({ "userId": EXAMPLE_ID, "id": EXAMPLE_ID, "title": "A payment failed", "timeZone": "America/New_York", "clock": "12h", "language": "en", "what": "failed" })],
            handler: handler(describe),
            ..Tool::default()
        },
    )]
}
