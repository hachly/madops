// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::json::{normalize_numbers, stringify};
use madops_base::shared::js::trim;
use serde_json::{Value, json};

use super::direct::{Direct, Provider, array, rejected, token_count, unavailable};
use super::prompt::{Names, prompt, thinking_bound};
use crate::ports::{ModelError, ModelRequest, TokenUsage};

#[derive(Default)]
pub(super) struct Answer {
    pub text: String,
    pub usage: TokenUsage,
    pub grounding: Value,
    calls: Vec<Value>,
    cut_short: bool,
    ended: String,
}

const BLOCKED: [&str; 7] = ["SAFETY", "RECITATION", "BLOCKLIST", "PROHIBITED_CONTENT", "SPII", "MODEL_ARMOR", "JAILBREAK"];

fn call_id() -> String {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    (0..16).map(|_| ALPHABET[rand::random_range(0..ALPHABET.len())] as char).collect()
}

impl Answer {
    fn vertex(&mut self, body: &Value, names: &Names) {
        let candidate = &body["candidates"][0];
        self.ended = body["promptFeedback"]["blockReason"].as_str().or(candidate["finishReason"].as_str()).unwrap_or("no reason given").to_owned();
        self.cut_short = self.ended == "MAX_TOKENS";
        self.grounding = candidate["groundingMetadata"].clone();
        let mut prefix = Vec::new();
        for part in array(&candidate["content"]["parts"]) {
            if let Some(text) = part["text"].as_str() {
                if part["thought"] != true {
                    self.text.push_str(text);
                    prefix.push(part.clone());
                }
            } else if let Some(name) = part["functionCall"]["name"].as_str() {
                let call = &part["functionCall"];
                let wire_id = call["id"].as_str().filter(|id| !id.is_empty());
                let id = wire_id.map(str::to_owned).unwrap_or_else(call_id);
                let input = call.get("args").filter(|v| !v.is_null()).cloned().unwrap_or(json!({}));
                let mut tool = json!({"id":id,"tool":names.from(name),"input":input});
                let mut meta = json!({"name":name});
                if let Some(id) = wire_id {
                    meta["id"] = json!(id);
                }
                if !prefix.is_empty() {
                    meta["prefix"] = Value::Array(std::mem::take(&mut prefix));
                }
                if let Some(sig) = part["thoughtSignature"].as_str().filter(|v| !v.is_empty()) {
                    meta["thoughtSignature"] = json!(sig);
                }
                tool["meta"] = json!({"vertex":meta});
                self.calls.push(tool);
            }
        }
        let u = &body["usageMetadata"];
        if u.is_object() {
            self.usage.input += token_count(&u["promptTokenCount"]);
            self.usage.output += token_count(&u["candidatesTokenCount"]) + token_count(&u["thoughtsTokenCount"]);
            *self.usage.cached.get_or_insert(0) += token_count(&u["cachedContentTokenCount"]);
        }
    }

    fn openai(&mut self, body: &Value, names: &Names) -> Result<(), ModelError> {
        if let Some(msg) = body["error"]["message"].as_str() {
            return Err(unavailable(msg));
        }
        self.ended = body["incomplete_details"]["reason"].as_str().or(body["status"].as_str()).unwrap_or("no reason given").to_owned();
        self.cut_short = self.ended == "max_output_tokens";
        let list = body["output"].as_array().ok_or_else(|| unavailable("Invalid JSON response"))?;
        for item in list {
            match item["type"].as_str() {
                Some("message") => {
                    for part in array(&item["content"]) {
                        if part["type"] == "output_text" {
                            self.text.push_str(part["text"].as_str().unwrap_or_default());
                        }
                    }
                }
                Some("function_call") => {
                    let name = item["name"].as_str().unwrap_or_default();
                    let args = item["arguments"].as_str().unwrap_or_default();
                    let input = if trim(args).is_empty() {
                        json!({})
                    } else {
                        serde_json::from_str(args).map(normalize_numbers).unwrap_or_else(|_| json!(args))
                    };
                    self.calls
                        .push(json!({"id":item["call_id"],"tool":names.from(name),"input":input}));
                }
                _ => {}
            }
        }
        if let Some(call) = self.calls.first_mut() {
            call["meta"] = json!({"openai":{"output":list}});
        }
        let u = &body["usage"];
        self.usage = TokenUsage {
            input: token_count(&u["input_tokens"]),
            output: token_count(&u["output_tokens"]),
            cached: u.is_object().then(|| token_count(&u["input_tokens_details"]["cached_tokens"])),
        };
        Ok(())
    }

