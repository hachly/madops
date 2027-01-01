// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde_json::{Map, Value, json};

use crate::format::{Files, keys, site_of};

pub const REGIONS: [&str; 4] = ["eu", "uk", "us", "other"];
pub const MODES: [&str; 3] = ["ask", "notice", "off"];

#[derive(Clone, Debug, PartialEq)]
pub struct Banner {
    pub wording: String,
    pub regions: Vec<(String, String)>,
}

impl Banner {
    pub fn mode(&self, region: &str) -> &str {
        self.regions.iter().find(|(r, _)| r == region).map_or("off", |(_, m)| m.as_str())
    }

    pub fn regions_json(&self) -> Value {
        let mut out = Map::new();
        for (region, mode) in &self.regions {
            out.insert(region.clone(), json!(mode));
        }
        Value::Object(out)
    }

    pub fn to_json(&self) -> Value {
        json!({ "wording": self.wording, "regions": self.regions_json() })
    }
}

pub const DEFAULT_WORDING: &str = "We use cookies to run this site. With your consent we also use them to remember your choices, measure visits and show relevant ads.";

pub const CONNECTED_WORDING: &str = "We use cookies to run this site. With your consent we also use them to remember your choices, measure visits and connect them with the details you give us, and show relevant ads.";

pub const CONNECTED_SINCE: &str = "pagesOnContactSince";

pub fn connected_since(settings: &Value) -> Option<&str> {
    settings.get(CONNECTED_SINCE).and_then(Value::as_str)
}

pub fn default_banner() -> Banner {
    Banner { wording: DEFAULT_WORDING.to_owned(), regions: REGIONS.map(|region| (region.to_owned(), "off".to_owned())).to_vec() }
}

const EEA: [&str; 30] = ["AT", "BE", "BG", "HR", "CY", "CZ", "DK", "EE", "FI", "FR", "DE", "GR", "HU", "IE", "IT", "LV", "LT", "LU", "MT", "NL", "PL", "PT", "RO", "SK", "SI", "ES", "SE", "IS", "LI", "NO"];

pub fn region_of(country: Option<&str>) -> &'static str {
    let Some(country) = country else { return "other" };
    let code = country.to_uppercase();
    if EEA.contains(&code.as_str()) {
        return "eu";
    }
    if code == "GB" || code == "UK" {
        return "uk";
    }
    if code == "US" {
        return "us";
    }
    "other"
}

fn set_mode(regions: &mut [(String, String)], region: &str, mode: &str) {
    if let Some(entry) = regions.iter_mut().find(|(r, _)| r == region) {
        entry.1 = mode.to_owned();
    }
}

pub fn banner_of(settings: &Value) -> Banner {
    let saved = settings.get("consentBanner").unwrap_or(&Value::Null);
    let mut regions = default_banner().regions;
    if let Some(given) = saved.get("regions").filter(|r| r.is_object()) {
        for region in REGIONS {
            if let Some(Value::String(mode)) = given.get(region)
                && MODES.contains(&mode.as_str())
            {
                set_mode(&mut regions, region, mode);
            }
        }
    }
    let wording = match saved.get("wording") {
        Some(Value::String(w)) if !madops_base::shared::js::trim(w).is_empty() && w != DEFAULT_WORDING && w != CONNECTED_WORDING => w.clone(),
        _ if connected_since(settings).is_some() => CONNECTED_WORDING.to_owned(),
        _ => DEFAULT_WORDING.to_owned(),
    };
    Banner { wording, regions }
}

pub fn own_banner(settings: &Value) -> Option<Value> {
    settings.get("consentBanner").filter(|b| b.is_object()).map(|b| banner_of(&json!({ "consentBanner": b })).to_json())
}

pub fn with_banner(settings: &Value, brought: Option<&Value>, now: &str) -> Option<Value> {
    let next = own_banner(&json!({ "consentBanner": brought? }))?;
    if settings.get("consentBanner") == Some(&next) {
        return None;
    }
    let mut out = settings.as_object().cloned().unwrap_or_default();
    if connected_since(settings).is_some() && banner_of(settings).regions_json() != next["regions"] {
        out.insert(CONNECTED_SINCE.into(), json!(now));
    }
    out.insert("consentBanner".into(), next);
    Some(Value::Object(out))
}

pub const OUTSIDE_WORDING: &str = "Asked by the website's own consent banner; the tracking script was told the visitor's choice.";

pub fn tracking_banner_of(saved: Option<&Value>) -> Banner {
    let mut regions = default_banner().regions;
    if let Some(saved) = saved.filter(|s| s.is_object()) {
        for region in REGIONS {
            if let Some(Value::String(mode)) = saved.get(region)
                && MODES.contains(&mode.as_str())
            {
                set_mode(&mut regions, region, mode);
            }
        }
    }
    Banner { wording: OUTSIDE_WORDING.to_owned(), regions }
}

pub fn purpose_of(script: &Value) -> &str {
    let unset = if script["tracking"] == true { "analytics" } else { "necessary" };
    script["purpose"].as_str().unwrap_or(unset)
}

pub fn loads_for(script: &Value, mode: &str, choice: Option<&Value>) -> &'static str {
    let purpose = purpose_of(script);
    match choice {
        _ if purpose == "necessary" => "now",
        Some(choice) if choice[purpose] == true => "now",
        Some(_) => "never",
        None if mode == "ask" => "after-consent",
        None => "now",
    }
}

