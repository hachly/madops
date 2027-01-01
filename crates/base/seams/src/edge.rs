// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod mx;
pub use mx::resolve_mx;

use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::error::{Error, ErrorCode, ToolError};
use madops_base_core::seams::Seams;
use madops_base_shared::js;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Certificate {
    Pending,
    Issued,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeHostname {
    pub host: String,
    pub certificate: Certificate,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeProof {
    #[serde(rename = "type")]
    pub type_: String,
    pub host: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EdgeFailure(pub String);

impl std::fmt::Display for EdgeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug)]
pub enum EdgeError {
    Failure(EdgeFailure),
    Other(Error),
}

impl std::fmt::Display for EdgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failure(failure) => f.write_str(&failure.0),
            Self::Other(error) => write!(f, "{error}"),
        }
    }
}

impl From<EdgeFailure> for EdgeError {
    fn from(failure: EdgeFailure) -> Self {
        Self::Failure(failure)
    }
}

impl From<Error> for EdgeError {
    fn from(error: Error) -> Self {
        Self::Other(error)
    }
}

#[async_trait]
pub trait EdgeProvider: Send + Sync {
    async fn bind(&self, host: &str) -> Result<EdgeHostname, EdgeError>;
    async fn unbind(&self, host: &str) -> Result<(), EdgeError>;
    async fn suspend(&self, host: &str, suspended: bool) -> Result<(), EdgeError>;
    fn target(&self) -> Option<Option<String>> {
        None
    }
    fn proof(&self, _host: &str) -> Option<Option<EdgeProof>> {
        None
    }
}

pub struct NoEdge;

pub const NO_EDGE: NoEdge = NoEdge;

#[async_trait]
impl EdgeProvider for NoEdge {
    async fn bind(&self, _host: &str) -> Result<EdgeHostname, EdgeError> {
        Err(EdgeFailure("No edge is set up for custom domains on this installation: set up Cloudflare for SaaS first.".into()).into())
    }
    async fn unbind(&self, _host: &str) -> Result<(), EdgeError> {
        Ok(())
    }
    async fn suspend(&self, _host: &str, _suspended: bool) -> Result<(), EdgeError> {
        Ok(())
    }
}

pub fn put_edge(seams: &Seams, edge: Arc<dyn EdgeProvider>) {
    seams.put::<dyn EdgeProvider>(edge);
}

pub fn find_edge(seams: &Seams) -> Option<Arc<dyn EdgeProvider>> {
    seams.find::<dyn EdgeProvider>()
}

pub fn edge_or_none(seams: &Seams) -> Arc<dyn EdgeProvider> {
    find_edge(seams).unwrap_or_else(|| Arc::new(NoEdge))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DnsRecord {
    #[serde(rename = "TXT")]
    Txt,
    #[serde(rename = "CNAME")]
    Cname,
    #[serde(rename = "A")]
    A,
}

impl DnsRecord {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Txt => "TXT",
            Self::Cname => "CNAME",
            Self::A => "A",
        }
    }
}

#[async_trait]
pub trait Dns: Send + Sync {
    async fn resolve(&self, type_: DnsRecord, name: &str) -> Result<Vec<String>, Error>;

    async fn resolve_mx(&self, name: &str) -> Result<Vec<String>, Error> {
        resolve_mx(name).await.ok_or_else(|| dns_unanswered(name))
    }
}

pub async fn txt_holds(dns: &dyn Dns, name: &str, value: &str) -> Result<bool, Error> {
    Ok(dns.resolve(DnsRecord::Txt, name).await?.iter().any(|found| js::trim(found) == value))
}

pub fn dns_unanswered(name: &str) -> Error {
    ToolError::new(ErrorCode::InvalidInput, format!("We could not look up {name} in DNS just now. Try again in a few minutes.")).into()
}

pub fn put_system_dns(seams: &Seams, dns: Arc<dyn Dns>) {
    seams.put::<dyn Dns>(dns);
}

pub fn system_dns(seams: &Seams) -> Result<Arc<dyn Dns>, Error> {
    seams.find::<dyn Dns>().ok_or_else(|| Error::other("No DNS lookup is registered: the edge crate provides it"))
}

#[cfg(feature = "harness")]
pub mod bridged {
    use std::sync::Arc;

    use async_trait::async_trait;
    use madops_base_core::error::Error;
    use madops_base_core::harness::HarnessBridge;
    use serde_json::{Value, json};

    use super::{Dns, DnsRecord, EdgeError, EdgeFailure, EdgeHostname, EdgeProof, EdgeProvider};
    use crate::networks::bridge::{Thrown, call};

    pub struct BridgedEdge {
        bridge: Arc<dyn HarnessBridge>,
        target: Option<Option<String>>,
    }

    impl BridgedEdge {
        pub fn new(bridge: Arc<dyn HarnessBridge>, target: Option<Option<String>>) -> Self {
            Self { bridge, target }
        }

        async fn ask(&self, method: &str, args: Vec<Value>) -> Result<Value, EdgeError> {
            call(self.bridge.as_ref(), &format!("fakes/edge/{method}"), args).await.map_err(thrown)
        }
    }

    fn thrown(thrown: Thrown) -> EdgeError {
        if thrown.is("EdgeFailure") {
            return EdgeError::Failure(EdgeFailure(thrown.message));
        }
        EdgeError::Other(Error::other(thrown.message))
    }

    #[async_trait]
    impl EdgeProvider for BridgedEdge {
        async fn bind(&self, host: &str) -> Result<EdgeHostname, EdgeError> {
            let answer = self.ask("bind", vec![json!(host)]).await?;
            serde_json::from_value(answer).map_err(|e| EdgeError::Other(Error::other(format!("bind: the harness answered in another shape: {e}"))))
        }
        async fn unbind(&self, host: &str) -> Result<(), EdgeError> {
            self.ask("unbind", vec![json!(host)]).await.map(|_| ())
        }
        async fn suspend(&self, host: &str, suspended: bool) -> Result<(), EdgeError> {
            self.ask("suspend", vec![json!(host), json!(suspended)]).await.map(|_| ())
        }
        fn target(&self) -> Option<Option<String>> {
            self.target.clone()
        }
        fn proof(&self, _host: &str) -> Option<Option<EdgeProof>> {
            None
        }
    }

    pub struct BridgedDns {
        bridge: Arc<dyn HarnessBridge>,
    }

    impl BridgedDns {
        pub fn new(bridge: Arc<dyn HarnessBridge>) -> Self {
            Self { bridge }
        }

        async fn lookup(&self, kind: &str, name: &str) -> Result<Vec<String>, Error> {
            let answer = call(self.bridge.as_ref(), "fakes/dns/lookup", vec![json!(kind), json!(name)]).await.map_err(|_| super::dns_unanswered(name))?;
            Ok(answer.as_array().map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default())
        }
    }

    #[async_trait]
    impl Dns for BridgedDns {
        async fn resolve(&self, type_: DnsRecord, name: &str) -> Result<Vec<String>, Error> {
            self.lookup(type_.as_str(), name).await
        }

        async fn resolve_mx(&self, name: &str) -> Result<Vec<String>, Error> {
            self.lookup("MX", name).await
        }
    }
}
