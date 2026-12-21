// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::process::ExitStatus;

use madops_base::json::{js_number, normalize_numbers, stringify};
use madops_base::seams::code_runtime::{
    CodeLimit, CodeLimits, CodeRefusal, CodeRunResult, DEFAULT_LIMITS, SomeCodeLimits,
};
use madops_base::shared::js::{json_string, len16, slice};
use madops_base::url::Url;
use madops_base::z::value_string;
use serde_json::Value;

const REFUSED_LISTED: usize = 20;
const MB: f64 = 1024.0 * 1024.0;

pub fn limits(given: Option<&SomeCodeLimits>) -> CodeLimits {
    let Some(l) = given else {
        return DEFAULT_LIMITS;
    };
    CodeLimits {
        time_ms: l.time_ms.unwrap_or(DEFAULT_LIMITS.time_ms),
        memory_bytes: l.memory_bytes.unwrap_or(DEFAULT_LIMITS.memory_bytes),
        heap_mb: l.heap_mb.unwrap_or(DEFAULT_LIMITS.heap_mb),
        output_bytes: l.output_bytes.unwrap_or(DEFAULT_LIMITS.output_bytes),
        print_lines: l.print_lines.unwrap_or(DEFAULT_LIMITS.print_lines),
        print_bytes: l.print_bytes.unwrap_or(DEFAULT_LIMITS.print_bytes),
        line_bytes: l.line_bytes.unwrap_or(DEFAULT_LIMITS.line_bytes),
        error_bytes: l.error_bytes.unwrap_or(DEFAULT_LIMITS.error_bytes),
        response_bytes: l.response_bytes.unwrap_or(DEFAULT_LIMITS.response_bytes),
        request_bytes: l.request_bytes.unwrap_or(DEFAULT_LIMITS.request_bytes),
        fetches_at_once: l.fetches_at_once.unwrap_or(DEFAULT_LIMITS.fetches_at_once),
        fetches_waiting: l.fetches_waiting.unwrap_or(DEFAULT_LIMITS.fetches_waiting),
        poll_ms: l.poll_ms.unwrap_or(DEFAULT_LIMITS.poll_ms),
    }
}

fn meter(cpu_ms: f64, wall_ms: f64) -> i64 {
    (cpu_ms.ceil() + (wall_ms / 20.0).ceil()).max(1.0) as i64
}

pub fn max_metered(limits: &CodeLimits) -> i64 {
    let wall = limits.time_ms as f64 + 2_000.0;
    meter(4.0 * wall, wall)
}

pub struct Mask(Vec<String>);

impl Mask {
    pub fn new(secrets: &BTreeMap<String, String>) -> Self {
        let mut values: Vec<_> = secrets.values().filter(|v| len16(v) >= 4).collect();
        values.sort_by_cached_key(|v| Reverse(len16(v)));
        let mut forms = Vec::new();
        for value in values {
            let escaped = json_string(value);
            for form in [value.as_str(), &escaped[1..escaped.len() - 1]] {
                if !forms.iter().any(|s| s == form) {
                    forms.push(form.to_owned());
                }
            }
        }
        forms.sort_by_cached_key(|v| Reverse(len16(v)));
        Self(forms)
    }

    pub fn text(&self, mut text: String) -> String {
        for form in &self.0 {
            text = text.replace(form, "•••");
        }
        text
    }

    pub fn input(&self, value: Value) -> Result<Value, serde_json::Error> {
        if self.0.is_empty() {
            return Ok(value);
        }
        serde_json::from_str(&self.text(stringify(&value))).map(normalize_numbers)
    }
}

fn refused_request(request: &Value) -> String {
    let verb = request["method"]
        .as_str()
        .filter(|v| (1..=16).contains(&v.len()) && v.bytes().all(|c| c.is_ascii_alphabetic()))
        .unwrap_or("GET")
        .to_ascii_uppercase();
    let address = match request["url"].as_str().and_then(|s| Url::parse(s).ok()) {
        None => "an address that is not a web address".to_owned(),
        Some(url) if url.host_str().unwrap_or_default().is_empty() => {
            format!("a {}: address", url.scheme())
        }
        Some(url) => format!(
            "{}://{}",
            url.scheme(),
            &url[madops_base::url::Position::BeforeHost..madops_base::url::Position::AfterPath]
        ),
    };
    slice(&format!("{verb} {address}"), 0, Some(300))
}

#[derive(Default)]
pub struct Refusals {
    entries: Vec<CodeRefusal>,
    more: usize,
}

impl Refusals {
    pub fn record(&mut self, request: &Value, reason: &str, mask: &Mask) {
        if self.entries.len() < REFUSED_LISTED {
            self.entries.push(CodeRefusal {
                request: mask.text(refused_request(request)),
                reason: slice(&mask.text(reason.to_owned()), 0, Some(500)),
            });
        } else {
            self.more += 1;
        }
    }

