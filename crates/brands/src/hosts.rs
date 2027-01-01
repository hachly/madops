// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures::future::{BoxFuture, FutureExt, Shared};
use madops_base::Platform;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::identity::hosts::{BrandHost, ClientSurface, HostClient, HostClients, HostKind, provision_brand_host, retire_brand_host};
use madops_base::identity::zitadel::SignInHosts;
use madops_base::seams::declared::brands::portal_domains;
use madops_base::seams::edge::{Certificate, EdgeProvider};
use madops_base::shared::links::neutral_portal_host;

use crate::deps::{edge, migrator, report};

const HOST_STEP_MS: u64 = 30_000;

pub const HOSTS_POLL_MS: u64 = 5_000;

#[derive(Clone, Debug)]
struct HostRow {
    account_id: String,
    brand_id: String,
    host: String,
    kind: String,
    sub_account_id: Option<String>,
}

fn clients_for(host: &str, kind: HostKind) -> HostClients {
    if kind == HostKind::Portal {
        return vec![HostClient { surface: ClientSurface::Portal, client_id: format!("{host}-portal"), audience: format!("{host}-members") }];
    }
    vec![
        HostClient { surface: ClientSurface::Web, client_id: format!("{host}-web"), audience: format!("{host}-staff") },
        HostClient { surface: ClientSurface::Cli, client_id: format!("{host}-cli"), audience: format!("{host}-staff") },
    ]
}

fn with_neutral_portals(found: &[madops_base::db::Row]) -> Vec<HostRow> {
    let mut out = Vec::new();
    for r in found {
        let row = HostRow { account_id: r.string("account_id"), brand_id: r.string("brand_id"), host: r.string("host"), kind: r.string("kind"), sub_account_id: None };
        let neutral = r.bool("neutral") == Some(true);
        let portal = HostRow { host: neutral_portal_host(&row.host), kind: "portal".to_owned(), ..row.clone() };
        out.push(row);
        if neutral {
            out.push(portal);
        }
    }
    out
}

fn kind_of(kind: &str) -> HostKind {
    if kind == "portal" { HostKind::Portal } else { HostKind::App }
}

fn edge_failed(error: madops_base::seams::edge::EdgeError) -> Error {
    Error::other(error.to_string())
}

pub struct HostsWorker {
    platform: Platform,
    running: Mutex<Option<Shared<BoxFuture<'static, ()>>>>,
    busy: Arc<Mutex<HashSet<String>>>,
}

impl HostsWorker {
    pub fn new(platform: Platform) -> Self {
        Self { platform, running: Mutex::new(None), busy: Arc::new(Mutex::new(HashSet::new())) }
    }

