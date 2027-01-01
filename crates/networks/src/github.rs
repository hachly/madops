// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use futures::{StreamExt, TryStreamExt, stream};
use madops_base::front::{Answer as Response, Incoming, Reply, rest::body_text, signing::RsaSigner};
use madops_base::identity::crypto::{hex, sha1};
use madops_base::identity::jwt::b64url;
use madops_base::js::{date_parse, encode_uri_component as encode, js_keys, node_base64};
use madops_base::json::{js_cmp, js_number, stringify};
use madops_base::seams::code_runtime::internet_network;
use madops_base::seams::declared::sites::{
    CheckOutcome, GitProvider, GitRead, GitToken, GitWrite, GitWriteAsk, OrderedGitRead, OrderedGitWriteAsk, OrderedRepositoryFiles, RepositoryShape,
    put_git,
};
use madops_base::seams::networks::{Answer, Call, Method, caller_for, cut, str};
use madops_base::shared::js::is_space;
use madops_base::{
    Platform,
    error::{Error, ErrorCode, ToolError},
    indexmap::IndexMap,
};
use regex::Regex;
use serde_json::{Value, json};

use crate::{
    deliver, setting,
    sign_in::{failed, params},
};

const API: &str = "https://api.github.com";
const WEB: &str = "https://github.com";

pub struct Github {
    platform: Platform,
    install: String,
    client_id: String,
    client_secret: String,
    signer: RsaSigner,
    webhook_secret: String,
    minted: Mutex<HashMap<String, (String, i64)>>,
    blobs: Mutex<HashMap<String, Arc<Vec<u8>>>>,
}

struct Repo<'a> {
    owner: &'a str,
    name: &'a str,
    path: String,
}

struct Entry {
    path: String,
    mode: String,
    sha: String,
    size: f64,
}

struct Tree {
    tree: String,
    entries: Vec<Entry>,
}

fn split(repository: &str) -> Result<Repo<'_>, Error> {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([A-Za-z0-9][A-Za-z0-9._-]*)/([A-Za-z0-9._-]+)$").expect("repository name"));
    let Some((_, [owner, name])) = RE.captures(repository).map(|m| m.extract()) else {
        return Err(Error::other(format!("{repository} is not a GitHub repository's name (owner/name).")));
    };
    Ok(Repo {
        owner,
        name,
        path: format!("/repos/{}/{}", encode(owner), encode(name)),
    })
}

fn encoded(path: &str) -> String {
    path.split('/').map(encode).collect::<Vec<_>>().join("/")
}
fn sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
fn blob_id(bytes: &[u8]) -> String {
    let mut blob = format!("blob {}\0", bytes.len()).into_bytes();
    blob.extend_from_slice(bytes);
    hex(&sha1(&blob))
}
fn as_buffer(content: &str, bytes: bool) -> Vec<u8> {
    if bytes { node_base64(content) } else { content.as_bytes().to_vec() }
}
fn installation(v: &Value) -> Option<String> {
    v.as_f64()
        .filter(|n| n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0)
        .map(js_number)
}
fn fail(answer: &Answer, what: &str) -> Error {
    let why = str(&answer.json()["message"]).map(|m| format!(": {m}")).unwrap_or_default();
    Error::other(format!("GitHub refused {what} ({}{why}).", answer.status))
}

fn limited(answer: &Answer) -> bool {
    answer.status == 429
        || answer.status == 403
            && (answer.headers.contains_key("retry-after")
                || answer.headers.get("x-ratelimit-remaining").is_some_and(|left| left == "0")
                || str(&answer.json()["message"]).is_some_and(|said| said.to_lowercase().contains("rate limit")))
}

struct KeyError(String);

pub async fn check_settings(p: Platform) -> Result<(), Error> {
    if let Some(error) = p.seams.find::<KeyError>() {
        return Err(Error::other(error.0.clone()));
    }
    Ok(())
}