    fn finish(mut self) -> Vec<CodeRefusal> {
        if self.more > 0 {
            self.entries.push(CodeRefusal {
                request: format!("{} more requests", self.more),
                reason: format!("refused too; a run lists its first {REFUSED_LISTED} refusals"),
            });
        }
        self.entries
    }
}

#[derive(Default)]
pub struct Report {
    pub end: Option<Value>,
    pub overflow: bool,
    pub refused: Refusals,
    pub last_cpu: f64,
    host_cpu: Option<f64>,
}

#[cfg(unix)]
fn memory_signal(exit: Option<ExitStatus>) -> bool {
    use std::os::unix::process::ExitStatusExt;
    matches!(exit.and_then(|status| status.signal()), Some(5 | 6))
}

#[cfg(not(unix))]
fn memory_signal(_: Option<ExitStatus>) -> bool {
    false
}

fn limit_text(limit: CodeLimit, limits: &CodeLimits, size: f64) -> String {
    match limit {
        CodeLimit::Time => format!(
            "The code was stopped at its time limit of {} seconds.",
            js_number(limits.time_ms as f64 / 1000.0)
        ),
        CodeLimit::Memory => format!(
            "The code was stopped at its memory limit of {} MB.",
            (limits.memory_bytes as f64 / MB).round()
        ),
        CodeLimit::Output => {
            let amount = if size == 0.0 {
                String::new()
            } else {
                format!("{:.1} MB, ", (size / MB * 10.0).round() / 10.0)
            };
            format!(
                "The code's output is too large: {amount}over the limit of {} KB. Return less, or keep large data outside the workflow.",
                (limits.output_bytes as f64 / 1024.0).round()
            )
        }
    }
}

impl Report {
    pub fn sample(&mut self, pid: Option<u32>) {
        if !cfg!(target_os = "linux") {
            return;
        }
        let Some(pid) = pid else { return };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return;
        };
        let Some((_, fields)) = stat.rsplit_once(") ") else {
            return;
        };
        let mut ticks = fields.split_whitespace().skip(11).map(str::parse::<u64>);
        if let (Some(Ok(user)), Some(Ok(system))) = (ticks.next(), ticks.next()) {
            const CLOCK_TICKS: f64 = 100.0;
            let cpu = (user + system) as f64 * 1000.0 / CLOCK_TICKS;
            self.host_cpu = Some(self.host_cpu.unwrap_or_default().max(cpu));
        }
    }

    pub fn finish(
        self,
        limits: &CodeLimits,
        mask: &Mask,
        exit: Option<ExitStatus>,
        stderr: &str,
        wall_ms: f64,
    ) -> CodeRunResult {
        let cpu_ms = self.last_cpu.max(self.host_cpu.unwrap_or_default());
        let max = max_metered(limits);
        let metered_ms = if self.end.is_none() && self.host_cpu.is_none() {
            max
        } else {
            meter(cpu_ms, wall_ms).min(max)
        };
        let printed = self
            .end
            .as_ref()
            .and_then(|end| end["printed"].as_array())
            .into_iter()
            .flatten()
            .map(|line| mask.text(value_string(line)))
            .collect();
        let mut result = CodeRunResult {
            ok: false,
            outputs: None,
            error: None,
            limit: None,
            printed,
            refused: self.refused.finish(),
            cpu_ms,
            wall_ms,
            metered_ms,
        };
        let mut size = 0.0;
        if let Some(end) = self.end {
            result.limit = serde_json::from_value(end["limit"].clone()).ok();
            size = end["size"].as_f64().unwrap_or_default();
            if result.limit.is_none() {
                if end["ok"] != true {
                    let message = end["error"].as_str().unwrap_or("The code failed.");
                    result.error = Some(slice(
                        &mask.text(message.to_owned()),
                        0,
                        Some(limits.error_bytes as i64),
                    ));
                } else {
                    let json = mask.text(end["json"].as_str().unwrap_or("{}").to_owned());
                    match serde_json::from_str(&json).map(normalize_numbers) {
                        Ok(Value::Object(outputs)) => {
                            result.outputs = Some(outputs);
                            result.ok = true;
                        }
                        Ok(Value::Null) => result.ok = true,
                        _ => {
                            result.error =
                                Some("The code returned outputs that are not JSON.".into())
                        }
                    }
                }
            }
        } else {
            let stderr = stderr.to_ascii_lowercase();
            if memory_signal(exit)
                || ["out of memory", "allocation failed", "heap limit"]
                    .iter()
                    .any(|s| stderr.contains(s))
            {
                result.limit = Some(CodeLimit::Memory);
            } else if self.overflow {
                result.limit = Some(CodeLimit::Output);
                result.error = Some(
                    "The code wrote too much to standard output; print with console.log instead."
                        .into(),
                );
            } else if wall_ms >= limits.time_ms as f64 {
                result.limit = Some(CodeLimit::Time);
            } else {
                result.error = Some("The code runtime stopped before the code finished.".into());
            }
        }
        if let Some(limit) = result.limit {
            result
                .error
                .get_or_insert_with(|| limit_text(limit, limits, size));
        }
        result
    }
}