pub fn may_track(mode: &str, choice: Option<&Value>) -> bool {
    match choice {
        Some(choice) => choice.get("analytics") == Some(&Value::Bool(true)),
        None => mode != "ask",
    }
}

pub fn scripts_in(files: &Files) -> Vec<Value> {
    let mut out: Vec<Value> = site_of(files)["code"]["scripts"].as_array().cloned().unwrap_or_default();
    for path in keys(files) {
        if !path.starts_with("pages/") {
            continue;
        }
        let text = files.get(&path).and_then(Value::as_str).unwrap_or("");
        let Ok(page) = crate::jsjson::js_parse(text) else { continue };
        if let Some(Value::Array(scripts)) = page.get("code").and_then(|c| c.get("scripts")) {
            out.extend(scripts.iter().cloned());
        }
    }
    out
}

pub fn attr(text: &str) -> String {
    text.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;")
}

fn replace_ci(text: &str, needle: &str, with: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::new();
    let mut at = 0;
    while let Some(found) = lower[at..].find(needle) {
        let start = at + found;
        out.push_str(&text[at..start]);
        out.push_str(with);
        at = start + needle.len();
    }
    out.push_str(&text[at..]);
    out
}

pub fn gated_scripts_html(scripts: Option<&[Value]>, placement: &str) -> String {
    let mut out = String::new();
    for s in scripts.unwrap_or(&[]) {
        if s.get("placement").and_then(Value::as_str) != Some(placement) {
            continue;
        }
        let code = s.get("code").and_then(Value::as_str).unwrap_or("");
        let html = if madops_base::shared::js::trim_start(code).starts_with('<') { code.to_owned() } else { format!("<script>{}</script>", replace_ci(code, "</script", "<\\/script")) };
        let purpose = purpose_of(s);
        if purpose == "necessary" {
            out.push_str(&html);
            continue;
        }
        let name = s.get("name").and_then(Value::as_str).unwrap_or("");
        out.push_str(&format!(
            "<template data-ps-purpose=\"{purpose}\" data-ps-name=\"{}\">{}</template>",
            attr(name),
            replace_ci(&html, "</template", "<\\/template")
        ));
    }
    out
}

pub const CONSENT_LOADER: &str = "(function(){var d=document,m=d.querySelector('meta[name=\"ps-site\"]'),k=m?m.getAttribute('content'):'',S='ps-consent:'+k;function t(){try{return localStorage.getItem(S)}catch(e){return null}}function run(p){d.querySelectorAll('template[data-ps-purpose]').forEach(function(x){if(p.indexOf(x.getAttribute('data-ps-purpose'))<0)return;var f=x.content;f.querySelectorAll('script').forEach(function(o){var n=d.createElement('script');for(var i=0;i<o.attributes.length;i++)n.setAttribute(o.attributes[i].name,o.attributes[i].value);n.text=o.text;o.replaceWith(n)});x.replaceWith(f)})}window.psConsent={siteKey:k,token:t,apply:run,open:function(){var p=window.psConsent;if(p.show)p.show();else p.wanted=true}};var u=m&&m.getAttribute('data-src');if(u){var s=d.createElement('script');s.async=true;s.src=u;s.setAttribute('data-site-key',k);d.head.appendChild(s)}})();";

pub const PERSON_LOADER: &str = "(function(){var K='ps-person';function get(){try{return JSON.parse(sessionStorage.getItem(K)||'null')}catch(e){return null}}window.addEventListener('message',function(e){var d=e.data;if(!d||typeof d!=='object')return;var from=null;document.querySelectorAll('iframe').forEach(function(f){if(f.contentWindow===e.source)from=f});if(!from)return;if(d.type==='ps-person'&&from.classList.contains('ps-form')&&d.person&&typeof d.person==='object'){try{sessionStorage.setItem(K,JSON.stringify(d.person))}catch(x){}}if(d.type==='ps-height'&&typeof d.height==='number'&&d.height>0){from.style.minHeight='0';from.style.height=Math.min(20000,Math.ceil(d.height))+'px'}if(d.type==='ps-done'){var r=from.getBoundingClientRect();if(r.top<0||r.bottom>innerHeight)from.scrollIntoView({block:'center'})}if(d.type==='ps-ready'&&from.classList.contains('ps-calendar')){var p=get();if(p)try{e.source.postMessage({type:'ps-prefill',person:p},new URL(from.src).origin)}catch(x){}}})})();";

pub const FRAME_LOADER: &str = "addEventListener('message',function(e){var d=e.data;if(!d||(d.type!=='ps-height'&&d.type!=='ps-done'))return;document.querySelectorAll('iframe').forEach(function(f){if(f.contentWindow!==e.source)return;if(d.height>0){f.style.minHeight='0';f.style.height=Math.min(20000,Math.ceil(d.height))+'px'}if(d.type==='ps-done'){var r=f.getBoundingClientRect();if(r.top<0||r.bottom>innerHeight)f.scrollIntoView({block:'center'})}})})";

pub fn consent_head(site_key: &str, banner_src: &str) -> String {
    format!("<meta name=\"ps-site\" content=\"{}\" data-src=\"{}\"><script>{CONSENT_LOADER}</script><script>{PERSON_LOADER}</script>", attr(site_key), attr(banner_src))
}
