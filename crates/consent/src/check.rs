// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::json::iso_ms;
use madops_base::shared::wall_clock::date_of;
use serde_json::{Value, json};

use crate::businesses::Business;
use crate::channels::{Reach, channel_of, same_channel};
use crate::contacts::{ContactInfo, Dest};
use crate::ledger::{Asked, BOX_LEFT_EMPTY, BY_NETWORK, EntryRow, carrier_block, staff_may_undo, standing_withdrawal, stopped_ai};

pub struct Planned<'a> {
    pub channel: &'a str,
    pub purpose: &'a str,
    pub at: i64,
    pub ai: bool,
}

pub struct Facts<'a> {
    pub sub_account_id: &'a str,
    pub business: &'a Business,
    pub contact: Option<&'a ContactInfo>,
    pub holders_dnd: &'a [String],
    pub destination: Option<&'a Dest>,
    pub hash: Option<&'a str>,
    pub entries: &'a [EntryRow],
    pub informational_span: bool,
    pub zone: &'a str,
}

pub struct Refused<'a> {
    pub refusal: &'static str,
    pub rule: &'static str,
    message: String,
    fix: Option<&'static str>,
    pub since: Option<i64>,
    pub entry: Option<&'a EntryRow>,
}

pub fn decide(facts: &Facts<'_>, planned: &Planned<'_>) -> Value {
    let at = iso_ms(planned.at);
    let refused = refusal_of(facts, planned).map(|r| if only_wider(facts, planned, &r) { do_not_disturb(facts, planned).unwrap_or(r) } else { r });
    match refused {
        Some(r) => json!({
            "sendingBusinessId": facts.business.id,
            "at": at,
            "allowed": false,
            "refusal": r.refusal,
            "rule": r.rule,
            "message": r.message,
            "fix": r.fix,
            "since": r.since.map(iso_ms),
        }),
        None => json!({
            "sendingBusinessId": facts.business.id,
            "at": at,
            "allowed": true,
            "refusal": null,
            "rule": null,
            "message": "Allowed: no opt-out or Do Not Disturb stands against it.",
            "fix": null,
            "since": null,
        }),
    }
}

fn how_asked(entry: &EntryRow, sub_account_id: &str) -> String {
    match entry.words.as_deref().filter(|w| !w.is_empty() && entry.written_in(sub_account_id)) {
        Some(words) => format!(" (\"{words}\")"),
        None if entry.source == BY_NETWORK => " in the app itself".to_owned(),
        None => format!(" by {}", entry.source.replace("spoken", "voice").replace('-', " ")),
    }
}

