// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base_core::tool::Tool;
use regex::Regex;

const CHATGPT_TOOLS: [&str; 91] = [
    "settings.get", "business-profile.get", "business-profile.update", "wallet.get", "approvals.get", "tags.create", "custom-fields.create",
    "pipelines.create", "pipelines.get", "pipelines.update",
    "calendars.create", "calendars.get", "calendars.update",
    "workflows.recipes.list", "workflows.list", "workflows.get", "workflows.create", "workflows.update", "workflows.validate", "workflows.publish", "workflows.logs.list", "workflows.triggers.list", "workflows.steps.list", "workflows.tools.list",
    "email-templates.list", "email-templates.create",
    "review-requests.settings.get", "review-requests.settings.update", "review-pages.get", "review-sources.list",
    "sites.projects.get", "sites.forms.create", "sites.forms.get", "sites.quizzes.create", "sites.surveys.create", "sites.webinars.create",
    "sites.chat-widgets.create", "sites.domains.add", "sites.funnels.stats",
    "ad-accounts.networks", "ad-accounts.list", "ad-accounts.connect", "ad-accounts.datasets", "ad-accounts.update",
    "ad-campaigns.list", "ad-campaigns.get", "ad-campaigns.create", "ad-campaigns.score", "ad-sets.create", "ad-targeting.search",
    "ads.list", "ads.get", "ads.create", "ads.update", "ads.publish", "ads.pause",
    "ad-leads.forms.list", "ad-leads.mapping.update", "ad-leads.rejected.list", "ad-conversions.configure", "ad-rules.create",
    "knowledge-bases.list", "knowledge-bases.create", "knowledge-bases.crawl.start", "knowledge-bases.sources.add",
    "live-ai-agents.options", "live-ai-agents.list", "live-ai-agents.get", "live-ai-agents.create", "live-ai-agents.update", "live-ai-agents.voice.set",
    "live-ai-agents.voices.list", "live-ai-agents.test", "live-ai-agents.publish", "live-ai-agents.channels.set", "live-ai-agents.limits.set", "live-ai-agents.log.list",
    "phone-numbers.list", "phone-numbers.update", "channel-accounts.list",
    "brands.list", "brands.update", "brands.domains.add", "brands.domains.verify",
    "clients.create", "snapshots.list", "snapshots.starters.list", "snapshots.create", "snapshots.apply", "shared-items.create", "users.invite",
];

static MOVES_MONEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(payments|wallet\.(topups|transfers)|affiliate-payouts|client-plans\.(assign|checkout))\b").expect("money pattern"));

pub fn on_chatgpt(tool: &Tool) -> bool {
    (tool.mcp_core || CHATGPT_TOOLS.contains(&tool.name)) && !MOVES_MONEY.is_match(tool.name)
}
