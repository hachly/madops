// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use madops_base::error::Error;
use madops_base::json::JsonObject;
use madops_base::seams::code_runtime::{CallTool, CallToolError, CodeRun, CodeRuntime, NO_HOSTS, SomeCodeLimits, deno_executable};
use madops_base::seams::declared::sites::{BuildFailure, BuildJob, BuildResult, BuiltFile, DrawError, RenderFacts, SiteDrawing, Unpacked, WebPage};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::oneshot;

pub const ENTRY: &str = "packages/modules/sites/src/drawing-main.ts";

#[derive(Clone, Debug, Deserialize)]
pub struct Thrown {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub class: Option<String>,
    #[serde(default)]
    pub message: String,
    #[serde(flatten)]
    pub fields: Map<String, Value>,
}

impl Thrown {
    pub fn error(message: impl Into<String>) -> Self {
        Self { name: "Error".into(), class: None, message: message.into(), fields: Map::new() }
    }

    pub fn is(&self, name: &str) -> bool {
        self.name == name || self.class.as_deref() == Some(name)
    }
}

#[async_trait]
pub trait Transport: Send + Sync {
    async fn call(&self, method: &str, args: Vec<Value>, runner: Option<Arc<dyn CodeRuntime>>) -> Result<Value, Thrown>;
}

pub struct Renderer {
    transport: Arc<dyn Transport>,
    facts: tokio::sync::OnceCell<RenderFacts>,
}

pub fn failed(thrown: Thrown) -> Error {
    Error::other(thrown.message)
}

fn build_failure(thrown: Thrown) -> DrawError {
    if thrown.is("BuildFailure") {
        let component = thrown.fields.get("component").and_then(Value::as_str).map(str::to_owned);
        let before = thrown.fields.get("before").and_then(Value::as_bool).unwrap_or(false);
        return DrawError::Build(BuildFailure { message: thrown.message, component, before });
    }
    DrawError::Other(failed(thrown))
}

fn bytes_of(value: &Value) -> Vec<u8> {
    value.as_str().and_then(|text| STANDARD.decode(text).ok()).unwrap_or_default()
}

fn pairs(value: Option<&Value>) -> Vec<(String, String)> {
    value.and_then(Value::as_object).map(|map| map.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_owned())).collect()).unwrap_or_default()
}

pub async fn run_code(runtime: &dyn CodeRuntime, ask: &Value) -> Result<Value, Error> {
    let call_tool: CallTool = Arc::new(|_, _, _| Box::pin(async { Err(CallToolError::Failed(Error::other("A build calls no tools."))) }));
    let limits: Option<SomeCodeLimits> = match ask.get("limits") {
        Some(Value::Null) | None => None,
        Some(given) => Some(serde_json::from_value(given.clone()).map_err(|e| Error::other(format!("codeRun: the limits do not read: {e}")))?),
    };
    let result = runtime
        .run(CodeRun {
            tenant: ask.get("tenant").and_then(Value::as_str).unwrap_or("").to_owned(),
            source: ask.get("source").and_then(Value::as_str).unwrap_or("").to_owned(),
            inputs: ask.get("inputs").and_then(Value::as_object).cloned().unwrap_or_default(),
            shared_inputs: None,
            node_threads: None,
            secrets: Default::default(),
            reach: NO_HOSTS,
            call_tool,
            limits,
        })
        .await?;
    serde_json::to_value(result).map_err(|e| Error::other(format!("codeRun: {e}")))
}

impl Renderer {
    pub fn new(transport: Arc<dyn Transport>) -> Self {
        Self { transport, facts: tokio::sync::OnceCell::new() }
    }

    pub async fn value(&self, method: &str, args: Vec<Value>) -> Result<Value, Error> {
        self.transport.call(method, args, None).await.map_err(failed)
    }
}

