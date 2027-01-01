// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::tool::Tool;

pub struct Area {
    pub title: &'static str,
    pub about: &'static str,
    of: &'static [&'static str],
}

const fn area(title: &'static str, about: &'static str, of: &'static [&'static str]) -> Area {
    Area { title, about, of }
}

pub const AREAS: [Area; 34] = [
    area("Contacts", "The people a business knows: their details, tags, notes, files, imports and merges.", &["contacts", "tags", "imports", "erasure-requests", "notes", "attribution"]),
    area("Companies", "The organisations Contacts work for.", &["companies"]),
    area("Consent", "Who may be messaged, on which Channel, and what they agreed to.", &["consent", "consent-settings"]),
    area("Opportunities", "Deals and the pipelines and stages they move through.", &["opportunities", "pipelines"]),
    area("Tasks and projects", "Work to do, on its own or in a project.", &["tasks", "projects"]),
    area("Custom fields and objects", "Fields, values and kinds of Records a business adds for itself.", &["custom-fields", "custom-field-folders", "custom-values", "custom-objects", "records", "merge-fields"]),
    area("Conversations", "Messages to and from Contacts on every Channel, with their assignment, drafts and scheduled sends.", &["conversations", "live-chat", "channels", "channel-accounts", "channel-providers", "sla", "sla-policies", "slack", "templates", "whatsapp-templates", "send-limits", "connectors"]),
    area("Calendars", "Calendars, free times and appointments.", &["calendars"]),
    area("Phone", "Phone numbers, calls, call menus and registration with carriers.", &["phone", "phone-numbers", "phone-settings", "phone-ports", "phone-blocks", "phone-lookups", "calls", "call-outcomes", "call-tracking", "ivr", "voicemail", "voicemail-drops", "verified-numbers", "number-pools", "sender-names", "sending-businesses", "a2p-brands", "a2p-campaigns", "a2p-registrations", "toll-free", "texting-countries", "regulatory-bundles", "emergency-contacts", "registrations"]),
    area("Email", "Email domains, senders, templates, delivery and connected mailboxes.", &["email", "email-domains", "email-senders", "email-templates", "email-blocks", "email-logs", "email-events", "email-health", "email-reply-settings", "email-suppressions", "email-validation", "mailboxes", "account-emails"]),
    area("Campaigns", "Email and text campaigns, and links that count their clicks.", &["campaigns", "campaign-templates", "email-campaigns", "links", "tracking", "marketing"]),
    area("Social", "Social accounts, posts and comments.", &["social", "social-accounts", "social-comments"]),
    area("Ads", "Ad accounts, campaigns, audiences, leads and conversions.", &["ads", "ad-accounts", "ad-campaigns", "ad-sets", "ad-templates", "ad-audiences", "ad-leads", "ad-conversions", "ad-rules", "ad-targeting", "ad-clicks"]),
    area("Reputation", "Reviews, review requests, widgets and testimonials.", &["reviews", "review-pages", "review-qr", "review-requests", "review-sources", "review-widgets", "reputation", "testimonials"]),
    area("Prospecting", "Finding businesses that could become clients.", &["prospects", "prospecting"]),
    area("Workflows", "Automations: their steps, versions and runs.", &["workflows"]),
    area("AI", "AI agents, the assistant, routines and what they know.", &["ai", "live-ai-agents", "assistant", "routines", "knowledge-bases", "computer-use"]),
    area("Sites", "Sites, funnels, pages, forms, surveys, blogs and stores.", &["sites", "builder"]),
    area("Media", "Files, and the folders they are in.", &["media"]),
    area("Memberships", "Courses, communities, members and what they may open.", &["memberships"]),
    area("Payments", "Products, invoices, estimates, subscriptions, orders and refunds.", &["payments", "revenue"]),
    area("Affiliates", "Affiliate programs, their affiliates and payouts.", &["affiliates", "affiliate-programs", "affiliate-payouts"]),
    area("Help desk", "Tickets and help articles.", &["tickets", "portal-tickets", "help-articles", "help-centre", "helpdesk"]),
    area("Reporting", "Dashboards, reports and their numbers.", &["dashboards", "dashboard-templates", "reports", "metrics", "reporting"]),
    area("Search and activity", "Search over everything, notifications, and the log of who changed what.", &["search", "activity-log", "notifications", "needs-attention", "approvals", "live-feeds", "live-updates", "restored-work"]),
    area("Sub-accounts", "The businesses an Account serves: making them, their profile and handing them over.", &["clients", "handovers", "snapshots", "shared-items", "business-profile", "onboarding-checklists"]),
    area("Client plans", "What an agency sells its clients, and their usage and prices.", &["client-plans", "rebilling", "reselling"]),
    area("Wallet and billing", "An Account's Plan, invoices, balance and spending.", &["wallet", "billing"]),
    area("Brands", "Names, looks, domains and menus.", &["brands", "branded-apps", "menu", "scripts", "announcements", "web"]),
    area("Users and Roles", "People who sign in, and what each may do.", &["users", "roles", "grants", "auth", "session"]),
    area("Account", "The Account itself: its settings, exports and keeping times.", &["accounts", "account", "settings", "data-exports", "retention", "get-started", "mobile", "partners", "operations", "operator-access"]),
    area("Apps and keys", "API keys, webhooks, installed apps and apps you build.", &["keys", "webhooks", "apps", "developer-apps", "marketplace", "own-providers", "integrations"]),
    area("API", "Reading what the API offers, and calling its actions by name.", &["api", "tools", "cli", "help"]),
    OTHER,
];

const OTHER: Area = area("More", "Everything else.", &[]);

pub fn area_of(tool: &Tool) -> &'static Area {
    let first = tool.name.split('.').next().unwrap_or_default();
    let named = |word: &str| AREAS.iter().find(|area| area.of.contains(&word));
    named(first).or_else(|| named(tool.permission.module)).unwrap_or(&AREAS[AREAS.len() - 1])
}