pub fn provide(p: &Platform) -> Option<()> {
    let slug = setting(p, "MADOS_GITHUB_APP_SLUG")?;
    let client_id = setting(p, "MADOS_GITHUB_CLIENT_ID")?;
    let client_secret = setting(p, "MADOS_GITHUB_CLIENT_SECRET")?;
    let private_key = setting(p, "MADOS_GITHUB_PRIVATE_KEY")?.replace("\\n", "\n");
    let webhook_secret = setting(p, "MADOS_GITHUB_WEBHOOK_SECRET")?;
    let signer = match RsaSigner::from_pem(&private_key) {
        Ok(signer) => signer,
        Err(error) => {
            p.seams.put(Arc::new(KeyError(error.to_string())));
            return None;
        }
    };
    let github = Arc::new(Github {
        platform: p.clone(),
        install: format!("{WEB}/apps/{}/installations/new", encode(&slug)),
        client_id,
        client_secret,
        signer,
        webhook_secret,
        minted: Default::default(),
        blobs: Default::default(),
    });
    put_git(&p.seams, "github", github.clone());
    p.seams.put(github);
    Some(())
}

impl Github {
    pub async fn webhook(&self, req: Incoming) -> Response {
        if req.header("x-github-event").as_deref() != Some("push") {
            return Reply::default().empty(204);
        }
        let Some(signature) = req.header("x-hub-signature-256") else {
            return Reply::default().empty(401);
        };
        deliver(&self.platform, "/sites/git/events/receive", body_text(&req), &signature, Some("push"))
            .await
            .unwrap_or_else(|_| failed())
    }

    async fn call(&self, call: Call) -> Result<Answer, Error> {
        caller_for(internet_network(&self.platform.seams)?, &["api.github.com", "github.com"])(call)
            .await
            .map_err(|e| Error::other(e.to_string()))
    }

    async fn api(&self, method: Method, path: &str, auth: &str, body: Option<Value>, max: Option<usize>) -> Result<Answer, Error> {
        let mut call = Call::new(method, format!("{API}{path}"));
        call.headers = vec![
            ("authorization".into(), auth.into()),
            ("accept".into(), "application/vnd.github+json".into()),
            ("x-github-api-version".into(), "2022-11-28".into()),
            ("user-agent".into(), "sites-git-sync".into()),
        ];
        call.json = body;
        call.max_bytes = max;
        let answer = self.call(call).await?;
        if limited(&answer) {
            return Err(ToolError::new(ErrorCode::Internal, "GitHub takes no more requests from us just now. Try again in a few minutes.").into());
        }
        Ok(answer)
    }
    async fn get(&self, path: &str, auth: &str) -> Result<Answer, Error> {
        self.api(Method::Get, path, auth, None, None).await
    }
    async fn post(&self, path: &str, auth: &str, body: Value) -> Result<Answer, Error> {
        self.api(Method::Post, path, auth, Some(body), None).await
    }

