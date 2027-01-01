// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::ids::is_uuid;
use madops_base::json::js_number;
use madops_base::record::merge::last_word;
use madops_base::shared::html_text::email_text;
use madops_base::shared::person_name::quote;
use serde_json::{Value, json};

use super::approval_words::{Detail, Teller, choice_words, day_name, money_text, spaced, time_words, upper};
use madops_base::json::text_of as text;

const OF_EVERY_STEP: [&str; 6] = ["id", "kind", "name", "next", "branches", "disabled"];

fn list<'a>(step: &'a Value, key: &str) -> &'a [Value] {
    step.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn and(words: Vec<String>, last: &str) -> String {
    match words.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., end] => format!("{} {last} {end}", first.join(", ")),
    }
}

fn span(of: Option<&Value>) -> String {
    of.and_then(|of| time_words(of.get("amount")?.as_f64()?, of.get("unit")?.as_str()?)).unwrap_or_default()
}

fn offset(amount: f64, unit: &str, what: &str) -> String {
    let said = time_words(amount.abs(), unit).unwrap_or_default();
    if amount == 0.0 { what.to_owned() } else { format!("{said} {} {what}", if amount < 0.0 { "before" } else { "after" }) }
}

fn message(channel: &str, who: &str) -> String {
    match channel {
        "sms" | "mms" => format!("Text {who}"),
        "email" => format!("Email {who}"),
        other => format!("Message {who} on {}", choice_words(other)),
    }
}