pub fn refusal_of<'a>(facts: &Facts<'a>, planned: &Planned<'_>) -> Option<Refused<'a>> {
    let staff_may_undo = |e: &EntryRow| staff_may_undo(e, facts.entries) && (!e.moved || facts.hash == Some(e.destination_hash.as_str())) && !facts.contact.is_some_and(|c| e.said_by_another(&c.id));
    let channel = channel_of(planned.channel);
    let (Some(_), Some(hash)) = (facts.destination, facts.hash) else {
        let what = match channel.reach {
            Reach::Email => "email address".to_owned(),
            Reach::Phone => "phone number".to_owned(),
            Reach::Handle => format!("{} handle, phone number or email address", planned.channel),
        };
        return Some(Refused { refusal: "no-destination", rule: "no-destination", message: format!("The Contact has no {what} to reach."), fix: Some("Add one to the Contact first."), since: None, entry: None });
    };
    if planned.channel == "sms" || planned.channel == "mms" {
        if let Some(block) = carrier_block(facts.entries, hash) {
            return Some(Refused {
                refusal: "withdrawn",
                rule: "carrier-opt-out",
                message: format!("The person opted out by replying STOP or the like on {}, so no text goes to this number until they text START.", date_of(block.at, facts.zone).into_string()),
                fix: Some("Only the person can lift it, by texting START to your number. Consent given again on a form does not."),
                since: Some(block.at),
                entry: Some(block),
            });
        }
    }
    let asked = Asked { sub_account_id: facts.sub_account_id, channel: planned.channel, purpose: planned.purpose, informational_span: facts.informational_span };
    if let Some(withdrawal) = standing_withdrawal(facts.entries, &asked) {
        let what = if planned.purpose == "marketing" { "marketing".to_owned() } else { planned.purpose.replacen("informational:", "", 1) };
        if withdrawal.source == BOX_LEFT_EMPTY {
            return Some(Refused {
                refusal: "withdrawn",
                rule: "opt-out",
                message: format!("The person left the box for these messages ({what}) empty on a form on {}.", date_of(withdrawal.at, facts.zone).into_string()),
                fix: Some("They go again once the person ticks that box or sends START, or once you record their consent."),
                since: Some(withdrawal.at),
                entry: Some(withdrawal),
            });
        }
        return Some(Refused {
            refusal: "withdrawn",
            rule: "opt-out",
            message: format!("The person opted out of {what} on {}{}.", date_of(withdrawal.at, facts.zone).into_string(), how_asked(withdrawal, facts.sub_account_id)),
            fix: Some(if withdrawal.source == BY_NETWORK && withdrawal.channel.as_deref().is_some_and(|c| same_channel(c, planned.channel)) {
                "Only the person can turn marketing from you back on, in the app itself."
            } else if staff_may_undo(withdrawal) {
                "Undo the opt-out on the Contact once they ask to hear from you again; a form they fill in or sign, or a keyword reply, lifts it too."
            } else {
                "Only the person's own act lifts it: a form they fill in or sign, or a keyword reply."
            }),
            since: Some(withdrawal.at),
            entry: Some(withdrawal),
        });
    }
    if let Some(stop) = stopped_ai(facts.entries, planned.channel, planned.purpose).filter(|_| planned.ai) {
        return Some(Refused {
            refusal: "withdrawn",
            rule: "opt-out",
            message: format!("The person opted out on {}{}, so the AI sends them nothing more here.", date_of(stop.at, facts.zone).into_string(), how_asked(stop, facts.sub_account_id)),
            fix: Some(if staff_may_undo(stop) {
                "The AI may write again once they send START, opt in on a form they fill in or sign, or you undo the opt-out on the Contact."
            } else {
                "The AI may write again once they send START, or opt in on a form they fill in or sign."
            }),
            since: Some(stop.at),
            entry: Some(stop),
        });
    }
    do_not_disturb(facts, planned)
}

fn only_wider(facts: &Facts<'_>, planned: &Planned<'_>, refused: &Refused<'_>) -> bool {
    let wider = |e: &EntryRow| e.elsewhere || e.channel.as_deref().is_some_and(|c| !same_channel(c, planned.channel));
    if planned.purpose != "marketing" || !refused.entry.is_some_and(wider) {
        return false;
    }
    let here: Vec<&EntryRow> = facts.entries.iter().filter(|e| e.kind != "withdrawal" || !wider(e)).collect();
    standing_withdrawal(&here, &Asked { sub_account_id: facts.sub_account_id, channel: planned.channel, purpose: planned.purpose, informational_span: facts.informational_span }).is_none()
}

fn do_not_disturb<'a>(facts: &Facts<'a>, planned: &Planned<'_>) -> Option<Refused<'a>> {
    let channel = channel_of(planned.channel);
    if facts.contact.is_some_and(|c| c.dnd.iter().any(|d| d == channel.dnd)) {
        return Some(Refused {
            refusal: "dnd",
            rule: "dnd",
            message: format!("Do Not Disturb (DND) is on for {} on this Contact.", channel.dnd_words()),
            fix: Some("A User can turn Do Not Disturb off on the Contact; it never lifts an opt-out."),
            since: None,
            entry: None,
        });
    }
    if facts.contact.is_none() && facts.holders_dnd.iter().any(|d| d == channel.dnd) {
        let what = if channel.reach == Reach::Email { "email address" } else { "number" };
        return Some(Refused {
            refusal: "dnd",
            rule: "dnd",
            message: format!("Do Not Disturb (DND) is on for {} on a Contact who holds this {what}.", channel.dnd_words()),
            fix: Some("A User can turn Do Not Disturb off on that Contact; it never lifts an opt-out."),
            since: None,
            entry: None,
        });
    }
    None
}