#[async_trait]
impl SiteDrawing for Renderer {
    async fn build_site(&self, code_runtime: Arc<dyn CodeRuntime>, job: BuildJob) -> Result<BuildResult, DrawError> {
        let components: Vec<Value> = job.components.iter().map(|(name, info)| json!([name, info])).collect();
        let given = json!({ "tenant": job.tenant, "files": job.files, "components": components, "used": job.used, "inputs": job.inputs });
        let built = self.transport.call("buildSite", vec![given], Some(code_runtime)).await.map_err(build_failure)?;
        let mut files: Vec<(String, BuiltFile)> = Vec::new();
        for (path, file) in built.get("files").and_then(Value::as_object).into_iter().flatten() {
            let file: BuiltFile = serde_json::from_value(file.clone()).map_err(|e| DrawError::Other(Error::other(format!("buildSite: the site renderer answered in another shape: {e}"))))?;
            files.push((path.clone(), file));
        }
        let metered_ms = built.get("meteredMs").and_then(Value::as_f64).unwrap_or(0.0) as i64;
        Ok(BuildResult { files, metered_ms })
    }

    async fn editor_components(&self, files: JsonObject, names: Vec<String>) -> Result<String, DrawError> {
        let built = self.transport.call("editorComponents", vec![Value::Object(files), json!(names)], None).await.map_err(build_failure)?;
        Ok(built.as_str().unwrap_or("").to_owned())
    }

    async fn browser_file(&self, name: &str) -> Result<Vec<u8>, Error> {
        Ok(bytes_of(&self.value("browserFile", vec![json!(name)]).await?))
    }

    async fn unpack_archives(&self, archives: Vec<(String, Vec<u8>)>) -> Result<Unpacked, Error> {
        let given: Vec<Value> = archives.iter().map(|(path, bytes)| json!({ "path": path, "bytes": STANDARD.encode(bytes) })).collect();
        let out = self.value("unpackArchives", vec![Value::Array(given)]).await?;
        let files = out.get("files").and_then(Value::as_array).map(|items| items.iter().map(|pair| (pair.get(0).and_then(Value::as_str).unwrap_or("").to_owned(), bytes_of(pair.get(1).unwrap_or(&Value::Null)))).collect()).unwrap_or_default();
        let problems = out.get("problems").and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
        Ok(Unpacked { files, problems })
    }

    async fn look_problem(&self, value: &Value) -> Result<Option<String>, Error> {
        Ok(self.value("lookProblem", vec![value.clone()]).await?.as_str().map(str::to_owned))
    }

    async fn file_for(&self, path: &str) -> Result<String, Error> {
        Ok(self.value("fileFor", vec![json!(path)]).await?.as_str().unwrap_or("").to_owned())
    }

