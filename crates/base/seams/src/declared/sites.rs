// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::json::JsonObject;
use madops_base_core::seams::Seams;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub trait RepositoryShape: Send + Sync {
    fn holds(&self, path: &str) -> bool;
    fn bytes(&self, path: &str) -> bool;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryFiles {
    pub commit: Option<String>,
    pub files: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GitToken {
    Token {
        token: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repository: Option<String>,
    },
    Refused {
        refused: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GitRead {
    Revoked { revoked: bool },
    Files(RepositoryFiles),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderedRepositoryFiles {
    pub commit: Option<String>,
    #[serde(with = "file_entries")]
    pub files: Vec<(String, String)>,
}

mod file_entries {
    use madops_base_core::js::js_keys;
    use madops_base_core::json::JsonObject;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<(String, String)>, D::Error> {
        let mut map = JsonObject::deserialize(input)?;
        let keys = js_keys(&map).into_iter().cloned().collect::<Vec<_>>();
        keys.into_iter().map(|path| {
            let Some(serde_json::Value::String(contents)) = map.swap_remove(&path) else {
                return Err(serde::de::Error::custom("expected file contents as a string"));
            };
            Ok((path, contents))
        }).collect()
    }

    pub fn serialize<S: Serializer>(entries: &[(String, String)], output: S) -> Result<S::Ok, S::Error> {
        output.collect_map(entries.iter().map(|(path, contents)| (path, contents)))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OrderedGitRead {
    Revoked { revoked: bool },
    Files(OrderedRepositoryFiles),
}

impl From<OrderedGitRead> for GitRead {
    fn from(read: OrderedGitRead) -> Self {
        match read {
            OrderedGitRead::Revoked { revoked } => Self::Revoked { revoked },
            OrderedGitRead::Files(f) => Self::Files(RepositoryFiles { commit: f.commit, files: f.files.into_iter().collect() }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GitWrite {
    Commit { commit: String },
    Moved { moved: bool },
    Revoked { revoked: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckState {
    Success,
    Failure,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckOutcome {
    pub state: CheckState,
    pub description: String,
    pub url: Option<String>,
}

pub struct OrderedGitWriteAsk<'a> {
    pub token: &'a str,
    pub repository: &'a str,
    pub branch: &'a str,
    pub files: &'a [(String, String)],
    pub message: &'a str,
    pub parent: Option<&'a str>,
}

pub struct GitWriteAsk<'a> {
    pub token: &'a str,
    pub repository: &'a str,
    pub branch: &'a str,
    pub files: &'a BTreeMap<String, String>,
    pub message: &'a str,
    pub parent: Option<&'a str>,
}

#[async_trait]
pub trait GitProvider: Send + Sync {
    async fn exchange(&self, code: &str, repository: &str) -> Result<Option<GitToken>, Error>;
    async fn create(&self, _code: &str, _repository: &str) -> Option<Result<Option<GitToken>, Error>> {
        None
    }
    async fn read(&self, token: &str, repository: &str, reference: &str, shape: &dyn RepositoryShape, known: Option<&BTreeMap<String, String>>) -> Result<GitRead, Error>;
    async fn read_ordered(&self, token: &str, repository: &str, reference: &str, shape: &dyn RepositoryShape, known: Option<&BTreeMap<String, String>>) -> Result<OrderedGitRead, Error> {
        Ok(match self.read(token, repository, reference, shape, known).await? {
            GitRead::Revoked { revoked } => OrderedGitRead::Revoked { revoked },
            GitRead::Files(f) => OrderedGitRead::Files(OrderedRepositoryFiles { commit: f.commit, files: f.files.into_iter().collect() }),
        })
    }
    async fn write(&self, ask: GitWriteAsk<'_>, shape: &dyn RepositoryShape) -> Result<GitWrite, Error>;
    async fn write_ordered(&self, ask: OrderedGitWriteAsk<'_>, shape: &dyn RepositoryShape) -> Result<GitWrite, Error> {
        let OrderedGitWriteAsk { token, repository, branch, files, message, parent } = ask;
        let files = files.iter().cloned().collect();
        self.write(GitWriteAsk { token, repository, branch, files: &files, message, parent }, shape).await
    }
    async fn report(&self, _token: &str, _repository: &str, _commit: &str, _outcome: &CheckOutcome) -> Option<Result<(), Error>> {
        None
    }
    async fn revoke(&self, _token: &str) -> Option<Result<(), Error>> {
        None
    }
    async fn approval_url(&self, _state: &str, _redirect_uri: &str, _repository: &str) -> Option<Result<String, Error>> {
        None
    }
    fn install_url(&self) -> Option<String> {
        None
    }
    fn signing_secret(&self) -> Option<String> {
        None
    }
}

pub struct GitSetup {
    pub name: String,
    pub provider: Arc<dyn GitProvider>,
}

pub fn put_git(seams: &Seams, name: &str, provider: Arc<dyn GitProvider>) {
    seams.put::<GitSetup>(Arc::new(GitSetup { name: name.to_owned(), provider }));
}

pub fn git(seams: &Seams) -> Option<Arc<GitSetup>> {
    seams.find::<GitSetup>()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuiltFile {
    #[serde(rename = "contentType")]
    pub content_type: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base64: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ComponentInfo {
    pub name: String,
    pub path: String,
    pub editable: Vec<Value>,
    pub imports: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BuildJob {
    pub tenant: String,
    pub files: JsonObject,
    pub components: Vec<(String, ComponentInfo)>,
    pub used: Vec<String>,
    pub inputs: JsonObject,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildResult {
    pub files: Vec<(String, BuiltFile)>,
    #[serde(rename = "meteredMs")]
    pub metered_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildFailure {
    pub message: String,
    pub component: Option<String>,
    pub before: bool,
}

#[derive(Debug)]
pub enum DrawError {
    Build(BuildFailure),
    Other(Error),
}

impl From<Error> for DrawError {
    fn from(error: Error) -> Self {
        Self::Other(error)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unpacked {
    pub files: Vec<(String, Vec<u8>)>,
    pub problems: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderFacts {
    pub icons: Vec<(String, String)>,
    pub tones: Vec<String>,
    pub webinar_part: String,
    pub library_scripts: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Filled {
    #[serde(rename = "type")]
    pub type_: String,
    pub props: JsonObject,
    pub children: Vec<Filled>,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WebPage {
    pub title: String,
    pub body: Vec<Filled>,
    pub tokens: crate::pages::Tokens,
}

#[async_trait]
pub trait SiteDrawing: Send + Sync {
    async fn build_site(&self, code_runtime: Arc<dyn crate::code_runtime::CodeRuntime>, job: BuildJob) -> Result<BuildResult, DrawError>;
    async fn editor_components(&self, files: JsonObject, names: Vec<String>) -> Result<String, DrawError>;
    async fn browser_file(&self, name: &str) -> Result<Vec<u8>, Error>;
    async fn unpack_archives(&self, archives: Vec<(String, Vec<u8>)>) -> Result<Unpacked, Error>;
    async fn look_problem(&self, value: &Value) -> Result<Option<String>, Error>;
    async fn file_for(&self, path: &str) -> Result<String, Error>;
    async fn facts(&self) -> Result<RenderFacts, Error>;
    async fn render_web_page(&self, page: &WebPage) -> Result<String, Error>;
}

pub fn put_site_drawing(seams: &Seams, drawing: Arc<dyn SiteDrawing>) {
    seams.put::<dyn SiteDrawing>(drawing);
}

pub fn site_drawing(seams: &Seams) -> Option<Arc<dyn SiteDrawing>> {
    seams.find::<dyn SiteDrawing>()
}

pub fn require_site_drawing(seams: &Seams) -> Result<Arc<dyn SiteDrawing>, Error> {
    site_drawing(seams).ok_or_else(|| Error::other("No site drawing is registered: the sites crate provides it"))
}

#[cfg(feature = "harness")]
pub mod bridged {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use async_trait::async_trait;
    use madops_base_core::error::Error;
    use madops_base_core::harness::HarnessBridge;
    use serde::de::DeserializeOwned;
    use serde_json::{Value, json};

    use super::*;
    use crate::networks::bridge::call;

    pub struct BridgedGit {
        bridge: Arc<dyn HarnessBridge>,
        methods: Vec<String>,
        install_url: Option<String>,
        signing_secret: Option<String>,
    }

    impl BridgedGit {
        pub fn new(bridge: Arc<dyn HarnessBridge>, methods: &[&str], install_url: Option<String>, signing_secret: Option<String>) -> Self {
            Self { bridge, methods: methods.iter().map(|m| (*m).to_owned()).collect(), install_url, signing_secret }
        }

        async fn ask<R: DeserializeOwned>(&self, method: &str, args: Vec<Value>) -> Result<R, Error> {
            let answer = call(self.bridge.as_ref(), &format!("fakes/git/{method}"), args).await.map_err(|thrown| Error::other(thrown.message))?;
            serde_json::from_value(answer).map_err(|e| Error::other(format!("{method}: the harness answered in another shape: {e}")))
        }

        async fn maybe<R: DeserializeOwned>(&self, method: &str, args: Vec<Value>) -> Option<Result<R, Error>> {
            if !self.methods.iter().any(|m| m == method) {
                return None;
            }
            Some(self.ask(method, args).await)
        }
    }

    #[async_trait]
    impl GitProvider for BridgedGit {
        async fn exchange(&self, code: &str, repository: &str) -> Result<Option<GitToken>, Error> {
            self.ask("exchange", vec![json!(code), json!(repository)]).await
        }
        async fn create(&self, code: &str, repository: &str) -> Option<Result<Option<GitToken>, Error>> {
            self.maybe("create", vec![json!(code), json!(repository)]).await
        }
        async fn read(&self, token: &str, repository: &str, reference: &str, shape: &dyn RepositoryShape, known: Option<&BTreeMap<String, String>>) -> Result<GitRead, Error> {
            self.read_ordered(token, repository, reference, shape, known).await.map(Into::into)
        }
        async fn read_ordered(&self, token: &str, repository: &str, reference: &str, _shape: &dyn RepositoryShape, known: Option<&BTreeMap<String, String>>) -> Result<OrderedGitRead, Error> {
            let mut args = vec![json!(token), json!(repository), json!(reference)];
            if let Some(known) = known {
                args.push(json!(known));
            }
            self.ask("read", args).await
        }
        async fn write(&self, ask: GitWriteAsk<'_>, _shape: &dyn RepositoryShape) -> Result<GitWrite, Error> {
            self.ask("write", vec![json!(ask.token), json!(ask.repository), json!(ask.branch), json!(ask.files), json!(ask.message), json!(ask.parent)]).await
        }
        async fn write_ordered(&self, ask: OrderedGitWriteAsk<'_>, _shape: &dyn RepositoryShape) -> Result<GitWrite, Error> {
            let files = Value::Object(ask.files.iter().map(|(path, contents)| (path.clone(), json!(contents))).collect());
            self.ask("write", vec![json!(ask.token), json!(ask.repository), json!(ask.branch), files, json!(ask.message), json!(ask.parent)]).await
        }
        async fn report(&self, token: &str, repository: &str, commit: &str, outcome: &CheckOutcome) -> Option<Result<(), Error>> {
            self.maybe::<Value>("report", vec![json!(token), json!(repository), json!(commit), json!(outcome)]).await.map(|r| r.map(|_| ()))
        }
        async fn revoke(&self, token: &str) -> Option<Result<(), Error>> {
            self.maybe::<Value>("revoke", vec![json!(token)]).await.map(|r| r.map(|_| ()))
        }
        async fn approval_url(&self, state: &str, redirect_uri: &str, repository: &str) -> Option<Result<String, Error>> {
            self.maybe("approvalUrl", vec![json!(state), json!(redirect_uri), json!(repository)]).await
        }
        fn install_url(&self) -> Option<String> {
            self.install_url.clone()
        }
        fn signing_secret(&self) -> Option<String> {
            self.signing_secret.clone()
        }
    }
}
