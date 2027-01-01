// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde_json::{Value, json};

macro_rules! another_crm {
    () => {
        "another CRM, such as HighLevel (GoHighLevel, GHL)"
    };
}
pub(crate) use another_crm;

const TRIGGERS: &[(&str, &str, &str)] = &[
    ("Contact Created", "contact.created", ""),
    ("Contact Changed", "record.field-changed", "kind contact; one field for each trigger, in field"),
    ("Contact Tag", "tag.added", "or tag.removed; kind contact; one tag for each trigger"),
    ("Contact DND", "dnd.changed", ""),
    ("Birthday Reminder, Custom Date Reminder", "record.date", "yearly true for a birthday"),
    ("Note Added, Note Changed", "note.added", "or note.changed; kind contact"),
    ("Task Added, Task Reminder, Task Completed", "task.added", "or task.due, or task.completed"),
    ("Contact Engagement Score", "engagement-score.changed", ""),
    ("Customer Replied", "message.received", "hears every Channel until channel names one. Exact Match Phrase is match {\"type\":\"exact\",\"phrase\":\"YES\"}, Contains Phrase has type contains"),
    ("Facebook Lead Form Submitted, TikTok Form Submitted", "lead-form.submitted", "channelAccountId is the ad account, from ad-accounts.list; without one connected, save the draft without it and tell the person to connect it. Forms chosen there: one trigger for each, its ref from ad-leads.forms.list (allPages true) as formId"),
    ("Form Submitted, Survey Submitted, Quiz Submitted", "form.submitted", "or survey.answered, or quiz.scored"),
    ("Trigger Link Clicked", "trigger-link.clicked", ""),
    ("Email Events", "email.opened", "or email.clicked, or email.unsubscribed, or email.event for delivered, bounced and spam"),
    ("Call Details", "call.ended", ""),
    ("Inbound Webhook", "inbound-webhook", "gets a new address, which the sender has to be given"),
    ("Scheduler", "schedule", "theirs runs once without a Contact; ours runs once for each Contact of a list, so what is done once (a report, a message to the team) goes out for every one of them. A run without a Contact is not here: tell the person, never pick a list to get past it"),
    ("Comment On A Post", "social-comment.received", ""),
    ("Appointment Status", "appointment.status-changed", "one status for each trigger; New is appointment.booked with itemKind appointment (service when its calendar is on a service menu), and there are appointment.cancelled and appointment.rescheduled"),
    ("Customer Booked Appointment", "appointment.booked", "by contact: without it, one a User books starts it too; itemKind appointment (service when its calendar is on a service menu): without it, a rental starts it too"),
    ("Opportunity Created, Opportunity Changed", "record.created", "or record.field-changed; kind opportunity"),
    ("Pipeline Stage Changed", "opportunity.stage-entered", "one stage for each trigger"),
    ("Opportunity Status Changed", "opportunity.status-changed", ""),
    ("Stale Opportunities", "opportunity.stale", ""),
    ("Payment Received", "payment.received", "one refused: invoice.payment-failed or subscription.payment-failed"),
    ("Invoice, Estimate", "invoice.changed", "or invoice.paid, or estimate.changed"),
    ("Subscription, Refund", "subscription.changed", "or refund.made"),
    ("Order Submitted, Order Fulfilled, Abandoned Checkout", "order.placed", "or order.fulfilled, or checkout.abandoned"),
    ("Documents And Contracts", "document.completed", "or document.viewed, document.signed, document.declined, document.expired"),
    ("Offer Access Granted, Offer Access Removed", "offer.granted", "or offer.removed"),
    ("Product, Category or Lesson Started or Completed", "course.started", "or course.completed, module.started, module.completed, lesson.started, lesson.completed"),
    ("Affiliate Created, New Affiliate Sale", "affiliate.created", "or affiliate.sale, or affiliate.enrolled"),
];