    fn app_jwt(&self) -> Result<String, Error> {
        let seconds = self.platform.now().div_euclid(1000);
        let header = b64url(br#"{"alg":"RS256","typ":"JWT"}"#);
        let claims = json!({"iat": seconds-60, "exp":seconds+540, "iss":self.client_id});
        let message = format!("{header}.{}", b64url(stringify(&claims).as_bytes()));
        let signature = b64url(&self.signer.sign_sha256(message.as_bytes())?);
        Ok(format!("{message}.{signature}"))
    }

    async fn token_for(&self, credential: &str, repository: &str) -> Result<Option<String>, Error> {
        let Some(id) = credential
            .strip_prefix("installation:")
            .filter(|s| (1..=20).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
        else {
            return Ok(None);
        };
        let key = format!("{id}/{repository}");
        if let Some((token, until)) = self.minted.lock().unwrap().get(&key)
            && *until > self.platform.now()
        {
            return Ok(Some(format!("Bearer {token}")));
        }
        let auth = format!("Bearer {}", self.app_jwt()?);
        let body = json!({"repositories":[split(repository)?.name],"permissions":{"contents":"write","statuses":"write","metadata":"read"}});
        let answer = self.post(&format!("/app/installations/{id}/access_tokens"), &auth, body).await?;
        if matches!(answer.status, 404 | 403 | 422) {
            return Ok(None);
        }
        let got = answer.json();
        let Some(token) = str(&got["token"]).filter(|_| answer.status == 201) else {
            return Err(fail(&answer, "a token for the repository"));
        };
        let until = str(&got["expires_at"])
            .and_then(date_parse)
            .unwrap_or_else(|| self.platform.now() + 3_600_000)
            - 300_000;
        self.minted.lock().unwrap().insert(key, (token.into(), until));
        Ok(Some(format!("Bearer {token}")))
    }

    async fn head(&self, auth: &str, repository: &str, branch: &str) -> Result<(Option<String>, bool), Error> {
        let answer = self
            .get(&format!("{}/git/ref/heads/{}", split(repository)?.path, encoded(branch)), auth)
            .await?;
        match answer.status {
            404 => return Ok((None, false)),
            409 => return Ok((None, true)),
            _ => {}
        }
        let got = answer.json();
        let commit = str(&got["object"]["sha"])
            .filter(|_| answer.status == 200)
            .ok_or_else(|| fail(&answer, &format!("the branch {branch}")))?;
        Ok((Some(commit.into()), false))
    }

    async fn tree(&self, auth: &str, repository: &str, commit: &str) -> Result<Option<Tree>, Error> {
        let base = split(repository)?.path;
        let found = self.get(&format!("{base}/git/commits/{commit}"), auth).await?;
        if matches!(found.status, 404 | 422) {
            return Ok(None);
        }
        let body = found.json();
        let tree = str(&body["tree"]["sha"])
            .filter(|_| found.status == 200)
            .ok_or_else(|| fail(&found, &format!("the commit {}", cut(commit, 12))))?;
        let listed = self
            .api(Method::Get, &format!("{base}/git/trees/{tree}?recursive=1"), auth, None, Some(25_000_000))
            .await?;
        if listed.status != 200 {
            return Err(fail(&listed, "the files of the commit"));
        }
        let body = listed.json();
        if body["truncated"] == true {
            return Err(Error::other(format!(
                "The repository {repository} holds more files than GitHub lists at once."
            )));
        }
        let entries = body["tree"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e["type"] == "blob")
            .filter_map(|e| {
                Some(Entry {
                    path: e["path"].as_str()?.into(),
                    mode: e["mode"].as_str().unwrap_or("100644").into(),
                    sha: e["sha"].as_str()?.into(),
                    size: e["size"].as_f64().unwrap_or(0.),
                })
            })
            .collect();
        Ok(Some(Tree { tree: tree.into(), entries }))
    }

    async fn blob(&self, auth: &str, repository: &str, sha: &str) -> Result<Arc<Vec<u8>>, Error> {
        let cached = self.blobs.lock().unwrap().get(sha).cloned();
        if let Some(bytes) = cached {
            return Ok(bytes);
        }
        let answer = self
            .api(
                Method::Get,
                &format!("{}/git/blobs/{sha}", split(repository)?.path),
                auth,
                None,
                Some(12_000_000),
            )
            .await?;
        if answer.status != 200 {
            return Err(fail(&answer, &format!("a file ({})", cut(sha, 12))));
        }
        let content = str(&answer.json()["content"]).unwrap_or("").replace(is_space, "");
        let data = Arc::new(node_base64(&content));
        let mut blobs = self.blobs.lock().unwrap();
        let evicted = (blobs.len() > 2000).then(|| std::mem::take(&mut *blobs));
        blobs.insert(sha.into(), data.clone());
        drop(blobs);
        drop(evicted);
        Ok(data)
    }

    async fn person_token(&self, code: &str) -> Result<Option<String>, Error> {
        let mut call = Call::new(Method::Post, format!("{WEB}/login/oauth/access_token"));
        call.form = Some(vec![
            ("client_id".into(), self.client_id.clone()),
            ("client_secret".into(), self.client_secret.clone()),
            ("code".into(), code.into()),
        ]);
        call.headers.push(("user-agent".into(), "sites-git-sync".into()));
        let granted = self.call(call).await?;
        Ok(str(&granted.json()["access_token"]).filter(|_| granted.status == 200).map(str::to_owned))
    }
    async fn hand_back(&self, token: &str) {
        let mut call = Call::new(Method::Delete, format!("{API}/applications/{}/token", encode(&self.client_id)));
        call.json = Some(json!({"access_token":token}));
        let auth = STANDARD.encode(format!("{}:{}", self.client_id, self.client_secret));
        call.headers = vec![
            ("authorization".into(), format!("Basic {auth}")),
            ("accept".into(), "application/vnd.github+json".into()),
            ("user-agent".into(), "sites-git-sync".into()),
        ];
        let _ = self.call(call).await;
    }

    async fn link(&self, code: &str, repository: &str, create: bool) -> Result<Option<GitToken>, Error> {
        let repo = split(repository)?;
        let Some(person) = self.person_token(code).await? else {
            return Ok(None);
        };
        let auth = format!("Bearer {person}");
        let outcome = if create {
            self.make(&repo, repository, &auth).await
        } else {
            self.access(&repo, repository, &auth).await
        };
        self.hand_back(&person).await;
        outcome.map(Some)
    }

    async fn access(&self, repo: &Repo<'_>, repository: &str, auth: &str) -> Result<GitToken, Error> {
        let owner = repo.owner;
        let install = GitToken::Refused {
            refused: format!(
                "Install the GitHub App on {owner} and give it {repository} ({}), then link again.",
                self.install
            ),
        };
        let seen = self.get(&repo.path, auth).await?;
        if matches!(seen.status, 404 | 403) {
            return Ok(install);
        }
        if seen.status != 200 {
            return Err(fail(&seen, repository));
        }
        let found = seen.json();
        if found["permissions"]["push"] != true {
            return Ok(GitToken::Refused {
                refused: format!("Your GitHub account cannot push to {repository}, so it cannot link it either. Ask its owner for write access."),
            });
        }
        let installed = self
            .get(&format!("{}/installation", repo.path), &format!("Bearer {}", self.app_jwt()?))
            .await?;
        if installed.status == 404 {
            return Ok(install);
        }
        let id = installation(&installed.json()["id"])
            .filter(|_| installed.status == 200)
            .ok_or_else(|| fail(&installed, &format!("the App's installation on {owner}")))?;
        let spelled = str(&found["full_name"])
            .filter(|name| name.eq_ignore_ascii_case(repository))
            .unwrap_or(repository);
        Ok(GitToken::Token {
            token: format!("installation:{id}"),
            repository: Some(spelled.into()),
        })
    }

    async fn make(&self, repo: &Repo<'_>, repository: &str, auth: &str) -> Result<GitToken, Error> {
        let owner = repo.owner;
        let mut id = None;
        for page in 1..=10 {
            let listed = self.get(&format!("/user/installations?per_page=100&page={page}"), auth).await?;
            if listed.status != 200 {
                return Err(fail(&listed, "the installations you reach"));
            }
            let body = listed.json();
            let Some(installs) = body["installations"].as_array() else {
                break;
            };
            id = installs
                .iter()
                .find(|i| str(&i["account"]["login"]).is_some_and(|s| s.eq_ignore_ascii_case(owner)))
                .and_then(|i| installation(&i["id"]));
            if id.is_some() || installs.len() < 100 {
                break;
            }
        }
        let Some(id) = id else {
            return Ok(GitToken::Refused {
                refused: format!("Install the GitHub App on {owner} ({}), then make the repository again.", self.install),
            });
        };
        let me = self.get("/user", auth).await?;
        let path = if str(&me.json()["login"]).is_some_and(|s| s.eq_ignore_ascii_case(owner)) {
            "/user/repos".into()
        } else {
            format!("/orgs/{}/repos", encode(owner))
        };
        let made = self
            .post(
                &path,
                auth,
                json!({"name":repo.name,"private":true,"auto_init":false,"description":"A website, kept in step with the Site it was made for."}),
            )
            .await?;
        match made.status {
            422 => {
                return Ok(GitToken::Refused {
                    refused: format!("{repository} already exists on GitHub. Link it instead of making it."),
                });
            }
            403 | 404 => {
                return Ok(GitToken::Refused {
                    refused: format!("Your GitHub account cannot make repositories in {owner}. Ask its owner, or make it there and link it."),
                });
            }
            201 => {}
            _ => return Err(fail(&made, &format!("the new repository {repository}"))),
        }
        let body = made.json();
        let spelled = str(&body["full_name"]).unwrap_or(repository);
        let reached = self
            .get(&format!("{}/installation", split(spelled)?.path), &format!("Bearer {}", self.app_jwt()?))
            .await?;
        if reached.status == 404
            && let Some(number) = body["id"].as_f64()
        {
            let added = self
                .api(
                    Method::Put,
                    &format!("/user/installations/{id}/repositories/{}", js_number(number)),
                    auth,
                    None,
                    None,
                )
                .await?;
            if added.status != 204 {
                return Err(fail(&added, &format!("{spelled} to the App's installation")));
            }
        } else if reached.status != 200 {
            return Err(fail(&reached, &format!("the App's installation on {owner}")));
        }
        Ok(GitToken::Token {
            token: format!("installation:{id}"),
            repository: Some(spelled.into()),
        })
    }
}

#[async_trait]
impl GitProvider for Github {
    fn install_url(&self) -> Option<String> {
        Some(self.install.clone())
    }
    fn signing_secret(&self) -> Option<String> {
        Some(self.webhook_secret.clone())
    }
    async fn approval_url(&self, state: &str, redirect_uri: &str, _: &str) -> Option<Result<String, Error>> {
        let query = params(&[("client_id", &self.client_id), ("redirect_uri", redirect_uri), ("state", state)]);
        Some(Ok(format!("{WEB}/login/oauth/authorize?{query}")))
    }
    async fn exchange(&self, code: &str, repository: &str) -> Result<Option<GitToken>, Error> {
        self.link(code, repository, false).await
    }
    async fn create(&self, code: &str, repository: &str) -> Option<Result<Option<GitToken>, Error>> {
        Some(self.link(code, repository, true).await)
    }
    async fn read(
        &self,
        token: &str,
        repository: &str,
        reference: &str,
        shape: &dyn RepositoryShape,
        known: Option<&BTreeMap<String, String>>,
    ) -> Result<GitRead, Error> {
        self.read_ordered(token, repository, reference, shape, known).await.map(Into::into)
    }
    async fn read_ordered(
        &self,
        token: &str,
        repository: &str,
        reference: &str,
        shape: &dyn RepositoryShape,
        known: Option<&BTreeMap<String, String>>,
    ) -> Result<OrderedGitRead, Error> {
        let Some(auth) = self.token_for(token, repository).await? else {
            return Ok(OrderedGitRead::Revoked { revoked: true });
        };
        let head = if sha(reference) {
            Some(reference.into())
        } else {
            self.head(&auth, repository, reference).await?.0
        };
        let empty = OrderedGitRead::Files(OrderedRepositoryFiles { commit: None, files: vec![] });
        let Some(commit) = head else {
            return Ok(empty);
        };
        let Some(tree) = self.tree(&auth, repository, &commit).await? else {
            return Ok(empty);
        };
        let held: Vec<_> = tree.entries.into_iter().filter(|e| shape.holds(&e.path)).collect();
        let size: f64 = held.iter().map(|e| e.size).sum();
        if held.len() > 500 || size > 20_000_000. {
            return Err(Error::other(format!(
                "The branch holds {} files of the project's kinds ({} MB): a project holds at most 500 files and 20 MB.",
                held.len(),
                js_number((size / 1_000_000.).round())
            )));
        }
        let auth = &auth;
        let files: serde_json::Map<String, Value> = stream::iter(held)
            .map(|e| async move {
                let bytes = shape.bytes(&e.path);
                if let Some(have) = known.and_then(|k| k.get(&e.path))
                    && blob_id(&as_buffer(have, bytes)) == e.sha
                {
                    return Ok::<_, Error>((e.path, json!(have)));
                }
                let content = self.blob(auth, repository, &e.sha).await?;
                let text = if bytes {
                    STANDARD.encode(content.as_slice())
                } else {
                    String::from_utf8_lossy(&content).into_owned()
                };
                Ok((e.path, Value::String(text)))
            })
            .buffered(8)
            .try_collect()
            .await?;
        let ordered = js_keys(&files)
            .into_iter()
            .map(|k| (k.clone(), files[k].as_str().unwrap_or("").to_owned()))
            .collect();
        Ok(OrderedGitRead::Files(OrderedRepositoryFiles {
            commit: Some(commit),
            files: ordered,
        }))
    }

    async fn write(&self, ask: GitWriteAsk<'_>, shape: &dyn RepositoryShape) -> Result<GitWrite, Error> {
        let files = ask.files.iter().map(|(path, content)| (path.as_str(), content.as_str())).collect();
        self.write_files(ask.token, ask.repository, ask.branch, files, ask.message, ask.parent, shape)
            .await
    }

    async fn write_ordered(&self, ask: OrderedGitWriteAsk<'_>, shape: &dyn RepositoryShape) -> Result<GitWrite, Error> {
        let files = ask.files.iter().map(|(path, content)| (path.as_str(), content.as_str())).collect();
        self.write_files(ask.token, ask.repository, ask.branch, files, ask.message, ask.parent, shape)
            .await
    }

    async fn report(&self, token: &str, repository: &str, commit: &str, outcome: &CheckOutcome) -> Option<Result<(), Error>> {
        Some(
            async {
                let Some(auth) = self.token_for(token, repository).await? else {
                    return Ok(());
                };
                if !sha(commit) {
                    return Ok(());
                }
                let mut data = json!({"state":outcome.state,"description":cut(&outcome.description,140),"context":"Site preview"});
                if let Some(url) = outcome.url.as_ref().filter(|s| !s.is_empty()) {
                    data["target_url"] = json!(url);
                }
                let answer = self.post(&format!("{}/statuses/{commit}", split(repository)?.path), &auth, data).await?;
                if answer.status != 201 {
                    return Err(fail(&answer, "the commit status"));
                }
                Ok(())
            }
            .await,
        )
    }
}

impl Github {
    async fn write_files(
        &self,
        token: &str,
        repository: &str,
        branch: &str,
        files: IndexMap<&str, &str>,
        message: &str,
        parent: Option<&str>,
        shape: &dyn RepositoryShape,
    ) -> Result<GitWrite, Error> {
        let Some(auth) = self.token_for(token, repository).await? else {
            return Ok(GitWrite::Revoked { revoked: true });
        };
        let base = split(repository)?.path;
        let (mut start, empty) = self.head(&auth, repository, branch).await?;
        if start.as_deref() != parent {
            return Ok(GitWrite::Moved { moved: true });
        }
        if empty {
            let Some(&first) = files.keys().min_by(|a, b| js_cmp(a, b)) else {
                return Err(Error::other("There is nothing to write to an empty repository."));
            };
            let content = STANDARD.encode(as_buffer(files[first], shape.bytes(first)));
            let made = self
                .api(
                    Method::Put,
                    &format!("{base}/contents/{}", encoded(first)),
                    &auth,
                    Some(json!({"message":message,"content":content,"branch":branch})),
                    None,
                )
                .await?;
            if matches!(made.status, 409 | 422) {
                return Ok(GitWrite::Moved { moved: true });
            }
            let data = made.json();
            start = Some(
                str(&data["commit"]["sha"])
                    .filter(|_| made.status == 201)
                    .ok_or_else(|| fail(&made, &format!("the first file of {repository}")))?
                    .to_owned(),
            );
        }
        let mut before = IndexMap::new();
        let mut tree = json!({});
        if let Some(id) = &start {
            let Some(current) = self.tree(&auth, repository, id).await? else {
                return Ok(GitWrite::Moved { moved: true });
            };
            tree["base_tree"] = json!(current.tree);
            for entry in current.entries {
                before.insert(entry.path.clone(), entry);
            }
        }
        let before = &before;
        let base = &base;
        let auth = &auth;
        let files = &files;
        let changes: Vec<Option<Value>> = stream::iter(0..files.len())
            .map(|index| async move {
                let (&path, &content) = files.get_index(index).expect("file index");
                let bytes = shape.bytes(path);
                let buffer = as_buffer(content, bytes);
                let old = before.get(path);
                if old.is_some_and(|e| e.sha == blob_id(&buffer)) {
                    return Ok::<_, Error>(None);
                }
                let mode = old.map(|e| e.mode.as_str()).unwrap_or("100644");
                let mut entry = json!({"path":path,"mode":mode,"type":"blob"});
                if !bytes {
                    entry["content"] = json!(content);
                } else {
                    let made = self
                        .post(
                            &format!("{base}/git/blobs"),
                            auth,
                            json!({"content":STANDARD.encode(buffer),"encoding":"base64"}),
                        )
                        .await?;
                    let got = made.json();
                    let sha = str(&got["sha"])
                        .filter(|_| made.status == 201)
                        .ok_or_else(|| fail(&made, &format!("the file {path}")))?;
                    entry["sha"] = json!(sha);
                }
                Ok(Some(entry))
            })
            .buffered(8)
            .try_collect()
            .await?;
        let mut entries: Vec<_> = changes.into_iter().flatten().collect();
        for e in before.values() {
            if shape.holds(&e.path) && !files.contains_key(e.path.as_str()) {
                entries.push(json!({"path":e.path,"mode":e.mode,"type":"blob","sha":null}));
            }
        }
        if entries.is_empty()
            && let Some(commit) = start
        {
            return Ok(GitWrite::Commit { commit });
        }
        tree["tree"] = Value::Array(entries);
        let made = self.post(&format!("{base}/git/trees"), auth, tree).await?;
        if made.status != 201 {
            return Err(fail(&made, "the new files"));
        }
        let mut data = json!({"message":message});
        if let Some(id) = str(&made.json()["sha"]) {
            data["tree"] = json!(id);
        }
        data["parents"] = json!(start.iter().collect::<Vec<_>>());
        let commit = self.post(&format!("{base}/git/commits"), auth, data).await?;
        let body = commit.json();
        let sha = str(&body["sha"])
            .filter(|_| commit.status == 201)
            .ok_or_else(|| fail(&commit, "the commit"))?;
        let moved = if start.is_none() {
            self.post(&format!("{base}/git/refs"), auth, json!({"ref":format!("refs/heads/{branch}"),"sha":sha}))
                .await?
        } else {
            self.api(
                Method::Patch,
                &format!("{base}/git/refs/heads/{}", encoded(branch)),
                auth,
                Some(json!({"sha":sha,"force":false})),
                None,
            )
            .await?
        };
        if moved.status == 422 {
            return Ok(GitWrite::Moved { moved: true });
        }
        if !matches!(moved.status, 200 | 201) {
            return Err(fail(&moved, &format!("the branch {branch}")));
        }
        Ok(GitWrite::Commit { commit: sha.into() })
    }
}
