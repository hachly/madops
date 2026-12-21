// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures::stream::{FuturesUnordered, StreamExt};
use madops_base::error::Error;
use madops_base::front::migrate::workspace_root;
use madops_base::json::{normalize_numbers, stringify};
use madops_base::seams::code_runtime::{CodeLimits, CodeRun, CodeRunResult, Network, Reach, deno_executable};
use madops_base::shared::js::{json_string, len16};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStderr, Command};
use tokio::sync::{Mutex, watch};
use tokio::time::{MissedTickBehavior, interval, sleep, sleep_until};

use crate::report::{Mask, Report, limits};
use crate::requests::{Fetches, Input, Tools};

pub type Shared = BTreeMap<String, Vec<u8>>;

#[cfg(all(feature = "harness", target_os = "linux"))]
mod harness;

fn command(package: &Path, limits: &CodeLimits) -> Command {
    let mut command = Command::new("/bin/bash");
    command
        .args([
            "-c",
            r#"ulimit -f 0 && ulimit -c 0 && trap "" XFSZ && exec -a deno "$0" "$@""#,
        ])
        .arg(deno_executable(package))
        .args([
            "run",
            "--quiet",
            "--no-prompt",
            "--no-config",
            "--no-lock",
            "--no-npm",
            "--no-remote",
            "--deny-net",
            "--deny-read",
            "--deny-write",
            "--deny-run",
            "--deny-env",
            "--deny-ffi",
            "--deny-sys",
            "--deny-import",
        ])
        .arg(format!(
            "--v8-flags=--max-old-space-size={}",
            limits.heap_mb
        ))
        .arg(package.join("sandbox/runner.js"))
        .current_dir("/")
        .env_clear()
        .envs([
            ("DENO_DIR", "/dev/null"),
            ("NO_COLOR", "1"),
            ("DENO_NO_UPDATE_CHECK", "1"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

fn inherited(name: &str) -> bool {
    matches!(
        name,
        "constructor"
            | "__defineGetter__"
            | "__defineSetter__"
            | "hasOwnProperty"
            | "__lookupGetter__"
            | "__lookupSetter__"
            | "isPrototypeOf"
            | "propertyIsEnumerable"
            | "toString"
            | "valueOf"
            | "__proto__"
            | "toLocaleString"
    )
}

async fn write_start(stdin: &Input, start: Value, shared: Option<&Shared>) -> std::io::Result<()> {
    let mut line = stringify(&start);
    line.truncate(line.len() - 2);
    let mut input = stdin.lock().await;
    input.write_all(line.as_bytes()).await?;
    let mut comma = !line.ends_with('{');
    for (name, bytes) in shared.into_iter().flatten() {
        if start["inputs"].get(name).is_some() || inherited(name) {
            continue;
        }
        if comma {
            input.write_all(b",").await?;
        }
        input.write_all(json_string(name).as_bytes()).await?;
        input.write_all(b":").await?;
        input.write_all(bytes).await?;
        comma = true;
    }
    input.write_all(b"}}\n").await
}

async fn read_errors(mut stderr: ChildStderr) -> String {
    let mut bytes = [0; 8192];
    let mut text = String::new();
    while let Ok(n) = stderr.read(&mut bytes).await {
        if n == 0 {
            break;
        }
        if len16(&text) < 8192 {
            text.push_str(&String::from_utf8_lossy(&bytes[..n]));
        }
    }
    text
}

struct Frames {
    marker: String,
    pending: Vec<u8>,
    unframed: usize,
}

impl Frames {
    fn read(
        &mut self,
        chunk: &[u8],
        limits: &CodeLimits,
        report: &mut Report,
        pid: Option<u32>,
    ) -> Vec<Value> {
        let mut requests = Vec::new();
        for part in chunk.split_inclusive(|c| *c == b'\n') {
            let Some(bytes) = part.strip_suffix(b"\n") else {
                self.pending.extend_from_slice(part);
                break;
            };
            self.pending.extend_from_slice(bytes);
            let line = String::from_utf8_lossy(&self.pending);
            let (before, frame) = line
                .split_once(&self.marker)
                .map_or((line.as_ref(), None), |(head, body)| (head, Some(body)));
            self.unframed += len16(before);
            if let Some(message) = frame.and_then(|body| serde_json::from_str::<Value>(body).ok()) {
                let kind = message["t"].as_str();
                match kind {
                    Some("cpu" | "end") => {
                        if let Some(cpu) = message["cpuMs"].as_f64() {
                            report.last_cpu = report.last_cpu.max(cpu);
                        }
                        report.sample(pid);
                        if kind == Some("end") {
                            report.end = Some(message);
                        }
                    }
                    Some("fetch" | "call") if message["id"].is_number() => {
                        requests.push(normalize_numbers(message))
                    }
                    _ => {}
                }
            }
            self.pending.clear();
        }
        let max = (limits.output_bytes * 8 + limits.print_bytes * 4) as usize;
        if self.unframed > limits.print_bytes as usize * 16
            || (self.pending.len() > max && len16(&String::from_utf8_lossy(&self.pending)) > max)
        {
            report.overflow = true;
        }
        requests
    }
}

pub async fn run_once(
    run: CodeRun,
    shared: Option<&Shared>,
    network: Arc<dyn Network>,
    script: bool,
    mut closed: watch::Receiver<bool>,
) -> Result<CodeRunResult, Error> {
    let limits = limits(run.limits.as_ref());
    let mask = Arc::new(Mask::new(&run.secrets));
    let nonce = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 24]>());
    let mut frames = Frames {
        marker: format!("{nonce} "),
        pending: Vec::new(),
        unframed: 0,
    };
    let (stopped, signal) = watch::channel(false);
    let reach = Reach {
        network,
        allow_hosts: run.reach.hosts().iter().cloned().collect(),
        blocked: Vec::new(),
        max_response_bytes: limits.response_bytes as usize,
        timeout_ms: None,
        stopped: Some(signal),
    };
    let fetches = Fetches::new(reach, limits, mask.clone());
    let mut tools = Tools {
        pending: Vec::new(),
        calls: FuturesUnordered::new(),
        count: 0,
        script,
        call_tool: run.call_tool,
    };
    let package = workspace_root()?.join("packages/platform/code-runtime");
    let mut report = Report::default();
    let started = Instant::now();
    #[cfg(all(feature = "harness", target_os = "linux"))]
    let child = harness::spawn(command(&package, &limits)).await;
    #[cfg(not(all(feature = "harness", target_os = "linux")))]
    let child = command(&package, &limits).spawn();
    let Ok(mut child) = child else {
        return Ok(report.finish(
            &limits,
            &mask,
            None,
            "",
            started.elapsed().as_secs_f64() * 1000.0,
        ));
    };
    let stdin = Arc::new(Mutex::new(child.stdin.take().expect("piped stdin")));
    let mut stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let mut start =
        json!({ "nonce": nonce, "source": run.source, "secrets": run.secrets, "limits": limits });
    if run.node_threads == Some(false) {
        start["nodeThreads"] = Value::Bool(false);
    }
    start["inputs"] = Value::Object(run.inputs);
    let mut sampling = interval(Duration::from_millis(limits.poll_ms.max(1)));
    sampling.set_missed_tick_behavior(MissedTickBehavior::Skip);
    sampling.tick().await;
    let backstop = sleep(Duration::from_millis(limits.time_ms + 2000));
    tokio::pin!(backstop);
    let drive = async {
        let mut fetching = FuturesUnordered::new();
        let mut held = 0;
        let mut buf = vec![0; 65_536];
        let mut output_open = true;
        let mut exit = None;
        let mut killed = false;
        let mut flush = tokio::time::Instant::now();
        let mut batch_bytes = 0;
        while output_open || exit.is_none() {
            let mut kill = false;
            tokio::select! {
                biased;
                _ = closed.changed(), if !killed => kill = true,
                _ = &mut backstop, if !killed => kill = true,
                _ = sampling.tick() => report.sample(child.id()),
                Some(stop) = tools.calls.next(), if !tools.calls.is_empty() => {
                    if stop {
                        stopped.send_replace(true);
                        tools.pending.clear();
                        kill = true;
                    }
                }
                Some(release) = fetching.next(), if !fetching.is_empty() => {
                    if release {
                        held -= 1;
                    }
                }
                status = child.wait(), if exit.is_none() => exit = Some(status.ok()),
                n = stdout.read(&mut buf), if output_open => {
                    let n = n.unwrap_or(0);
                    output_open = n > 0;
                    let before = tools.pending.len();
                    for frame in frames.read(&buf[..n], &limits, &mut report, child.id()) {
                        if frame["t"] == "fetch" {
                            let refusal = fetches.check(&frame, held);
                            if refusal.is_none() {
                                held += 1;
                            }
                            fetching.push(fetches.answer(&stdin, frame, refusal));
                        } else if !*stopped.borrow() {
                            tools.pending.push(frame);
                        }
                    }
                    if !tools.pending.is_empty() {
                        batch_bytes += n;
                        if !script || !output_open || report.end.is_some() || batch_bytes >= buf.len() {
                            tools.dispatch(&stdin, &mask, &stopped);
                            batch_bytes = 0;
                        } else if tools.pending.len() > before {
                            let quiet_ms = if tools.pending.len() == 1 { 4 } else { limits.poll_ms };
                            flush = tokio::time::Instant::now() + Duration::from_millis(quiet_ms);
                        }
                    }
                    kill = report.overflow;
                }
                _ = sleep_until(flush), if !tools.pending.is_empty() => {
                    tools.dispatch(&stdin, &mask, &stopped);
                    batch_bytes = 0;
                }
            }
            if kill && !killed {
                killed = true;
                let _ = child.start_kill();
            }
        }
        stopped.send_replace(true);
        exit.flatten()
    };
    let (_, exit, stderr) = tokio::join!(
        write_start(&stdin, start, shared.or(run.shared_inputs.as_ref())),
        drive,
        read_errors(stderr)
    );
    while tools.calls.next().await.is_some() {}
    report.refused = fetches.refusals();
    let wall_ms = started.elapsed().as_secs_f64() * 1000.0;
    Ok(report.finish(&limits, &mask, exit, &stderr, wall_ms))
}