    async fn facts(&self) -> Result<RenderFacts, Error> {
        self.facts
            .get_or_try_init(|| async {
                let out = self.value("facts", vec![]).await?;
                Ok::<RenderFacts, Error>(RenderFacts {
                    icons: pairs(out.get("icons")),
                    tones: out.get("tones").and_then(Value::as_array).map(|t| t.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default(),
                    webinar_part: out.get("webinarPart").and_then(Value::as_str).unwrap_or("").to_owned(),
                    library_scripts: pairs(out.get("libraryScripts")),
                })
            })
            .await
            .cloned()
    }

    async fn render_web_page(&self, page: &WebPage) -> Result<String, Error> {
        let page = serde_json::to_value(page).map_err(|e| Error::other(format!("renderWebPage: {e}")))?;
        Ok(self.value("renderWebPage", vec![page]).await?.as_str().unwrap_or("").to_owned())
    }
}

#[cfg(feature = "harness")]
pub struct Bridged {
    pub bridge: Arc<dyn madops_base::harness::HarnessBridge>,
}

#[cfg(feature = "harness")]
#[async_trait]
impl Transport for Bridged {
    async fn call(&self, method: &str, args: Vec<Value>, _runner: Option<Arc<dyn CodeRuntime>>) -> Result<Value, Thrown> {
        madops_base::seams::networks::bridge::call(self.bridge.as_ref(), &format!("render/sites/{method}"), args)
            .await
            .map_err(|thrown| Thrown { name: thrown.name, class: thrown.class, message: thrown.message, fields: thrown.fields })
    }
}

type Waiting = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, Thrown>>>>>;
type Runners = Arc<Mutex<HashMap<u64, Arc<dyn CodeRuntime>>>>;
type Input = Arc<tokio::sync::Mutex<ChildStdin>>;

struct Running {
    child: Child,
    input: Input,
    waiting: Waiting,
}

pub struct DenoChild {
    root: Option<PathBuf>,
    next: AtomicU64,
    runners: Runners,
    running: tokio::sync::Mutex<Option<Running>>,
}

fn held<T>(lock: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn send(input: &Input, message: &Value) -> std::io::Result<()> {
    let mut stdin = input.lock().await;
    stdin.write_all(format!("{message}\n").as_bytes()).await?;
    stdin.flush().await
}

impl DenoChild {
    pub fn new() -> Self {
        Self { root: repository_root(), next: AtomicU64::new(1), runners: Arc::new(Mutex::new(HashMap::new())), running: tokio::sync::Mutex::new(None) }
    }

    fn start(&self) -> Result<Running, Thrown> {
        let Some(root) = &self.root else { return Err(Thrown::error(format!("The site renderer is not on this machine: no folder above the server holds {ENTRY}."))) };
        let modules = root.join("packages/modules/sites/node_modules");
        let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
        let platform = if cfg!(target_os = "macos") { format!("darwin-{arch}") } else { format!("linux-{arch}-gnu") };
        let binding = modules.join(format!("rolldown/../@rolldown/binding-{platform}/rolldown-binding.{platform}.node"))
            .canonicalize().map_err(|e| Thrown::error(format!("The site renderer cannot find Rolldown: {e}")))?;
        let puck = modules.join("@puckeditor/core/dist/no-external.css")
            .canonicalize().map_err(|e| Thrown::error(format!("The site renderer cannot find the editor CSS: {e}")))?;
        let mut command = tokio::process::Command::new(deno_executable(&root.join("packages/platform/code-runtime")));
        command.env_clear().envs([("DENO_DIR", "/dev/null"), ("DENO_NO_UPDATE_CHECK", "1"), ("MADOS_NATIVE", "off")])
            .env("NAPI_RS_NATIVE_LIBRARY_PATH", &binding);
        for key in ["NODE_ENV", "MADOS_NEUTRAL_DOMAIN", "MADOS_APP_HOSTS", "MADOS_SIGNUP_HOSTS"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        let mut child = command.args([
                "run", "--no-prompt", "--no-config", "--no-lock", "--node-modules-dir=manual", "--no-remote", "--cached-only",
                "--import-map=packages/modules/sites/drawing-imports.json",
                "--deny-net", "--deny-import", "--deny-run", "--deny-write", "--deny-sys",
                "--ignore-env", "--allow-env=NODE_ENV,MADOS_NEUTRAL_DOMAIN,MADOS_APP_HOSTS,MADOS_SIGNUP_HOSTS,MADOS_NATIVE,NAPI_RS_NATIVE_LIBRARY_PATH",
                // The unused engine watchdog probes procfs at import time.
                "--ignore-read=/proc/self/stat",
            ])
            .arg(format!("--allow-read=packages/modules/sites/node_modules/tailwindcss,packages/modules/sites/node_modules/tw-animate-css/dist,{}", puck.display()))
            .arg(format!("--allow-ffi={}", binding.display()))
            .arg(root.join(ENTRY))
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| Thrown::error(format!("The site renderer did not start: {e}")))?;
        let stdin = child.stdin.take().ok_or_else(|| Thrown::error("The site renderer has no input."))?;
        let stdout = child.stdout.take().ok_or_else(|| Thrown::error("The site renderer has no output."))?;
        let input: Input = Arc::new(tokio::sync::Mutex::new(stdin));
        let waiting: Waiting = Arc::new(Mutex::new(HashMap::new()));
        let (reading, runners, replies) = (waiting.clone(), self.runners.clone(), input.clone());
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(Value::Object(mut message)) = serde_json::from_str::<Value>(&line) else { continue };
                if let Some(call) = message.get("call").and_then(Value::as_u64) {
                    let runner = message.get("parent").and_then(Value::as_u64).and_then(|parent| held(&runners).get(&parent).cloned());
                    let ask = message.get("args").and_then(|args| args.get(0)).cloned().unwrap_or(Value::Null);
                    let replies = replies.clone();
                    tokio::spawn(async move {
                        let answer = match runner {
                            Some(runner) => run_code(runner.as_ref(), &ask).await,
                            None => Err(Error::other("No code runtime was given for this build.")),
                        };
                        let reply = match answer {
                            Ok(value) => json!({ "reply": call, "value": value }),
                            Err(error) => json!({ "reply": call, "thrown": { "message": error.to_string() } }),
                        };
                        let _ = send(&replies, &reply).await;
                    });
                    continue;
                }
                let Some(id) = message.get("id").and_then(Value::as_u64) else { continue };
                let reply = match message.shift_remove("thrown") {
                    Some(thrown) => Err(serde_json::from_value(thrown).unwrap_or_else(|e| Thrown::error(format!("The site renderer threw in another shape: {e}")))),
                    None => Ok(message.shift_remove("value").map(madops_base::json::normalize_numbers).unwrap_or(Value::Null)),
                };
                if let Some(sender) = held(&reading).remove(&id) {
                    let _ = sender.send(reply);
                }
            }
            let left: Vec<_> = held(&reading).drain().collect();
            for (_, sender) in left {
                let _ = sender.send(Err(Thrown::error("The site renderer stopped before it answered.")));
            }
        });
        Ok(Running { child, input, waiting })
    }

    pub async fn stop(&self) {
        if let Some(mut running) = self.running.lock().await.take() {
            let _ = running.child.kill().await;
        }
    }
}

