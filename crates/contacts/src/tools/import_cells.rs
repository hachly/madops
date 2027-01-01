// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::shared::person_name::folded;

fn type_word(folded: &str) -> Option<(&'static str, &'static str)> {
    Some(match folded {
        "lead" => ("lead", "Lead"),
        "subscriber" => ("lead", "Subscriber"),
        "mql" => ("lead", "MQL"),
        "sql" => ("lead", "SQL"),
        "marketingqualifiedlead" => ("lead", "Marketing qualified lead"),
        "salesqualifiedlead" => ("lead", "Sales qualified lead"),
        "prospect" => ("lead", "Prospect"),
        "opportunity" => ("lead", "Opportunity"),
        "customer" => ("customer", "Customer"),
        "client" => ("customer", "Client"),
        _ => return None,
    })
}

pub fn contact_type(cell: &str) -> Option<&'static str> {
    type_word(&folded(cell)).map(|(kind, _)| kind)
}

pub fn type_reading(cell: &str) -> Option<String> {
    let (kind, word) = type_word(&folded(cell))?;
    if folded(word) == kind {
        return None;
    }
    Some(format!("{word} is read as {}", if kind == "lead" { "Lead" } else { "Customer" }))
}
