// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::LazyLock;

use madops_base::shared::words::{by_english, filled};

type Words = HashMap<String, String>;

macro_rules! screens {
    ($($language:literal),+) => { [$(($language, [
        include_str!(concat!("../../../apps/web/src/locales/", $language, "/money.json")),
        include_str!(concat!("../../../apps/web/src/locales/", $language, "/marketing.json")),
        include_str!(concat!("../../../apps/web/src/locales/", $language, "/automation.json")),
        include_str!(concat!("../../../apps/web/src/locales/", $language, "/crm.json")),
        include_str!(concat!("../../../apps/web/src/locales/", $language, "/sites.json")),
    ])),+] };
}

const SCREENS: [(&str, [&str; 5]); 10] = screens!["en", "es", "it", "pt", "de", "fr", "nl", "uk", "ru", "ar"];

const AREAS: [&str; 43] = [
    "money.report.value.",
    "money.report.w.",
    "money.report.",
    "money.reports.kind.figure",
    "money.reports.library.",
    "money.attribution.",
    "money.appointments.",
    "money.staff.",
    "money.metric.byDate",
    "money.calls.number",
    "money.sources.click.gclid",
    "money.subscription.product",
    "automation.overview.",
    "automation.status.",
    "automation.outcome.",
    "automation.panel.logCall.",
    "automation.panel.pipeline",
    "automation.panel.stage",
    "automation.panel.presets.lostReason",
    "automation.panel.presets.adAccount",
    "automation.trigger.kind",
    "automation.trigger.option.sourceId",
    "automation.tab.workflows",
    "automation.fact.value",
    "calendars.manage.cancelled",
    "marketing.stats.",
    "marketing.results.",
    "marketing.kind.social",
    "marketing.aff.affiliate",
    "marketing.accounts.network",
    "marketing.ads.noPage",
    "reputation.tab.reviews",
    "reputation.rating",
    "reputation.reason",
    "reputation.channel",
    "ads.rules.metric.",
    "ads.campaigns.",
    "ads.statistics.",
    "sites.analytics.",
    "sites.canvas.form",
    "sites.stats.step",
    "records.opportunity.",
    "records.value.",
];

static SAID: LazyLock<HashMap<&str, Words>> = LazyLock::new(|| {
    let read = |files: &[&str; 5]| -> Words { files.iter().flat_map(|text| serde_json::from_str::<Words>(text).expect("a language's words are JSON")).collect() };
    let english = read(&SCREENS[0].1);
    let mut keys: Vec<(usize, &str)> = english.keys().filter_map(|key| Some((AREAS.iter().position(|area| key.starts_with(area))?, key.as_str()))).collect();
    keys.sort_unstable();
    let of_language = |(language, files): &(&'static str, [&str; 5])| {
        let mut own = read(files);
        let mut said = Words::new();
        for (_, key) in &keys {
            if let Some(text) = own.remove(*key).filter(|text| !text.is_empty()) {
                said.entry(english[*key].to_lowercase()).or_insert(text);
            }
        }
        said.extend(by_english(language, "report").into_iter().filter_map(|(ours, text)| Some((ours.to_lowercase(), text.as_str()?.to_owned()))));
        (*language, said)
    };
    SCREENS[1..].iter().map(of_language).collect()
});

pub fn said(language: &str, english: &str) -> String {
    SAID.get(language).and_then(|own| own.get(&english.to_lowercase())).map_or_else(|| english.to_owned(), Clone::clone)
}

pub fn say(language: &str, english: &str, values: &[(&str, &str)]) -> String {
    filled(&said(language, english), values)
}
