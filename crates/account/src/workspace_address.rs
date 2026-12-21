// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::LazyLock;

use madops_base::Platform;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::front::start::whatwg_url;
use madops_base::record::invalid;
use madops_base::seams::declared::account::routes_to_agency;
use madops_base::shared::links::neutral_portal_host;
use regex::Regex;

const PLATFORM_LABELS: &str = "www app admin api auth id login signup support help status origin domains staging stg pilot mcp mail smtp imap pop webmail mx bounces bounce replies reply inbound outbound send email autodiscover autoconfig mta-sts sites pages preview editor scripts files pay link hooks images media live rtc forms portal cdn static assets";

static LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9](?:[a-z0-9-]{0,54}[a-z0-9])?$").expect("label pattern"));
static SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-[a-f0-9]{8}$").expect("suffix pattern"));
static SERVICE_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^MADOS_.*(?:_HOSTS?|_ORIGIN|_DOMAIN|_BASE|_ZONE|_URL)$").expect("service key pattern"));

pub struct WorkspaceAddresses {
    platform: Platform,
    pub domain: String,
    reserved: BTreeSet<String>,
}

pub struct Checked {
    pub host: String,
    pub available: bool,
}

fn service_hosts(platform: &Platform) -> Vec<String> {
    platform.env.iter().filter(|(key, value)| !value.is_empty() && SERVICE_KEY.is_match(key)).flat_map(|(_, value)| value.split(',').map(str::to_owned).collect::<Vec<_>>()).collect()
}

pub fn workspace_addresses(platform: &Platform) -> Option<WorkspaceAddresses> {
    let domain = platform.settings().ok()?.neutral_domain.clone()?;
    let mut reserved: BTreeSet<String> = PLATFORM_LABELS.split(' ').map(str::to_owned).collect();
    for address in service_hosts(platform) {
        let text = if address.contains("://") { address.clone() } else { format!("https://{address}") };
        let Some(url) = whatwg_url(&text) else { continue };
        let host = url.hostname;
        if host.ends_with(&format!(".{domain}")) {
            let head = &host[..host.len() - domain.len() - 1];
            reserved.insert(head.split('.').next_back().unwrap_or_default().to_owned());
        }
    }
    Some(WorkspaceAddresses { platform: platform.clone(), domain, reserved })
}

impl WorkspaceAddresses {
    pub async fn check(&self, raw: &str) -> Result<Checked, Error> {
        let label = madops_base::shared::js::trim(raw).to_lowercase();
        if !LABEL.is_match(&label) || label.contains("--") || label.encode_utf16().count() + self.domain.encode_utf16().count() + 8 > 253 {
            return Err(invalid("workspaceAddress", "Use 1 to 56 letters, numbers or hyphens. Start and end with a letter or number and use single hyphens.").into());
        }
        let host = format!("{label}.{}", self.domain);
        if self.reserved.contains(&label) || label.ends_with("-portal") || SUFFIX.is_match(&label) {
            return Ok(Checked { host, available: false });
        }
        let portal = neutral_portal_host(&host);
        let hosts = Param::array(&[&host, &portal]);
        let available = self
            .platform
            .database
            .system(|db| async move {
                Ok(db
                    .query_opt(
                        "SELECT NOT EXISTS (SELECT 1 FROM brand_settings WHERE neutral_host = ANY($1))
            AND NOT EXISTS (SELECT 1 FROM identity.hosts WHERE host = ANY($1))
            AND NOT EXISTS (SELECT 1 FROM brand_domains WHERE host = ANY($1) AND status = 'verified' AND removed_at IS NULL)
            AND NOT EXISTS (SELECT 1 FROM sites_domains WHERE host = ANY($1) AND status IN ('verified', 'suspended')) AS available",
                        &[hosts],
                    )
                    .await?
                    .and_then(|r| r.bool("available")))
            })
            .await?;
        if available != Some(true) {
            return Ok(Checked { host, available: false });
        }
        let available = if let Some(routes) = routes_to_agency(&self.platform.seams) {
            let (workspace, portal) = futures::try_join!(routes.routes_to_agency(&host), routes.routes_to_agency(&portal))?;
            workspace && portal
        } else {
            true
        };
        Ok(Checked { host, available })
    }
}