    pub fn run(self: &Arc<Self>) -> Shared<BoxFuture<'static, ()>> {
        let mut slot = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(running) = slot.as_ref() {
            return running.clone();
        }
        let me = self.clone();
        let task = tokio::spawn(async move {
            me.tick().await;
            me.running.lock().unwrap_or_else(PoisonError::into_inner).take();
        });
        let running = async move {
            let _ = task.await;
        }
        .boxed()
        .shared();
        *slot = Some(running.clone());
        running
    }

    pub async fn pending(self: &Arc<Self>, host: &str) -> Result<bool, Error> {
        let name = madops_base::shared::js::to_lower(host);
        let m = migrator(&self.platform).await?;
        let row = m.query_opt("SELECT EXISTS (SELECT 1 FROM brand_settings WHERE deleted_at IS NULL AND neutral_host = $1) AS yes", &[Param::from(name.as_str())]).await?;
        let yes = row.and_then(|r| r.bool("yes")) == Some(true);
        if yes {
            drop(self.run());
        }
        Ok(yes)
    }

    async fn tick(self: &Arc<Self>) {
        if let Err(error) = self.pass().await {
            report(&self.platform, &error.to_string());
        }
        if let Some(edge) = edge(&self.platform) {
            if let Err(error) = self.edge_pass(edge).await {
                report(&self.platform, &error.to_string());
            }
        }
    }

    async fn each<F>(&self, name: String, work: F)
    where
        F: Future<Output = Result<(), Error>> + Send + 'static,
    {
        {
            let mut busy = self.busy.lock().unwrap_or_else(PoisonError::into_inner);
            if !busy.insert(name.clone()) {
                return;
            }
        }
        let busy = self.busy.clone();
        let step = name.clone();
        let doing = tokio::spawn(async move {
            let out = work.await;
            busy.lock().unwrap_or_else(PoisonError::into_inner).remove(&name);
            out
        });
        let problem = match tokio::time::timeout(Duration::from_millis(HOST_STEP_MS), doing).await {
            Ok(Ok(Ok(()))) => None,
            Ok(Ok(Err(error))) => Some(error.to_string()),
            Ok(Err(joined)) => Some(joined.to_string()),
            Err(_) => Some(format!("a Brand host's step took over {} seconds; the pass went on without it: {step}", HOST_STEP_MS / 1000)),
        };
        if let Some(problem) = problem {
            report(&self.platform, &problem);
        }
    }

    async fn pass(self: &Arc<Self>) -> Result<(), Error> {
        let m = migrator(&self.platform).await?;
        let found = m
            .query(
                "SELECT s.account_id, s.brand_id, s.neutral_host AS host, 'app' AS kind, true AS neutral FROM brand_settings s WHERE s.deleted_at IS NULL
       UNION ALL
       SELECT d.account_id, d.brand_id, d.host, CASE WHEN d.purpose = 'portal' THEN 'portal' ELSE 'app' END, false FROM brand_serving_domains d
        WHERE d.removed_at IS NULL AND d.status = 'verified' AND d.purpose IN ('app', 'portal')
          AND NOT EXISTS (SELECT 1 FROM brand_settings s WHERE s.account_id = d.account_id AND s.brand_id = d.brand_id AND s.deleted_at IS NOT NULL)",
                &[],
            )
            .await?;
        let portals = match portal_domains(&self.platform.seams) {
            Some(domains) => domains.list().await?,
            None => Vec::new(),
        };
        let mut wanted = with_neutral_portals(&found);
        wanted.extend(portals.into_iter().map(|p| HostRow { account_id: p.account_id, brand_id: p.brand_id, host: p.host, kind: "portal".to_owned(), sub_account_id: Some(p.sub_account_id) }));
        let done = m.query("SELECT account_id, brand_id, host FROM brand_hosts", &[]).await?;
        drop(m);
        let key = |account: &str, brand: &str, host: &str| format!("{account} {brand} {host}");
        let wanted_keys: HashSet<String> = wanted.iter().map(|r| key(&r.account_id, &r.brand_id, &r.host)).collect();
        let done_keys: HashSet<String> = done.iter().map(|r| key(&r.string("account_id"), &r.string("brand_id"), &r.string("host"))).collect();
        let sign_in = self.platform.seams.find::<dyn SignInHosts>();
        for h in &done {
            let (account, brand, host) = (h.string("account_id"), h.string("brand_id"), h.string("host"));
            let named = key(&account, &brand, &host);
            if wanted_keys.contains(&named) {
                continue;
            }
            let platform = self.platform.clone();
            let sign_in = sign_in.clone();
            self.each(format!("retire {named}"), async move {
                retire_brand_host(&migrator(&platform).await?, &account, &brand, &host).await?;
                if let Some(sign_in) = &sign_in {
                    sign_in.remove(&account, &host).await?;
                }
                migrator(&platform).await?.execute("DELETE FROM brand_hosts WHERE account_id = $1 AND host = $2", &[Param::from(account.as_str()), Param::from(host.as_str())]).await?;
                Ok(())
            })
            .await;
        }
        for h in wanted {
            let named = key(&h.account_id, &h.brand_id, &h.host);
            if done_keys.contains(&named) {
                continue;
            }
            self.each(format!("provision {named}"), provision(self.platform.clone(), sign_in.clone(), h)).await;
        }
        Ok(())
    }

    async fn edge_pass(self: &Arc<Self>, edge: Arc<dyn EdgeProvider>) -> Result<(), Error> {
        let m = migrator(&self.platform).await?;
        let found = m
            .query(
                "SELECT s.account_id, s.brand_id, s.neutral_host AS host, 'app' AS kind, true AS neutral FROM brand_settings s WHERE s.deleted_at IS NULL
       UNION
       SELECT d.account_id, d.brand_id, d.host, 'domain' AS kind, false FROM brand_serving_domains d
        WHERE d.removed_at IS NULL AND d.status = 'verified' AND d.purpose <> 'email'
          AND NOT EXISTS (SELECT 1 FROM brand_settings s WHERE s.account_id = d.account_id AND s.brand_id = d.brand_id AND s.deleted_at IS NOT NULL)",
                &[],
            )
            .await?;
        let wanted = with_neutral_portals(&found);
        let bound = m.query("SELECT account_id, brand_id, host, certificate FROM brand_edge_hosts", &[]).await?;
        drop(m);
        let key = |account: &str, host: &str| format!("{account} {host}");
        let wanted_keys: HashSet<String> = wanted.iter().map(|r| key(&r.account_id, &r.host)).collect();
        let bound_by: HashMap<String, String> = bound.iter().map(|r| (key(&r.string("account_id"), &r.string("host")), r.string("certificate"))).collect();
        for b in &bound {
            let (account, host) = (b.string("account_id"), b.string("host"));
            let named = key(&account, &host);
            if wanted_keys.contains(&named) {
                continue;
            }
            let platform = self.platform.clone();
            let edge = edge.clone();
            self.each(format!("unbind {named}"), async move {
                edge.unbind(&host).await.map_err(edge_failed)?;
                migrator(&platform).await?.execute("DELETE FROM brand_edge_hosts WHERE account_id = $1 AND host = $2", &[Param::from(account.as_str()), Param::from(host.as_str())]).await?;
                Ok(())
            })
            .await;
        }
        for w in wanted {
            let named = key(&w.account_id, &w.host);
            if bound_by.get(&named).map(String::as_str) == Some("issued") {
                continue;
            }
            let platform = self.platform.clone();
            let edge = edge.clone();
            self.each(format!("bind {named}"), async move {
                let at = edge.bind(&w.host).await.map_err(edge_failed)?;
                let issued = at.certificate == Certificate::Issued;
                let m = migrator(&platform).await?;
                m.execute(
                    "INSERT INTO brand_edge_hosts (account_id, host, brand_id, certificate) VALUES ($1, $2, $3, $4)
           ON CONFLICT (account_id, host) DO UPDATE SET brand_id = EXCLUDED.brand_id, certificate = EXCLUDED.certificate",
                    &[Param::from(w.account_id.as_str()), Param::from(w.host.as_str()), Param::from(w.brand_id.as_str()), Param::from(if issued { "issued" } else { "pending" })],
                )
                .await?;
                if issued {
                    m.execute(
                        "UPDATE brand_domains SET certificate = 'issued', version = version + 1 WHERE account_id = $1 AND host = $2 AND removed_at IS NULL AND certificate = 'issuing'",
                        &[Param::from(w.account_id.as_str()), Param::from(w.host.as_str())],
                    )
                    .await?;
                }
                Ok(())
            })
            .await;
        }
        Ok(())
    }
}

