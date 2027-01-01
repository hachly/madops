// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

const MODULE_WORDS: [(&str, &str); 49] = [
    ("account", "the Account"),
    ("affiliates", "Affiliates"),
    ("ai", "AI Agents"),
    ("approvals", "Approvals"),
    ("apps", "Apps"),
    ("billing", "Billing"),
    ("brands", "Brands"),
    ("builder", "the builder"),
    ("calendars", "Calendars"),
    ("campaigns", "Campaigns"),
    ("client-plans", "Client plans"),
    ("clients", "Sub-accounts"),
    ("companies", "Companies"),
    ("consent", "Consent"),
    ("contacts", "Contacts"),
    ("conversations", "Conversations"),
    ("custom-objects", "Custom objects"),
    ("dashboard", "Home"),
    ("email", "Email"),
    ("integrations", "Integrations"),
    ("keys", "API keys"),
    ("marketing", "Marketing"),
    ("media", "Media"),
    ("memberships", "Memberships"),
    ("notes", "Notes"),
    ("notifications", "Notifications"),
    ("operations", "Operations"),
    ("operator-access", "Operator access"),
    ("opportunities", "Opportunities"),
    ("orders", "Orders"),
    ("payments", "Payments"),
    ("phone", "Phone"),
    ("projects", "Projects"),
    ("rebilling", "Rebilling"),
    ("reporting", "Reporting"),
    ("reputation", "Reputation"),
    ("reselling", "Reselling"),
    ("roles", "Roles"),
    ("settings", "Settings"),
    ("shared-items", "Shared items"),
    ("sites", "Sites"),
    ("snapshots", "Snapshots"),
    ("tasks", "Tasks"),
    ("tickets", "Tickets"),
    ("users", "Users"),
    ("wallet", "the Wallet"),
    ("webhooks", "Webhooks"),
    ("workflows", "Workflows"),
    ("", ""),
];

pub fn module_in_words(module: &str) -> String {
    if let Some((_, words)) = MODULE_WORDS.iter().find(|(name, _)| !name.is_empty() && *name == module) {
        return (*words).to_owned();
    }
    let mut words = String::new();
    let mut gap = false;
    for c in module.chars() {
        if c == '-' || c == '_' || c == ':' {
            gap = true;
        } else {
            if gap {
                words.push(' ');
                gap = false;
            }
            words.push(c);
        }
    }
    if gap {
        words.push(' ');
    }
    let words = words.trim();
    if words.is_empty() {
        return module.to_owned();
    }
    let mut chars = words.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

pub fn right_in_words(module: &str, action: &str) -> String {
    let name = module_in_words(module);
    match action {
        "view" => format!("see {name}"),
        "export" => format!("export from {name}"),
        "send" => format!("send from {name}"),
        "manage-settings" => {
            if module == "settings" { "change Settings".to_owned() } else { format!("change settings in {name}") }
        }
        _ => format!("{action} in {name}"),
    }
}

pub fn lacks_right(module: &str, action: &str, what: &str) -> String {
    format!("Your Role does not allow you to {}, which {what} needs.", right_in_words(module, action))
}
