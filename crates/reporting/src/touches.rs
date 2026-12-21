// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

pub struct ContactSql<'a> {
    pub sub: &'a str,
    pub account: &'a str,
    pub id: &'a str,
    pub created_at: &'a str,
}

fn is_touch(t: &str) -> String {
    format!("({t}.metric IN ('form-submission', 'visit-touch') OR ({t}.metric = 'call' AND {t}.dims ->> 'direction' = 'inbound' AND coalesce({t}.dims ->> 'source', '') <> ''))")
}

fn source_of(t: &str) -> String {
    format!(
        "CASE {t}.metric WHEN 'call' THEN {t}.dims ->> 'source'
        WHEN 'form-submission' THEN coalesce(nullif({t}.dims ->> 'source', ''), 'form')
        ELSE coalesce(nullif({t}.dims ->> 'source', ''), 'visit') END"
    )
}

pub fn touch_facts_sql(c: &ContactSql<'_>) -> String {
    let mine = |a: &str| format!("{a}.sub_account_id = {} AND {a}.account_id = {} AND {a}.contact_id = {} AND NOT {a}.deleted", c.sub, c.account, c.id);
    let making = format!(
        "coalesce(
      (SELECT m.id FROM metric_facts m WHERE {} AND m.metric = 'form-submission' AND (m.dims ->> 'made') = 'true' ORDER BY m.at, m.id LIMIT 1),
      (SELECT f.id FROM (SELECT m.id, m.at FROM metric_facts m WHERE {} AND m.metric = 'form-submission' ORDER BY m.at, m.id LIMIT 1) f
        WHERE abs(extract(epoch FROM f.at - {})) <= 60))",
        mine("m"),
        mine("m"),
        c.created_at
    );
    format!(
        "SELECT t.metric, t.at, t.id, t.dims,
      CASE t.metric WHEN 'form-submission' THEN 1 WHEN 'visit-touch' THEN 2 ELSE 3 END AS rank,
      {} AS source,
      (t.metric = 'form-submission' AND t.id IS NOT DISTINCT FROM {making}) AS making
    FROM metric_facts t
   WHERE {} AND {}",
        source_of("t"),
        mine("t"),
        is_touch("t")
    )
}

pub static PLACE_TOUCH_SOURCES_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT DISTINCT {} AS source FROM metric_facts t
  WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.contact_id IS NOT NULL AND NOT t.deleted AND {}",
        source_of("t"),
        is_touch("t")
    )
});

pub fn latest_touch_source_sql(c: &ContactSql<'_>) -> String {
    format!("(SELECT l.source FROM ({}) l WHERE NOT l.making AND l.at >= {} ORDER BY l.at DESC, l.rank DESC, l.id DESC LIMIT 1)", touch_facts_sql(c), c.created_at)
}

pub static CONTACT_TOUCHES_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT metric, at, id, dims, rank, source, making FROM ({}) x ORDER BY at, rank, id",
        touch_facts_sql(&ContactSql { sub: "$1::uuid", account: "$2::uuid", id: "$3::uuid", created_at: "$4::timestamptz" })
    )
});

pub static LATEST_SOURCES_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT c.id::text AS id, {} AS source
  FROM unnest($3::uuid[], $4::timestamptz[]) AS c(id, created_at)",
        latest_touch_source_sql(&ContactSql { sub: "$1::uuid", account: "$2::uuid", id: "c.id", created_at: "c.created_at" })
    )
});

pub static MADE_CAMPAIGNS_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT c.id::text AS id,
    (SELECT nullif(btrim(m.dims ->> 'utmCampaign'), '') FROM ({}) m WHERE m.making LIMIT 1) AS campaign
  FROM unnest($3::uuid[], $4::timestamptz[]) AS c(id, created_at)",
        touch_facts_sql(&ContactSql { sub: "$1::uuid", account: "$2::uuid", id: "c.id", created_at: "c.created_at" })
    )
});