async fn provision(platform: Platform, sign_in: Option<Arc<dyn SignInHosts>>, h: HostRow) -> Result<(), Error> {
    let kind = kind_of(&h.kind);
    if let Some(sign_in) = &sign_in {
        let left = migrator(&platform)
            .await?
            .query(
                "SELECT DISTINCT h.account_id FROM identity.hosts h
          WHERE h.host = $1 AND h.account_id <> $2 AND h.removed_at IS NOT NULL
            AND NOT EXISTS (SELECT 1 FROM identity.hosts l WHERE l.host = $1 AND l.removed_at IS NULL)",
                &[Param::from(h.host.as_str()), Param::from(h.account_id.as_str())],
            )
            .await?;
        for r in &left {
            sign_in.remove(&r.string("account_id"), &h.host).await?;
        }
    }
    let clients = match &sign_in {
        Some(sign_in) => sign_in.add(&h.account_id, &h.host, kind).await?,
        None => clients_for(&h.host, kind),
    };
    let brand_host = BrandHost { account_id: h.account_id.clone(), brand_id: h.brand_id.clone(), host: h.host.clone(), kind, sub_account_id: h.sub_account_id.clone(), clients: Some(clients) };
    provision_brand_host(&migrator(&platform).await?, &brand_host).await?;
    migrator(&platform)
        .await?
        .execute(
            "INSERT INTO brand_hosts (account_id, host, brand_id) VALUES ($1, $2, $3) ON CONFLICT (account_id, host) DO UPDATE SET brand_id = EXCLUDED.brand_id",
            &[Param::from(h.account_id.as_str()), Param::from(h.host.as_str()), Param::from(h.brand_id.as_str())],
        )
        .await?;
    Ok(())
}
