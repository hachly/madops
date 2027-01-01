// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use chrono::{TimeZone, Utc};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::identity::APP_HOST_ORDER;
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, stringify};
use madops_base::params;
use regex::Regex;
use serde_json::{Value, json};

use crate::blog_serve::esc;
use crate::serve::decode_component;
use crate::webinars::{next_occurrence, sessions_of};

const PER_SESSION: usize = 6;
const MOST: usize = 12;
const AHEAD_MS: i64 = 120 * 24 * 3_600_000;

#[derive(Clone, Debug)]
pub struct ServedWebinar {
    pub id: String,
    pub name: String,
    pub app: Option<String>,
    pub times: Vec<Value>,
}

pub fn upcoming_times(settings: &Value, now: i64) -> Vec<Value> {
    let mut out: Vec<(String, Value)> = Vec::new();
    for session in sessions_of(settings) {
        let given = session.get("durationMinutes").filter(|m| m.as_f64().is_some_and(|m| m > 0.0)).cloned();
        let minutes_value = given.unwrap_or_else(|| json!(60));
        let minutes = minutes_value.as_f64().unwrap_or(60.0);
        let mut from = now - (minutes * 60_000.0) as i64 + 1;
        for _ in 0..PER_SESSION {
            let Some(at) = next_occurrence(&session, from) else { break };
            if at > now + AHEAD_MS {
                break;
            }
            let iso = iso_ms(at);
            out.push((iso.clone(), json!({ "s": session.get("id").cloned().unwrap_or(Value::Null), "at": iso, "m": minutes_value.clone() })));
            from = at + 1;
        }
    }
    out.sort_by(|a, b| madops_base::collate::locale_compare(&a.0, &b.0));
    out.into_iter().take(MOST).map(|(_, v)| v).collect()
}

async fn app_host_of(db: &Db, account_id: &str, sub_account_id: &str, scheme: &str) -> Result<Option<String>, Error> {
    let found = db
        .query(
            &format!("SELECT h.host FROM public.sub_accounts s
       JOIN identity.hosts h ON h.account_id = s.account_id AND h.brand_id = s.brand_id AND h.kind = 'app' AND h.removed_at IS NULL
      WHERE s.id = $1 AND s.account_id = $2 AND s.deleted_at IS NULL
      ORDER BY {APP_HOST_ORDER} LIMIT 1"),
            params![sub_account_id, account_id],
        )
        .await?;
    Ok(found.first().map(|r| format!("{scheme}://{}", r.string("host"))))
}

pub async fn served_webinar(db: &Db, id: &str, name: &str, settings: &Value, account_id: &str, sub_account_id: &str, scheme: &str, now: i64) -> Result<ServedWebinar, Error> {
    Ok(ServedWebinar { id: id.to_owned(), name: name.to_owned(), app: app_host_of(db, account_id, sub_account_id, scheme).await?, times: upcoming_times(settings, now) })
}

static TIMES_MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<!--ps-webinar-times:([^>]*?)-->").unwrap_or_else(|_| unreachable!()));

pub fn fill_times(html: &str, times: &[Value]) -> String {
    TIMES_MARK
        .replace_all(html, |caps: &regex::Captures<'_>| {
            if times.is_empty() {
                return esc(&decode_component(&caps[1]).unwrap_or_default());
            }
            times
                .iter()
                .enumerate()
                .map(|(i, time)| {
                    let at = time["at"].as_str().unwrap_or("");
                    let shown = date_parse(at).and_then(|ms| Utc.timestamp_millis_opt(ms).single()).map(|at| at.format("%A, %B %-d, %Y at %H:%M UTC").to_string()).unwrap_or_default();
                    format!("<label class=\"ps-webinar-slot\"><input type=\"radio\" name=\"ps-webinar-time\" value=\"{i}\"{}><span><time datetime=\"{}\">{shown}</time></span></label>", if i == 0 { " checked" } else { "" }, esc(at))
                })
                .collect()
        })
        .into_owned()
}

pub fn fill_webinar(html: &str, webinar: &ServedWebinar, webinar_part: &str) -> String {
    let html = fill_times(html, &webinar.times);
    if webinar_part.is_empty() || !html.contains(webinar_part) {
        return html;
    }
    let data = json!({
        "id": webinar.id,
        "name": webinar.name,
        "app": webinar.app,
        "api": webinar.app.as_ref().map(|app| format!("{app}/api")),
        "times": webinar.times,
    });
    let text = stringify(&data).replace('<', "\\u003c");
    let mut out = String::new();
    for (i, part) in html.split(webinar_part).enumerate() {
        if i == 1 {
            out.push_str(&format!("<script type=\"application/json\" class=\"ps-webinar-data\">{text}</script>"));
        }
        out.push_str(part);
    }
    out
}