impl Teller<'_> {
    fn words(&self, text: &str) -> String {
        self.filled(text).split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn said(&self, step: &Value, key: &str) -> String {
        Some(text(step, key)).filter(|t| !t.trim().is_empty()).map_or_else(String::new, |t| format!(": {}", quote(&self.words(t))))
    }

    fn named(&self, step: &Value, key: &str) -> String {
        Some(text(step, key)).filter(|id| !id.is_empty()).map_or_else(String::new, |id| quote(&self.compact(key, &Value::from(id))))
    }

    fn all_named(&self, step: &Value, key: &str) -> String {
        and(list(step, key).iter().map(|id| self.compact(key, id)).collect(), "and")
    }

    fn field(&self, key: &str) -> String {
        match self.known.fields.get(key) {
            Some(name) => name.clone().unwrap_or_else(|| "a field you can\u{2019}t see".to_owned()),
            None => upper(&spaced(last_word(key))),
        }
    }

    fn whom(&self, who: &Value) -> String {
        match who {
            Value::String(word) if word == "followers" => "its followers".to_owned(),
            Value::Object(map) if map.contains_key("turns") => format!("{} in turns", self.all_named(who, "turns")),
            Value::Object(map) => map.get("userId").map(|id| self.compact("userId", id)).unwrap_or_default(),
            _ => "its owner".to_owned(),
        }
    }

    fn condition(&self, filter: &Value, on_facts: bool) -> String {
        for (key, last) in [("all", "and"), ("any", "or")] {
            if filter.get(key).is_some_and(Value::is_array) {
                return and(list(filter, key).iter().map(|part| self.condition(part, on_facts)).filter(|said| !said.is_empty()).collect(), last);
            }
        }
        if let Some(not) = filter.get("not") {
            return format!("not ({})", self.condition(not, on_facts));
        }
        let (field, op) = (text(filter, "field"), text(filter, "op"));
        if field.is_empty() {
            return if filter.is_object() { self.compact("filter", filter) } else { String::new() };
        }
        let fact = field.strip_prefix("trigger.").or_else(|| on_facts.then_some(field));
        let in_millionths = fact.is_some_and(|fact| self.known.in_millionths.contains(fact));
        let said = |value: &Value| match value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|_| in_millionths) {
            Some(micros) => js_number(micros / 1e6),
            None => self.compact(field, value),
        };
        let value = filter.get("value").map(|value| match value {
            Value::Array(items) => and(items.iter().map(said).collect(), if op == "between" { "and" } else { "or" }),
            other => said(other),
        });
        let field = self.field(field);
        match (op, value) {
            ("empty", _) => format!("{field} is empty"),
            ("not_empty", _) => format!("{field} is not empty"),
            ("in_last_days", Some(days)) => format!("{field} is in the last {days} days"),
            ("is" | "is_not" | "contains" | "starts_with", Some(value)) => format!("{field} {} {value}", spaced(op)),
            (_, Some(value)) => format!("{field} is {} {value}", spaced(op)),
            (_, None) => format!("{field} {}", spaced(op)),
        }
    }

    fn change(&self, change: &Value) -> String {
        let key = text(change, "field");
        let (field, value) = (self.field(key), change.get("value"));
        match (text(change, "op"), value) {
            ("clear", _) => format!("empty {field}"),
            ("copy", _) => format!("copy {} into {field}", self.field(text(change, "from"))),
            ("add", Some(n)) if n.as_f64().is_some_and(|n| n < 0.0) => format!("take {} from {field}", js_number(-n.as_f64().unwrap_or_default())),
            ("add", Some(n)) => format!("add {} to {field}", self.compact("value", n)),
            (_, value) => format!("set {field} to {}", self.words(&value.map(|value| self.compact(key, value)).unwrap_or_default())),
        }
    }

    fn wait(&self, step: &Value) -> (String, &'static [&'static str]) {
        if step["for"].is_object() {
            return (format!("Wait {}", span(step.get("for"))), &["for"]);
        }
        let event = &step["event"];
        if event.is_object() {
            let what = match text(event, "kind") {
                "reply" => "a reply",
                "email-open" => "the email to be opened",
                "task-completed" => "the Task to be completed",
                "appointment-booked" => "an appointment to be booked",
                "user-reply" => "your team to reply",
                "link-click" => "a click on the link",
                "visits-ended" => "the class visits to run out",
                "deposit-paid" => "the deposit to be paid",
                "invoice-paid" => "the invoice to be paid",
                _ => "something to happen",
            };
            return (format!("Wait up to {} for {what}", span(event.get("within"))), &["event"]);
        }
        let conditions = &step["conditions"];
        if conditions.is_object() {
            let most = span(conditions.get("within"));
            let met = self.condition(&conditions["filter"], false);
            return (if most.is_empty() { format!("Wait until {met}") } else { format!("Wait up to {most} until {met}") }, &["conditions"]);
        }
        let until = &step["until"];
        if let Some(minutes) = until["appointment"]["offsetMinutes"].as_f64() {
            return (format!("Wait until {}", offset(minutes, "minutes", "the appointment")), &["until"]);
        }
        if let Some(days) = until["field"]["offsetDays"].as_f64() {
            return (format!("Wait until {}", offset(days, "days", &self.field(text(&until["field"], "name")))), &["until"]);
        }
        let at = if until["recurring"].is_object() { &until["recurring"] } else { until };
        let on = match (text(at, "at"), text(at, "weekday"), text(at, "every")) {
            (at, ..) if !at.is_empty() => self.compact("at", &Value::from(at)),
            (_, day, _) if !day.is_empty() => day_name(day),
            (_, _, "month") => format!("day {} of the month", js_number(at["dayOfMonth"].as_f64().unwrap_or(1.0))),
            _ => and(list(at, "days").iter().filter_map(Value::as_str).map(day_name).collect(), "or"),
        };
        let time = Some(text(at, "time")).filter(|t| !t.is_empty()).map(|t| self.clock(t)).unwrap_or_default();
        (format!("Wait until {}", [on, time].into_iter().filter(|said| !said.is_empty()).collect::<Vec<_>>().join(" at ")), &["until"])
    }

    fn after_window(&self, step: &Value) -> String {
        Some(self.named(step, "fallbackTemplateId")).filter(|said| !said.is_empty()).map_or_else(String::new, |said| format!(", or {said} once 24 hours have passed since they last wrote"))
    }

    fn sentence(&self, step: &Value) -> Option<(String, &'static [&'static str])> {
        let act = text(step, "action");
        let given = |out: &'static str, back: &'static str| if matches!(act, "revoke" | "remove") { back } else { out };
        Some(match text(step, "kind") {
            "send" => {
                let address = text(step, "address");
                let who = if address.is_empty() { "the Contact".to_owned() } else { self.filled(address) };
                let subject = self.said(step, "subject").trim_start_matches(": ").to_owned();
                let parts = [message(text(step, "channel"), &who), subject, self.named(step, "emailTemplateId"), self.named(step, "templateId")];
                (parts.into_iter().filter(|said| !said.is_empty()).collect::<Vec<_>>().join(" ") + &self.said(step, "body") + &self.said(&json!({ "html": email_text(text(step, "html")).unwrap_or_default() }), "html") + &self.after_window(step), &["channel", "address", "subject", "emailTemplateId", "templateId", "body", "html", "fallbackTemplateId"])
            }
            "interactive" => (
                format!("{}{}{}, with the answers {}, and wait {}", message(text(step, "channel"), "the Contact"), self.said(step, "body"), self.after_window(step), self.compact("choices", &step["choices"]), time_words(step["waitMinutes"].as_f64()?, "minutes")?),
                &["channel", "body", "fallbackTemplateId", "choices", "waitMinutes"],
            ),
            "notify" => (
                format!("{} {}{}{}", if step["sms"] == true { "Notify and text" } else { "Notify" }, and(list(step, "to").iter().map(|who| self.whom(who)).collect(), "and"), self.said(step, "title"), self.said(step, "body")),
                &["to", "title", "body", "sms"],
            ),
            "task" => {
                let due = Some(span(step.get("dueIn"))).filter(|due| !due.is_empty()).map(|due| format!(", due in {due}")).unwrap_or_default();
                (format!("Add a Task for {}{}{}{due}", self.whom(&step["assignee"]), self.said(step, "title"), self.said(step, "description")), &["assignee", "title", "description", "dueIn"])
            }
            "manual-action" => (format!("Queue a {} to make by hand for {}{}", if act == "call" { "call" } else { "text" }, self.whom(&step["assignee"]), self.said(step, "message")), &["action", "assignee", "message"]),
            "tags" => {
                let tags: Vec<String> = list(step, "tags").iter().filter_map(Value::as_str).map(quote).collect();
                (format!("{} the {} {}", given("Add", "Take off"), if tags.len() == 1 { "tag" } else { "tags" }, and(tags, "and")), &["action", "tags"])
            }
            "update" => (upper(&and(list(step, "changes").iter().map(|change| self.change(change)).collect(), "and")), &["changes"]),
            "note" => (format!("Add a note{}", self.said(step, "body")), &["body"]),
            "delete" => ("Move it to the trash".to_owned(), &[]),
            "assign" => (
                match act {
                    "clear-owner" => "Take its owner off".to_owned(),
                    "add-followers" => format!("Add {} as followers", self.all_named(step, "userIds")),
                    "remove-followers" => format!("Take {} off its followers", self.all_named(step, "userIds")),
                    _ => format!("Give it to {}{}", self.all_named(step, "userIds"), if step["turns"] == true { ", in turns" } else { "" }),
                },
                &["action", "userIds", "turns"],
            ),
            "book-appointment" => (
                format!("Book an appointment on {}{}", self.named(step, "calendarId"), if text(step, "when") == "given" { format!(", {}", self.words(text(step, "start"))) } else { " at its next open time".to_owned() }),
                &["calendarId", "when", "start"],
            ),
            "appointment-status" => (format!("Mark {} as {}", if text(step, "appointment") == "next" { "the next appointment" } else { "the appointment" }, spaced(text(step, "status"))), &["appointment", "status"]),
            "review-request" => {
                let by: Vec<String> = if list(step, "channels").is_empty() { vec![choice_words(text(step, "channel"))] } else { list(step, "channels").iter().filter_map(Value::as_str).map(choice_words).collect() };
                (format!("Ask for a review by {}", and(by, "and")), &["channel", "channels"])
            }
            "charge" => (format!("Charge the saved card {}", money_text(&step["amount"]).unwrap_or_else(|| self.field(text(&step["amount"], "field")))), &["amount"]),
            "offer-access" => (format!("{} the Offer {}", given("Give", "Take back"), self.named(step, "offerId")), &["action", "offerId"]),
            "webhook" => (format!("Send its details to {}", text(step, "url")), &["url"]),
            "workflow" => match act {
                "remove-from-all-others" => ("Take it out of every other workflow".to_owned(), &["action"]),
                _ => (format!("{} the workflow {}", given("Add it to", "Take it out of"), self.all_named(step, "workflowIds")), &["action", "workflowIds"]),
            },
            "approval" => (format!("Ask {} to approve{}, and wait up to {}", self.all_named(step, "approverIds"), self.said(step, "subject"), time_words(step["waitHours"].as_f64()?, "hours")?), &["approverIds", "subject", "waitHours"]),
            "wait" => self.wait(step),
            "if-else" => ("Check".to_owned(), &[]),
            "router" => (format!("Check {}", self.words(text(step, "value"))), &["value"]),
            "split" => ("Split at random".to_owned(), &[]),
            "formatter" => {
                let values: Vec<String> = list(step, "inputs").iter().map(|value| value.as_str().map_or_else(|| self.compact("value", value), |text| self.words(text))).collect();
                let kept = Some(text(step, "writeTo")).filter(|key| !key.is_empty()).map(|key| format!(", and save the answer in {}", self.field(key))).unwrap_or_default();
                (format!("Work out a value ({}: {}){kept}", spaced(text(step, "op")), values.join(", ")), &["op", "inputs", "output", "writeTo"])
            }
            "drip" => (format!("Let {} on at a time, every {}", js_number(step["batchSize"].as_f64()?), span(step.get("every"))), &["batchSize", "every"]),
            "ai" => (format!("Ask AI to {}{}", text(step, "task"), self.said(step, "prompt")), &["task", "prompt"]),
            "conversation" => match act {
                "mark-read" => ("Mark the conversation as read".to_owned(), &["action"]),
                "mark-unread" => ("Mark the conversation as unread".to_owned(), &["action"]),
                _ => (format!("{} the conversation", upper(act)), &["action"]),
            },
            "tool" => (self.reader.tool(text(step, "tool"))?.title.to_owned(), &["tool"]),
            _ => return None,
        })
    }

    pub(super) fn step(&self, step: &Value) -> String {
        let (said, told) = self.sentence(step).unwrap_or_else(|| (upper(&spaced(text(step, "kind"))), &[]));
        let mut known = [&OF_EVERY_STEP[..], told].concat();
        if step["target"] == "record" {
            known.push("target");
        }
        if step["to"] == "record" {
            known.push("to");
        }
        let said = step.as_object().map_or(said.clone(), |map| self.and_rest(said, map, &known));
        if step["disabled"] == true { format!("{said}, switched off") } else { said }
    }

    pub(super) fn workflow(&self, definition: &Value, kinds: &Value) -> Vec<Detail> {
        let steps = list(definition, "steps");
        let at = |id: &Value| id.as_str().and_then(|id| steps.iter().position(|step| step["id"] == id));
        let then = |id: &Value| at(id).map_or_else(|| "the end".to_owned(), |n| format!("step {}", n + 1));
        let starts = list(definition, "triggers").iter().map(|trigger| {
            let kind = text(trigger, "kind");
            let what = list(kinds, "triggers").iter().find(|known| known["kind"] == kind).map_or_else(|| upper(&spaced(kind)), |known| text(known, "description").to_owned());
            let options: Vec<String> = trigger["options"]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, value)| !value.is_null())
                .map(|(key, value)| match value.as_str() {
                    Some(word) if key != "tag" && !is_uuid(word) && !self.known.names(word) => choice_words(word),
                    _ => self.compact(key, value),
                })
                .collect();
            let options = if options.is_empty() { String::new() } else { format!(": {}", options.join(", ")) };
            let only = Some(self.condition(&trigger["filter"], true)).filter(|said| !said.is_empty()).map(|said| format!(", only if {said}")).unwrap_or_default();
            let start = at(&trigger["start"]).filter(|n| *n > 0).map(|n| format!(", from step {}", n + 1)).unwrap_or_default();
            format!("{what}{options}{only}{start}")
        });
        let told = steps.iter().enumerate().map(|(n, step)| {
            let goes = text(step, "kind") == "goto";
            let mut said = format!("{}. {}", n + 1, if goes { format!("Go to {}", then(&step["target"])) } else { self.step(step) });
            for branch in list(step, "branches") {
                let name = Some(text(branch, "name")).filter(|name| !name.is_empty()).map_or_else(|| upper(&spaced(text(branch, "id"))), str::to_owned);
                let when = match (branch.get("condition"), branch["percent"].as_f64()) {
                    (Some(condition), _) => self.condition(condition, false),
                    (_, Some(percent)) => format!("{}%", js_number(percent)),
                    _ => and(list(branch, "values").iter().filter_map(Value::as_str).map(quote).collect(), "or"),
                };
                said.push_str(&format!("\n    {name}{}: {}", if when.is_empty() { String::new() } else { format!(" ({when})") }, then(&branch["next"])));
            }
            let next = at(&step["next"]);
            if !goes && list(step, "branches").is_empty() && next != (n + 1 < steps.len()).then_some(n + 1) {
                said.push_str(&format!(", then {}", then(&step["next"])));
            }
            said
        });
        [("Starts when", starts.collect::<Vec<_>>()), ("Steps", told.collect())].into_iter().filter(|(_, lines)| !lines.is_empty()).map(|(label, lines)| Detail::plain(label, lines.join("\n"))).collect()
    }
}
