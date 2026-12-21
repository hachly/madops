// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::record::json_object;
use serde_json::{Value, json};

fn domain_key(id: &str) -> String {
    format!("email-domain-failing:email-domain:{id}")
}

pub fn mailbox_key(id: &str) -> String {
    format!("mailbox-reconnect:mailbox:{id}")
}

fn paused_key(id: &str) -> String {
    format!("email-marketing-paused:email-domain:{id}")
}

fn event(ctx: &Ctx, type_: &str, data: Value) {
    ctx.activity.event(BusinessEventInput::new(type_, json_object(&data)));
}

pub fn marketing_paused(ctx: &Ctx, id: &str, domain: &str, reason: &str) {
    event(
        ctx,
        "email-domains.marketing-paused",
        json!({
            "domainId": id,
            "reason": reason,
            "attention": {
                "key": paused_key(id),
                "kind": "email-marketing-paused",
                "title": format!("Marketing email from {domain} is paused"),
                "detail": format!("{reason} Transactional email still goes. Remove addresses that bounce or complain before you resume."),
                "about": { "kind": "email-domain", "id": id },
                "fix": { "label": "Resume marketing email", "tool": "email-health.resume", "input": { "domainId": id }, "url": null },
                "right": { "module": "email", "action": "manage-settings" },
            },
        }),
    );
}

pub fn marketing_resumed(ctx: &Ctx, domain_id: &str) {
    event(ctx, "email-domains.marketing-resumed", json!({ "domainId": domain_id, "attentionResolved": paused_key(domain_id) }));
}

pub fn domain_failing(ctx: &Ctx, id: &str, domain: &str, reason: &str) {
    event(
        ctx,
        "email-domains.failing",
        json!({
            "domainId": id,
            "reason": reason,
            "attention": {
                "key": domain_key(id),
                "kind": "email-domain-failing",
                "title": format!("{domain} stopped sending"),
                "detail": format!("{reason} Restore the record in the domain's DNS."),
                "about": { "kind": "email-domain", "id": id },
                "fix": { "label": "Check the domain again", "tool": "email-domains.verify", "input": { "id": id }, "url": null },
                "right": { "module": "email", "action": "manage-settings" },
            },
        }),
    );
}

pub fn domain_removed(ctx: &Ctx, domain_id: &str) {
    for key in [domain_key(domain_id), paused_key(domain_id)] {
        event(ctx, "email-domains.attention-cleared", json!({ "domainId": domain_id, "attentionResolved": key }));
    }
}

pub fn domain_restored(ctx: &Ctx, domain_id: &str) {
    event(ctx, "email-domains.restored", json!({ "domainId": domain_id, "attentionResolved": domain_key(domain_id) }));
}

pub fn mailbox_needs_reconnect(ctx: &Ctx, id: &str, address: &str, provider: &str, reason: &str) {
    event(
        ctx,
        "mailboxes.needs-reconnect",
        json!({
            "mailboxId": id,
            "attention": {
                "key": mailbox_key(id),
                "kind": "mailbox-reconnect",
                "title": format!("{address} needs to reconnect"),
                "detail": format!("{reason} Until then, replies from it are refused."),
                "about": { "kind": "mailbox", "id": id },
                "fix": { "label": "Reconnect the mailbox", "tool": "mailboxes.connect", "input": { "provider": provider }, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), "settings/email") },
                "right": { "module": "conversations", "action": "send" },
            },
        }),
    );
}

pub fn mailbox_reconnected(ctx: &Ctx, mailbox_id: &str) {
    event(ctx, "mailboxes.reconnected", json!({ "mailboxId": mailbox_id, "attentionResolved": mailbox_key(mailbox_id) }));
}
