// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use serde_json::{Value, json};

pub static BUILT_IN_DASHBOARDS: LazyLock<Vec<Value>> = LazyLock::new(|| {
    let all = json!([
  {
    "id": "overview",
    "name": "Business overview",
    "description": "Your next bookings, unread conversations and open tasks, then new contacts, won revenue, net sales and appointments, with their trends and sources.",
    "widgets": [
      { "type": "upcoming-bookings", "layout": { "x": 0, "y": 0, "w": 4, "h": 4 } },
      { "type": "unread-conversations", "layout": { "x": 4, "y": 0, "w": 4, "h": 4 } },
      { "type": "my-tasks", "layout": { "x": 8, "y": 0, "w": 4, "h": 4 } },
      { "type": "number", "metric": "contacts.new", "title": "New Contacts", "compare": true, "layout": { "x": 0, "y": 4, "w": 3, "h": 3 } },
      { "type": "number", "metric": "opportunities.won-revenue", "title": "Won revenue", "compare": true, "layout": { "x": 3, "y": 4, "w": 3, "h": 3 } },
      { "type": "number", "metric": "payments.net", "title": "Net sales", "compare": true, "layout": { "x": 6, "y": 4, "w": 3, "h": 3 } },
      { "type": "number", "metric": "calendars.bookings", "title": "Appointments", "compare": true, "layout": { "x": 9, "y": 4, "w": 3, "h": 3 } },
      { "type": "line", "metric": "contacts.new", "title": "New Contacts over time", "compare": true, "layout": { "x": 0, "y": 7, "w": 8, "h": 4 } },
      { "type": "pie", "metric": "contacts.new", "title": "New Contacts by source", "breakdowns": ["source"], "layout": { "x": 8, "y": 7, "w": 4, "h": 4 } },
      { "type": "line", "metric": "opportunities.won-revenue", "title": "Won revenue over time", "compare": true, "layout": { "x": 0, "y": 11, "w": 6, "h": 4 } },
      { "type": "bar", "metric": "calendars.bookings", "title": "Appointments by status", "breakdowns": ["status"], "layout": { "x": 6, "y": 11, "w": 6, "h": 4 } },
    ],
  },
  {
    "id": "contacts",
    "name": "Contacts",
    "description": "New Contacts, opt-ins and form submissions, by source, owner and campaign.",
    "widgets": [
      { "type": "number", "metric": "contacts.new", "title": "New Contacts", "compare": true, "layout": { "x": 0, "y": 0, "w": 4, "h": 3 } },
      { "type": "number", "metric": "sites.opt-ins", "title": "Opt-ins", "compare": true, "layout": { "x": 4, "y": 0, "w": 4, "h": 3 } },
      { "type": "number", "metric": "sites.form-submissions", "title": "Form submissions", "compare": true, "layout": { "x": 8, "y": 0, "w": 4, "h": 3 } },
      { "type": "line", "metric": "contacts.new", "title": "New Contacts over time", "compare": true, "layout": { "x": 0, "y": 3, "w": 8, "h": 4 } },
      { "type": "pie", "metric": "contacts.new", "title": "New Contacts by source", "breakdowns": ["source"], "layout": { "x": 8, "y": 3, "w": 4, "h": 4 } },
      { "type": "table", "metric": "contacts.new", "title": "Top owners by new contacts", "breakdowns": ["ownerId"], "layout": { "x": 0, "y": 7, "w": 6, "h": 4 } },
      { "type": "bar", "metric": "contacts.new", "title": "New Contacts by campaign", "breakdowns": ["utmCampaign"], "layout": { "x": 6, "y": 7, "w": 6, "h": 4 } },
      { "type": "heatmap", "metric": "contacts.new", "title": "Sources by owner", "breakdowns": ["source", "ownerId"], "layout": { "x": 0, "y": 11, "w": 12, "h": 5 } },
    ],
  },
  {
    "id": "opportunities",
    "name": "Opportunities",
    "description": "Won revenue over time, by owner, source and pipeline.",
    "widgets": [
      { "type": "number", "metric": "opportunities.won-revenue", "title": "Won revenue", "compare": true, "layout": { "x": 0, "y": 0, "w": 6, "h": 3 } },
      { "type": "number", "metric": "contacts.new", "title": "New Contacts", "compare": true, "layout": { "x": 6, "y": 0, "w": 6, "h": 3 } },
      { "type": "line", "metric": "opportunities.won-revenue", "title": "Won revenue over time", "compare": true, "layout": { "x": 0, "y": 3, "w": 12, "h": 4 } },
      { "type": "table", "metric": "opportunities.won-revenue", "title": "Top owners by won revenue", "breakdowns": ["ownerId"], "layout": { "x": 0, "y": 7, "w": 6, "h": 4 } },
      { "type": "pie", "metric": "opportunities.won-revenue", "title": "Won revenue by source", "breakdowns": ["source"], "layout": { "x": 6, "y": 7, "w": 6, "h": 4 } },
      { "type": "bar", "metric": "opportunities.won-revenue", "title": "Won revenue by pipeline and owner", "breakdowns": ["pipelineId", "ownerId"], "layout": { "x": 0, "y": 11, "w": 12, "h": 4 } },
    ],
  },
  {
    "id": "payments",
    "name": "Payments",
    "description": "Net sales (what customers paid before tax and tips, less refunds), payments, refunds and best sellers.",
    "widgets": [
      { "type": "number", "metric": "payments.net", "title": "Net sales", "compare": true, "layout": { "x": 0, "y": 0, "w": 4, "h": 3 } },
      { "type": "number", "metric": "payments.count", "title": "Payments", "compare": true, "layout": { "x": 4, "y": 0, "w": 4, "h": 3 } },
      { "type": "number", "metric": "payments.refunded", "title": "Refunds", "compare": true, "layout": { "x": 8, "y": 0, "w": 4, "h": 3 } },
      { "type": "line", "metric": "payments.net", "title": "Net sales over time", "compare": true, "layout": { "x": 0, "y": 3, "w": 12, "h": 4 } },
      { "type": "table", "metric": "payments.product-sales", "title": "Best sellers by sales", "breakdowns": ["productId"], "layout": { "x": 0, "y": 7, "w": 6, "h": 4 } },
      { "type": "table", "metric": "payments.units-sold", "title": "Best sellers by units", "breakdowns": ["productId"], "layout": { "x": 6, "y": 7, "w": 6, "h": 4 } },
      { "type": "bar", "metric": "payments.count", "title": "Payments by day", "layout": { "x": 0, "y": 11, "w": 6, "h": 4 } },
      { "type": "line", "metric": "payments.refunded", "title": "Refunds over time", "compare": true, "layout": { "x": 6, "y": 11, "w": 6, "h": 4 } },
    ],
  },
  {
    "id": "memberships",
    "name": "Memberships",
    "description": "Everyone with access to an Offer or a group, counted once: how many there are, who joined, and who left and why.",
    "widgets": [
      { "type": "number", "metric": "memberships.members", "title": "Members", "compare": true, "layout": { "x": 0, "y": 0, "w": 4, "h": 3 } },
      { "type": "number", "metric": "memberships.joined", "title": "Members joined", "compare": true, "layout": { "x": 4, "y": 0, "w": 4, "h": 3 } },
      { "type": "number", "metric": "memberships.left", "title": "Members left", "compare": true, "layout": { "x": 8, "y": 0, "w": 4, "h": 3 } },
      { "type": "line", "metric": "memberships.members", "title": "Members over time", "compare": true, "layout": { "x": 0, "y": 3, "w": 8, "h": 4 } },
      { "type": "pie", "metric": "memberships.left", "title": "Why members left", "breakdowns": ["reason"], "layout": { "x": 8, "y": 3, "w": 4, "h": 4 } },
    ],
  },
  {
    "id": "conversations",
    "name": "Conversations",
    "description": "Messages received and sent, calls and their answer rate, by channel and team member.",
    "widgets": [
      { "type": "number", "metric": "conversations.messages-received", "title": "Messages received", "compare": true, "layout": { "x": 0, "y": 0, "w": 3, "h": 3 } },
      { "type": "number", "metric": "conversations.messages-sent", "title": "Messages sent", "compare": true, "layout": { "x": 3, "y": 0, "w": 3, "h": 3 } },
      { "type": "number", "metric": "calls.count", "title": "Calls", "compare": true, "layout": { "x": 6, "y": 0, "w": 3, "h": 3 } },
      { "type": "number", "metric": "calls.answer-rate", "title": "Answer rate", "compare": true, "layout": { "x": 9, "y": 0, "w": 3, "h": 3 } },
      { "type": "line", "metric": "conversations.messages-received", "title": "Messages received over time", "compare": true, "layout": { "x": 0, "y": 3, "w": 8, "h": 4 } },
      { "type": "pie", "metric": "conversations.messages-received", "title": "Messages received by channel", "breakdowns": ["channel"], "layout": { "x": 8, "y": 3, "w": 4, "h": 4 } },
      { "type": "bar", "metric": "calls.count", "title": "Calls by outcome", "breakdowns": ["status"], "layout": { "x": 0, "y": 7, "w": 6, "h": 4 } },
      { "type": "table", "metric": "calls.count", "title": "Top team members by calls", "breakdowns": ["userId"], "layout": { "x": 6, "y": 7, "w": 6, "h": 4 } },
    ],
  },
  {
    "id": "calendars",
    "name": "Calendars",
    "description": "Appointments and the people who have them, by status, Calendar and team member.",
    "widgets": [
      { "type": "number", "metric": "calendars.bookings", "title": "Appointments", "compare": true, "layout": { "x": 0, "y": 0, "w": 6, "h": 3 } },
      { "type": "number", "metric": "calendars.unique-bookers", "title": "People with appointments", "compare": true, "layout": { "x": 6, "y": 0, "w": 6, "h": 3 } },
      { "type": "line", "metric": "calendars.bookings", "title": "Appointments over time", "compare": true, "layout": { "x": 0, "y": 3, "w": 8, "h": 4 } },
      { "type": "pie", "metric": "calendars.bookings", "title": "Appointments by status", "breakdowns": ["status"], "layout": { "x": 8, "y": 3, "w": 4, "h": 4 } },
      { "type": "table", "metric": "calendars.bookings", "title": "Top calendars", "breakdowns": ["calendarId"], "layout": { "x": 0, "y": 7, "w": 6, "h": 4 } },
      { "type": "table", "metric": "calendars.bookings", "title": "Top team members by appointments", "breakdowns": ["userId"], "layout": { "x": 6, "y": 7, "w": 6, "h": 4 } },
      { "type": "heatmap", "metric": "calendars.bookings", "title": "Appointments by team member and status", "breakdowns": ["userId", "status"], "layout": { "x": 0, "y": 11, "w": 12, "h": 5 } },
    ],
  },
  {
    "id": "reputation",
    "name": "Reputation",
    "description": "New reviews, the average rating, reply rate and time, by rating and site.",
    "widgets": [
      { "type": "number", "metric": "reputation.reviews", "title": "New reviews", "compare": true, "layout": { "x": 0, "y": 0, "w": 3, "h": 3 } },
      { "type": "number", "metric": "reputation.average-rating", "title": "Average rating", "compare": true, "layout": { "x": 3, "y": 0, "w": 3, "h": 3 } },
      { "type": "number", "metric": "reputation.reply-rate", "title": "Reply rate", "compare": true, "layout": { "x": 6, "y": 0, "w": 3, "h": 3 } },
      { "type": "number", "metric": "reputation.reply-time", "title": "Time to reply", "compare": true, "layout": { "x": 9, "y": 0, "w": 3, "h": 3 } },
      { "type": "line", "metric": "reputation.reviews", "title": "Reviews over time", "compare": true, "layout": { "x": 0, "y": 3, "w": 8, "h": 4 } },
      { "type": "pie", "metric": "reputation.reviews", "title": "Reviews by rating", "breakdowns": ["rating"], "layout": { "x": 8, "y": 3, "w": 4, "h": 4 } },
      { "type": "bar", "metric": "reputation.reviews", "title": "Reviews by site", "breakdowns": ["site"], "layout": { "x": 0, "y": 7, "w": 6, "h": 4 } },
      { "type": "bar", "metric": "reputation.requests-sent", "title": "Review requests sent", "layout": { "x": 6, "y": 7, "w": 6, "h": 4 } },
    ],
  },
  {
    "id": "ads",
    "name": "Ads",
    "description": "Ad spend, contacts from ads and the cost of each, by campaign.",
    "widgets": [
      { "type": "number", "metric": "ads.spend", "title": "Ad spend", "compare": true, "layout": { "x": 0, "y": 0, "w": 4, "h": 3 } },
      { "type": "number", "metric": "ads.new-contacts", "title": "Contacts from ads", "compare": true, "layout": { "x": 4, "y": 0, "w": 4, "h": 3 } },
      { "type": "number", "metric": "ads.cost-per-new-contact", "title": "Cost per new contact", "compare": true, "layout": { "x": 8, "y": 0, "w": 4, "h": 3 } },
      { "type": "line", "metric": "ads.spend", "title": "Ad spend over time", "compare": true, "layout": { "x": 0, "y": 3, "w": 8, "h": 4 } },
      { "type": "table", "metric": "ads.new-contacts", "title": "Top campaigns by contacts", "breakdowns": ["campaignId"], "layout": { "x": 8, "y": 3, "w": 4, "h": 4 } },
      { "type": "bar", "metric": "ads.spend", "title": "Spend by campaign", "breakdowns": ["campaignId"], "layout": { "x": 0, "y": 7, "w": 6, "h": 4 } },
      { "type": "bar", "metric": "ads.new-contacts", "title": "Contacts from ads by day", "layout": { "x": 6, "y": 7, "w": 6, "h": 4 } },
    ],
  },
  {
    "id": "sites",
    "name": "Sites and funnels",
    "description": "Page views, visitors, opt-ins and conversion, by page, funnel step and form.",
    "widgets": [
      { "type": "number", "metric": "sites.page-views", "title": "Page views", "compare": true, "layout": { "x": 0, "y": 0, "w": 3, "h": 3 } },
      { "type": "number", "metric": "sites.unique-visitors", "title": "Visitors", "compare": true, "layout": { "x": 3, "y": 0, "w": 3, "h": 3 } },
      { "type": "number", "metric": "sites.opt-ins", "title": "Opt-ins", "compare": true, "layout": { "x": 6, "y": 0, "w": 3, "h": 3 } },
      { "type": "number", "metric": "sites.conversion-rate", "title": "Conversion rate", "compare": true, "layout": { "x": 9, "y": 0, "w": 3, "h": 3 } },
      { "type": "line", "metric": "sites.page-views", "title": "Page views over time", "compare": true, "layout": { "x": 0, "y": 3, "w": 8, "h": 4 } },
      { "type": "funnel", "metric": "sites.page-views", "title": "Funnel steps", "breakdowns": ["step"], "layout": { "x": 8, "y": 3, "w": 4, "h": 4 } },
      { "type": "table", "metric": "sites.page-views", "title": "Top pages", "breakdowns": ["pageId"], "layout": { "x": 0, "y": 7, "w": 6, "h": 4 } },
      { "type": "bar", "metric": "sites.form-submissions", "title": "Submissions by form", "breakdowns": ["formId"], "layout": { "x": 6, "y": 7, "w": 6, "h": 4 } },
    ],
  },
]);
    all.as_array().cloned().unwrap_or_default()
});
