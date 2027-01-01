// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Platform;
use madops_base::front::{Answer, Incoming, Reply};
use madops_base::params;
use madops_base::shared::html::escape_html;
use madops_base::shared::wall_clock::date_of;
use serde_json::Value;

use crate::card_link_store::BUSINESS_NAME_SQL;
use crate::money::format as money_text;
use crate::store::{due_of, invoice_status};
use crate::util::{arr, b, day, get, js_string, n, numf, st};

fn status_word(status: &str) -> &'static str {
    match status {
        "draft" => "Draft",
        "sent" => "Due",
        "processing" => "Payment on its way",
        "partly-paid" => "Partly paid",
        "paid" => "Paid",
        "refunded" => "Refunded",
        "partly-refunded" => "Partly refunded",
        "overdue" => "Overdue",
        "void" => "Void",
        _ => "undefined",
    }
}

fn not_found() -> Answer {
    Reply::default().body(404, Some("text/plain; charset=utf-8"), b"Not found".to_vec())
}

fn page(row: &Value, business: &str, today: &str) -> String {
    let currency = st(row, "currency");
    let money = |micros: i64| escape_html(&money_text(micros, &currency));
    let lines: String = arr(row, "lines")
        .iter()
        .filter(|l| !b(l, "optional") || get(l, "chosen") == &Value::Bool(true))
        .map(|l| format!("<tr><td>{}</td><td>{}</td><td>{}</td></tr>", escape_html(&js_string(get(l, "description"))), js_string(get(l, "quantity")), money(numf(get(l, "totalMicros")) as i64)))
        .collect();
    let status = invoice_status(row, today);
    let number = escape_html(&st(row, "number"));
    let by = if status == "void" || status == "paid" { String::new() } else { format!(" by {}", escape_html(&day(get(row, "due_on")))) };
    let due = if status == "void" { 0 } else { due_of(row) };
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>Invoice {number}</title>
<style>body{{font:16px system-ui,sans-serif;max-width:40rem;margin:2rem auto;padding:0 1rem}}table{{width:100%;border-collapse:collapse}}td,th{{padding:.4rem 0;text-align:start}}td:last-child,th:last-child{{text-align:end}}</style></head>
<body><h1>Invoice {number}</h1><p>{}</p><p>{}{by}</p>
<table><thead><tr><th>Item</th><th>Quantity</th><th>Amount</th></tr></thead><tbody>{lines}</tbody></table>
<p>Total: {}</p><p>Amount due: {}</p></body></html>",
        escape_html(business),
        status_word(status),
        money(n(row, "total_micros")),
        money(due),
    )
}

fn token_of(path: &str) -> Option<&str> {
    let token = path.strip_prefix("/invoices/")?;
    ((16..=128).contains(&token.len()) && token.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')).then_some(token)
}

pub async fn invoice_page(platform: Platform, request: Incoming) -> Answer {
    if request.method != axum::http::Method::GET {
        return Reply::default().body(405, Some("text/plain;charset=UTF-8"), b"Method not allowed".to_vec());
    }
    let Some(token) = token_of(request.url.path()).map(str::to_owned) else { return not_found() };
    let found = platform
        .database
        .system(|db| async move {
            let rows = db
                .query(
                    &format!("SELECT i.*, {BUSINESS_NAME_SQL} AS business, (extract(epoch FROM now()) * 1000)::float8 AS now_ms, coalesce(z.time_zone, 'UTC') AS time_zone FROM payments.invoices i JOIN public.sub_accounts s ON s.id = i.sub_account_id AND s.account_id = i.account_id
          LEFT JOIN public.client_settings z ON z.sub_account_id = i.sub_account_id AND z.account_id = i.account_id
          LEFT JOIN payments.settings t ON t.sub_account_id = i.sub_account_id AND t.account_id = i.account_id
          WHERE i.pay_token = $1 AND i.deleted_at IS NULL AND i.state <> 'draft'"),
                    params![token.as_str()],
                )
                .await?;
            Ok::<_, madops_base::error::Error>(rows.first().map(|r| r.to_json()))
        })
        .await;
    let Ok(Some(row)) = found else { return not_found() };
    let today = date_of(numf(get(&row, "now_ms")) as i64, &st(&row, "time_zone"));
    let mut reply = Reply::default();
    reply.header("x-content-type-options", "nosniff");
    reply.header("cache-control", "private, no-store");
    reply.header("referrer-policy", "no-referrer");
    reply.body(200, Some("text/html; charset=utf-8"), page(&row, &st(&row, "business"), &today).into_bytes())
}
