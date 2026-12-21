// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub fn grant_spent_sql(where_: &str, mine: &str) -> String {
    format!(
        "WITH buckets AS (
            SELECT grant_id, for_approval, sum(CASE WHEN kind = 'raise' THEN -amount_micros ELSE amount_micros END) AS net,
                   max(approved_ceiling_micros - amount_micros) FILTER (WHERE kind = 'raise') AS remaining_approval,
                   sum(greatest(least(amount_micros, wallet_final_micros) - wallet_open_micros, 0))
                     FILTER (WHERE wallet_final_micros IS NOT NULL) AS additional_usage
              FROM platform_grant_spends WHERE {where_} GROUP BY grant_id, for_approval),
          covered AS (
            SELECT grant_id, for_approval,
                   net - least(greatest(net, 0), coalesce(remaining_approval, 0), coalesce(additional_usage, 0)) AS net
              FROM buckets)
          SELECT grant_id, coalesce(sum(CASE WHEN for_approval IS NULL OR for_approval = {mine} THEN net ELSE greatest(net, 0) END), 0)::text AS spent
            FROM covered GROUP BY grant_id"
    )
}