impl Default for DenoChild {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn repository_root() -> Option<PathBuf> {
    let mut starts: Vec<PathBuf> = Vec::new();
    if let Ok(dir) = std::env::current_dir() {
        starts.push(dir);
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(PathBuf::from)) {
        starts.push(dir);
    }
    for start in starts {
        let mut at = Some(start.as_path());
        while let Some(dir) = at {
            if dir.join(ENTRY).is_file() {
                return Some(dir.to_path_buf());
            }
            at = dir.parent();
        }
    }
    None
}

#[async_trait]
impl Transport for DenoChild {
    async fn call(&self, method: &str, args: Vec<Value>, runner: Option<Arc<dyn CodeRuntime>>) -> Result<Value, Thrown> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let message = json!({ "id": id, "method": method, "args": args });
        let (sender, answer) = oneshot::channel();
        {
            let mut running = self.running.lock().await;
            let exited = match running.as_mut() {
                Some(child) => child.child.try_wait().map(|status| status.is_some()).unwrap_or(true),
                None => true,
            };
            if exited {
                *running = Some(self.start()?);
            }
            let Some(child) = running.as_mut() else { return Err(Thrown::error("The site renderer did not start.")) };
            held(&child.waiting).insert(id, sender);
            if let Some(runner) = runner {
                held(&self.runners).insert(id, runner);
            }
            if let Err(error) = send(&child.input, &message).await {
                held(&child.waiting).remove(&id);
                held(&self.runners).remove(&id);
                *running = None;
                return Err(Thrown::error(format!("The site renderer did not take the request: {error}")));
            }
        }
        let answered = answer.await.unwrap_or_else(|_| Err(Thrown::error("The site renderer stopped before it answered.")));
        held(&self.runners).remove(&id);
        answered
    }
}