const STEPS: &[(&str, &str, &str)] = &[
    ("Create Contact, Find Contact", "find-create", "recordKind contact"),
    ("Update Contact Field, Math Operation", "update", "op add counts a number up or down"),
    ("Add Contact Tag, Remove Contact Tag", "tags", ""),
    ("Assign To User, Remove Assigned User, Add or Remove Contact Followers", "assign", "several Users named as owner take turns. Only Apply To Unassigned Contacts is keepExisting true; without it the owner is replaced"),
    ("Edit Conversation", "conversation", ""),
    ("Enable or Disable DND", "tool", "contacts.dnd.set"),
    ("Modify Contact Engagement Score", "tool", "contacts.engagement-score.modify"),
    ("Add Note", "note", ""),
    ("Add Task", "task", ""),
    ("Copy Contact, Delete Contact", "copy-contact", "or delete"),
    ("Send Email, SMS, WhatsApp, Messenger, Instagram DM, Live Chat", "send", "channel names which; the HTML of an email goes whole in html, in place of body"),
    ("GMB Messaging", "", "not here: Google closed that chat in 2024. Tell the person"),
    ("Interactive Messenger", "interactive", ""),
    ("Reply In Comments", "comment-reply", ""),
    ("Internal Notification", "notify", "goes to the owner, the followers or Users named: for All Users name each one, from users.list, where accountStaff marks the agency's people. Shows in the app; sms true also texts them"),
    ("Slack", "tool", "slack.messages.post"),
    ("Call, Voicemail", "call", "or voicemail-drop"),
    ("Manual Action", "manual-action", ""),
    ("Review Request", "review-request", ""),
    ("Conversation AI", "", "no such step. Tell the person"),
    ("Webhook, Custom Webhook", "webhook", "its key goes in a credential, which credentialId names"),
    ("Google Sheets", "webhook", "there is no Google Sheets step: send the row to an address that writes it to the sheet, and tell the person"),
    ("If / Else", "if-else", "the last branch takes everyone no condition fits"),
    ("Wait: Time Delay", "wait", "for; its Advanced Window (resume on these days, between these hours) is advanceWindow"),
    ("Wait: Contact Reply, Trigger Link Clicked, Email Event", "wait", "event, with its Timeout in within; branches happened and timed-out. Of the email events only an opening"),
    ("Wait: Event or Appointment Time, Condition", "wait", "until, or conditions"),
    ("Goal Event", "goal", ""),
    ("Split", "split", "or ab-test, which names a winner"),
    ("Go To", "goto", ""),
    ("Add To Workflow, Remove From Workflow", "workflow", ""),
    ("Drip Mode", "drip", ""),
    ("Text, Number or Date Formatter", "formatter", ""),
    ("Arrays", "formatter", "list.join or list.count, code for the rest; loop repeats steps for each item, a message too"),
    ("Custom Code", "code", "written another way: its source says how"),
    ("Update Custom Value", "tool", "custom-values.update"),
    ("AI Prompt", "ai", ""),
    ("Update Appointment Status", "appointment-status", ""),
    ("Generate One Time Booking Link", "tool", "calendars.links.create"),
    ("Create Or Update Opportunity", "opportunity", "allowSeveral true is their duplicate setting switched on"),
    ("Remove Opportunity", "opportunity", "action remove"),
    ("Stripe One-Time Charge", "charge", ""),
    ("Send Invoice", "invoice", ""),
    ("Send Documents And Contracts", "tool", "payments.documents.create, which makes a draft, then payments.documents.send in a step after it, which sends it"),
    ("Add To or Remove From Custom Audience", "", "no such step. Add or remove a tag; a person can make one audience from a smart list of that tag, which is sent again every day"),
    ("Conversions API", "tool", "ad-conversions.send"),
    ("Affiliate Manager, Affiliate Campaign", "affiliate", ""),
    ("Course Grant Offer, Course Revoke Offer", "offer-access", ""),
    ("IVR", "phone-menu", ""),
];

const SETTINGS: &[(&str, &str)] = &[
    ("Allow Re-entry", "settings.reentry: true here when left out, so write false when it is off there. An appointment or invoice trigger there lets each new one in even when it is off: leave it true. With other triggers beside it, make two Workflows, false only in the one without appointments and invoices"),
    ("Stop On Response", "settings.endOnReply"),
    ("Allow Multiple Opportunities", "on there: nothing to set, each Opportunity has its own run. Off there: ours cannot limit it to one, tell the person. settings.allowMultipleOpportunities is something else: with it an opportunity step that does not remove always adds another one, even with allowSeveral false"),
    ("Mark As Read", "settings.markAsRead"),
    ("Timezone", "settings.timeZone: the Contact's when left out; Account Timezone is sub-account"),
    ("Sender Details", "settings.senders"),
    ("Time Window", "theirs is for one Workflow. Ours (workflows.send-windows.update) is for every Workflow of the business: do not change it for one, ask the person"),
];

fn listed(rows: &[(&str, &str, &str)]) -> Value {
    rows.iter()
        .map(|(theirs, kind, note)| {
            let given = [("kind", kind), ("note", note)].into_iter().filter(|(_, said)| !said.is_empty()).map(|(name, said)| (name.to_owned(), json!(said)));
            Value::Object([("theirs".to_owned(), json!(theirs))].into_iter().chain(given).collect())
        })
        .collect()
}

pub fn triggers() -> Value {
    listed(TRIGGERS)
}

pub fn steps() -> Value {
    let mut out = listed(STEPS);
    let settings = SETTINGS.iter().map(|(theirs, note)| json!({ "theirs": format!("Setting: {theirs}"), "note": note }));
    out.as_array_mut().into_iter().for_each(|out| out.extend(settings.clone()));
    out
}