    fn anthropic(&mut self, body: &Value, names: &Names, bound: String) -> Result<(), ModelError> {
        self.ended = body["stop_reason"].as_str().unwrap_or("no reason given").to_owned();
        self.cut_short = matches!(self.ended.as_str(), "max_tokens" | "model_context_window_exceeded");
        let content = body["content"].as_array().ok_or_else(|| unavailable("Invalid JSON response"))?;
        for item in content {
            match item["type"].as_str() {
                Some("text") => self.text.push_str(item["text"].as_str().unwrap_or_default()),
                Some("tool_use") => {
                    let name = item["name"].as_str().unwrap_or_default();
                    self.calls.push(json!({"id":item["id"],"tool":names.from(name),"input":item["input"]}));
                }
                _ => {}
            }
        }
        if let Some(call) = self.calls.first_mut() {
            call["meta"] = json!({"anthropic":{"content":content,"bound":bound}});
        }
        if body["stop_reason"] == "refusal" && self.calls.is_empty() && trim(&self.text).is_empty() {
            return Err(rejected("Claude declined to answer this."));
        }
        let u = &body["usage"];
        let iterations = array(&u["iterations"]);
        let mut totals = (token_count(&u["input_tokens"]), token_count(&u["output_tokens"]));
        if !iterations.iter().any(|it| it["type"] == "fallback_message") {
            let parts = iterations
                .iter()
                .filter(|it| matches!(it["type"].as_str(), Some("compaction" | "message")));
            if let Some(sum) = parts
                .map(|it| (token_count(&it["input_tokens"]), token_count(&it["output_tokens"])))
                .reduce(|a, b| (a.0 + b.0, a.1 + b.1))
            {
                totals = sum;
            }
        }
        let cached = token_count(&u["cache_read_input_tokens"]);
        self.usage = TokenUsage {
            input: totals.0 + cached + token_count(&u["cache_creation_input_tokens"]),
            output: totals.1,
            cached: Some(cached),
        };
        Ok(())
    }

    fn finish(self, structured: bool) -> Result<Value, ModelError> {
        let mut usage = json!({"input":self.usage.input,"output":self.usage.output});
        if let Some(cached) = self.usage.cached {
            usage["cached"] = json!(cached);
        }
        if !self.calls.is_empty() {
            let mut reply = json!({"kind":"tool-calls","calls":self.calls});
            if !trim(&self.text).is_empty() {
                reply["text"] = json!(self.text);
            }
            if self.cut_short {
                reply["cutShort"] = json!(true);
            }
            reply["usage"] = usage;
            return Ok(reply);
        }
        if self.cut_short && (structured || trim(&self.text).is_empty()) {
            return Err(ModelError::ours("rejected", "The answer was longer than the AI model writes at once. Ask for less in one go."));
        }
        let text = if structured {
            let data = serde_json::from_str(&self.text)
                .map(normalize_numbers)
                .map_err(|_| unavailable("No object generated: could not parse the response."))?;
            stringify(&data)
        } else {
            self.text
        };
        let mut reply = json!({"kind":"text","text":text});
        if self.cut_short {
            reply["cutShort"] = json!(true);
        }
        reply["ended"] = json!(self.ended);
        reply["usage"] = usage;
        Ok(reply)
    }
}

impl Direct {
    pub(super) async fn gemini(&self, req: &ModelRequest, mut payload: Value, names: &Names) -> Result<Answer, ModelError> {
        let mut answer = Answer::default();
        loop {
            let body = self.post(req, "generateContent", payload.clone()).await?;
            answer.vertex(&body, names);
            let candidate = &body["candidates"][0];
            if candidate["finishReason"] == "CONTINUATION"
                && let Some(token) = candidate["continuationToken"].as_str()
            {
                payload["continuationToken"] = json!(token);
            } else {
                if BLOCKED.contains(&answer.ended.as_str()) && answer.calls.is_empty() && trim(&answer.text).is_empty() {
                    return Err(rejected(format!("Google blocked the answer: {}", answer.ended)));
                }
                return Ok(answer);
            }
        }
    }

    pub(super) async fn text(&self, req: &ModelRequest) -> Result<Value, ModelError> {
        let names = Names::new(req.tools.as_deref().unwrap_or_default());
        let payload = prompt(self.provider, req, &names)?;
        let mut answer = Answer::default();
        match self.provider {
            Provider::Vertex => answer = self.gemini(req, payload, &names).await?,
            Provider::OpenAi => answer.openai(&self.post(req, "responses", payload).await?, &names)?,
            Provider::Anthropic => answer.anthropic(&self.post(req, "messages", payload).await?, &names, thinking_bound(req))?,
        }
        answer.finish(req.response_schema.is_some())
    }
}
