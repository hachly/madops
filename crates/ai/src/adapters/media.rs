// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use madops_base::identity::crypto::random_b64url;
use madops_base::js::node_base64;
use madops_base::json::stringify;
use madops_base::shared::js::{len16, trim};
use regex::Regex;
use serde_json::{Value, json};

use crate::agents::language::language_of;
use super::direct::{Direct, Payload, Provider, array, rejected, token_count, unavailable};
use crate::ports::{ModelError, ModelFile, ModelMessage, ModelRequest, words_to_speak};
use crate::refusals::js_slice;

fn audio_seconds(bytes: &[u8]) -> f64 {
    if bytes.len() >= 44 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WAVE" {
        let rate = u32::from_le_bytes(bytes[28..32].try_into().unwrap());
        if rate > 0 {
            return (bytes.len() - 44) as f64 / rate as f64;
        }
    }
    bytes.len() as f64 / 32000.0
}

fn audio_type(data: &[u8], default: &'static str) -> &'static str {
    match data {
        [255, 251 | 250 | 243 | 242 | 227 | 226, ..] => "audio/mpeg",
        [0, 0, 0, _, b'f', b't', b'y', b'p', ..] => "audio/mp4",
        [26, 69, 223, 163, ..] => "audio/webm",
        [64, 21, 0, 0, ..] => "audio/aac",
        _ if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WAVE") => "audio/wav",
        _ if data.starts_with(b"OggS") => "audio/ogg",
        _ if data.starts_with(b"fLaC") => "audio/flac",
        _ => default,
    }
}

fn image_type(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[255, 216]) {
        "image/jpeg"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else if bytes.starts_with(b"GIF") {
        "image/gif"
    } else if bytes.starts_with(b"BM") {
        "image/bmp"
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        "image/tiff"
    } else if bytes.get(4..12) == Some(b"ftypheic") {
        "image/heic"
    } else {
        "image/png"
    }
}

struct Form {
    boundary: String,
    bytes: Vec<u8>,
}
impl Form {
    fn new(model: &str) -> Self {
        let mut form = Self {
            boundary: format!("----madops-{}", random_b64url(18)),
            bytes: Vec::new(),
        };
        form.text("model", model);
        form
    }
    fn header(&mut self, name: &str) {
        self.bytes
            .extend(format!("--{}\r\nContent-Disposition: form-data; name=\"{name}\"", self.boundary).as_bytes());
    }
    fn text(&mut self, name: &str, text: &str) {
        self.header(name);
        let text = text.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n");
        self.bytes.extend(format!("\r\n\r\n{text}\r\n").as_bytes());
    }
    fn file(&mut self, name: &str, file: &str, mime: &str, bytes: &[u8]) {
        self.header(name);
        self.bytes
            .extend(format!("; filename=\"{file}\"\r\nContent-Type: {mime}\r\n\r\n").as_bytes());
        self.bytes.extend(bytes);
        self.bytes.extend(b"\r\n");
    }
    fn finish(mut self) -> Payload {
        self.bytes.extend(format!("--{}--\r\n", self.boundary).as_bytes());
        Payload::Form(self.boundary, self.bytes)
    }
}

fn prompt(req: &ModelRequest) -> String {
    req.messages.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n")
}

impl Direct {
    pub(super) async fn transcribe(&self, req: &ModelRequest) -> Result<Value, ModelError> {
        let file = req
            .files
            .as_ref()
            .and_then(|f| f.first())
            .ok_or_else(|| rejected("There is no audio to transcribe."))?;
        if req.words && self.provider == Provider::Vertex {
            return self.timed_words(req, file).await;
        }
        let bytes = node_base64(&file.content_base64);
        let seconds = audio_seconds(&bytes);
        let style = req
            .messages
            .iter()
            .filter(|m| m.role == "system")
            .map(|m| trim(&m.content))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let (text, duration, usage) = if self.provider == Provider::OpenAi {
            let mime = audio_type(&bytes, "audio/wav");
            let extension = match mime {
                "audio/mpeg" => "mp3",
                "audio/mp4" => "m4a",
                _ => &mime[6..],
            };
            let mut form = Form::new(&req.model);
            form.file("file", &format!("audio.{extension}"), mime, &bytes);
            if !style.is_empty() {
                form.text("prompt", &style);
                let short = matches!(req.model.as_str(), "gpt-4o-transcribe" | "gpt-4o-mini-transcribe" | "gpt-transcribe")
                    || req.model.starts_with("gpt-4o-mini-transcribe-")
                    || req.model.starts_with("gpt-transcribe-");
                form.text("response_format", if short { "json" } else { "verbose_json" });
                form.text("temperature", "0");
                if !short {
                    form.text("timestamp_granularities[]", "segment");
                }
            }
            let result = self.form(req, "audio/transcriptions", form.finish()).await?;
            let text = result["text"].as_str().ok_or_else(|| unavailable("Invalid JSON response"))?;
            (
                trim(text).to_owned(),
                result["duration"].as_f64().unwrap_or(seconds),
                json!({"input":seconds.ceil() as i64,"output":len16(text).div_ceil(4)}),
            )
        } else {
            let style = if style.is_empty() {
                "Write down exactly what is said in this audio, in the language it is spoken in."
            } else {
                &style
            };
            let request = ModelRequest {
                model: req.model.clone(),
                region: req.region.clone(),
                api_key: req.api_key.clone(),
                max_output_tokens: req.max_output_tokens,
                messages: vec![ModelMessage::new(
                    "system",
                    format!("{style} Answer with the words alone; with no speech, answer with nothing."),
                )],
                files: Some(vec![ModelFile { name: None, ..file.clone() }]),
                ..Default::default()
            };
            let result = self.text(&request).await?;
            (
                trim(result["text"].as_str().unwrap_or_default()).to_owned(),
                seconds,
                result["usage"].clone(),
            )
        };
        Ok(json!({"kind":"transcript","text":text,"seconds":duration,"usage":usage}))
    }

    async fn timed_words(&self, req: &ModelRequest, file: &ModelFile) -> Result<Value, ModelError> {
        let audio = json!({"inlineData":{"mimeType":file.content_type,"data":file.content_base64}});
        let body = json!({"contents":[{"role":"user","parts":[audio]}],"generationConfig":{"audioTranscriptionConfig":{"wordTimestamp":true}}});
        let answer = self.post(req, "generateContent", body).await?;
        let seconds = |at: &Value| at.as_str().and_then(|at| at.trim_end_matches('s').parse::<f64>().ok()).unwrap_or(0.0);
        let (mut text, mut words) = (String::new(), Vec::new());
        for part in array(&answer["candidates"][0]["content"]["parts"]) {
            let mut rest = part["audioTranscription"]["text"].as_str().or(part["text"].as_str()).unwrap_or_default();
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(rest);
            for said in array(&part["audioTranscription"]["words"]) {
                let word = said["word"].as_str().unwrap_or_default();
                let mut spaced = true;
                if let Some(at) = rest.find(word) {
                    spaced = at > 0;
                    rest = &rest[at + word.len()..];
                }
                words.push(json!({"text":if spaced { format!(" {word}") } else { word.to_owned() },"start":seconds(&said["startOffset"]),"end":seconds(&said["endOffset"])}));
            }
        }
        if words.is_empty() && !trim(&text).is_empty() {
            return Err(unavailable("The words came without their times."));
        }
        let usage = &answer["usageMetadata"];
        let mut reply = json!({
            "kind":"transcript",
            "text":trim(&text),
            "seconds":words.last().map_or(0.0, |word| word["end"].as_f64().unwrap_or(0.0)),
            "usage":{"input":token_count(&usage["promptTokenCount"]),"output":token_count(&usage["candidatesTokenCount"])},
            "words":words,
        });
        if let Some(language) = language_of(&text).await {
            reply["language"] = json!(language);
        }
        Ok(reply)
    }

    pub(super) async fn speech(&self, req: &ModelRequest) -> Result<Value, ModelError> {
        let text = words_to_speak(&req.messages);
        if text.is_empty() {
            return Err(rejected("There is nothing to say."));
        }
        let (mime, data, seconds) = if self.provider == Provider::Vertex {
            static LANGUAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z]{2,3}-[A-Z]{2}").expect("pattern"));
            let name = req.voice.as_deref().unwrap_or("en-US-Chirp3-HD-Aoede");
            let language = LANGUAGE.find(name).map(|m| m.as_str()).unwrap_or("en-US");
            let body = json!({"input":{"text":text},"voice":{"languageCode":language,"name":name},"audioConfig":{"audioEncoding":"LINEAR16","sampleRateHertz":24000}});
            let result = self.post(req, "synthesize", body).await?;
            let data = result["audioContent"]
                .as_str()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| unavailable("Text-to-Speech answered no audio."))?;
            ("audio/wav", data.to_owned(), audio_seconds(&node_base64(data)))
        } else {
            let body = json!({"model":req.model,"input":text,"voice":req.voice.as_deref().unwrap_or("alloy"),"response_format":"wav"});
            let bytes = self.audio(req, body).await?;
            (audio_type(&bytes, "audio/mp3"), STANDARD.encode(&bytes), audio_seconds(&bytes))
        };
        Ok(
            json!({"kind":"speech","audio":{"name":"speech.wav","contentType":mime,"contentBase64":data},"seconds":seconds,"usage":{"input":len16(&text).div_ceil(4),"output":0}}),
        )
    }

    pub(super) async fn embed(&self, req: &ModelRequest) -> Result<Value, ModelError> {
        let single = self.provider == Provider::Vertex && matches!(req.model.as_str(), "gemini-embedding-2" | "gemini-embedding-2-preview");
        let mut tokens = 0;
        let mut vectors = Vec::new();
        for batch in req.messages.chunks(if single { 1 } else { 2048 }) {
            let input: Vec<_> = batch.iter().map(|m| m.content.as_str()).collect();
            if self.provider == Provider::OpenAi {
                let result = self
                    .post(req, "embeddings", json!({"model":req.model,"input":input,"encoding_format":"float"}))
                    .await?;
                tokens += token_count(&result["usage"]["prompt_tokens"]);
                for item in result["data"].as_array().ok_or_else(|| unavailable("Invalid JSON response"))? {
                    vectors.push(item["embedding"].clone());
                }
            } else if single {
                let result = self
                    .post(
                        req,
                        "embedContent",
                        json!({"content":{"parts":[{"text":input[0]}]},"embedContentConfig":{}}),
                    )
                    .await?;
                tokens += token_count(&result["usageMetadata"]["promptTokenCount"]);
                vectors.push(result["embedding"]["values"].clone());
            } else {
                let instances: Vec<_> = input.iter().map(|v| json!({"content":v})).collect();
                let result = self.post(req, "predict", json!({"instances":instances,"parameters":{}})).await?;
                for item in result["predictions"].as_array().ok_or_else(|| unavailable("Invalid JSON response"))? {
                    let embedding = &item["embeddings"];
                    tokens += token_count(&embedding["statistics"]["token_count"]);
                    vectors.push(embedding["values"].clone());
                }
            }
        }
        if !vectors.iter().all(|v| v.as_array().is_some_and(|vs| vs.iter().all(Value::is_number))) {
            return Err(unavailable("Invalid JSON response"));
        }
        Ok(json!({"kind":"embedding","vectors":vectors,"usage":{"input":tokens,"output":0}}))
    }

    async fn openai_image(&self, req: &ModelRequest, files: &[ModelFile], text: &str) -> Result<Value, ModelError> {
        if files.is_empty() {
            let mut body = json!({"model":req.model,"prompt":text,"n":1});
            if req.model.starts_with("dall-e-") {
                body["response_format"] = json!("b64_json");
            }
            self.post(req, "images/generations", body).await
        } else {
            let mut form = Form::new(&req.model);
            form.text("prompt", text);
            for f in files {
                let data = node_base64(&f.content_base64);
                form.file(if files.len() > 1 { "image[]" } else { "image" }, "blob", image_type(&data), &data);
            }
            form.text("n", "1");
            self.form(req, "images/edits", form.finish()).await
        }
    }

    pub(super) async fn image(&self, req: &ModelRequest) -> Result<Value, ModelError> {
        let text = prompt(req);
        let files = req.files.as_deref().unwrap_or_default();
        let body;
        let data = if self.provider == Provider::OpenAi {
            body = self.openai_image(req, files, &text).await?;
            body["data"][0]["b64_json"].as_str()
        } else if req.model.starts_with("gemini-") {
            let mut parts = vec![json!({"text":text})];
            for file in files {
                let bytes = node_base64(&file.content_base64);
                parts.push(json!({"inlineData":{"mimeType":image_type(&bytes),"data":STANDARD.encode(bytes)}}));
            }
            body = self
                .post(
                    req,
                    "generateContent",
                    json!({"generationConfig":{"responseModalities":["IMAGE"]},"contents":[{"role":"user","parts":parts}]}),
                )
                .await?;
            array(&body["candidates"][0]["content"]["parts"])
                .iter()
                .find_map(|v| v["inlineData"]["data"].as_str())
        } else {
            body = self
                .post(req, "predict", json!({"instances":[{"prompt":text}],"parameters":{"sampleCount":1}}))
                .await?;
            body["predictions"][0]["bytesBase64Encoded"].as_str()
        }
        .ok_or_else(|| unavailable("No image generated."))?;
        Ok(
            json!({"kind":"image","image":{"name":"image","contentType":image_type(&node_base64(data)),"contentBase64":data},"usage":{"input":0,"output":0}}),
        )
    }

    pub(super) async fn video(&self, req: &ModelRequest) -> Result<Value, ModelError> {
        let seconds = req.seconds.unwrap_or(8);
        let payload = json!({
            "model": req.model,
            "store": false,
            "input": [{ "type": "text", "text": prompt(req) }],
            "response_format": [{ "type": "video", "delivery": "inline", "duration": format!("{seconds}s") }],
            "generation_config": { "video_config": { "task": "text_to_video" } },
        });
        let made = tokio::time::timeout(Duration::from_secs(600), self.post(req, "interactions", payload)).await.map_err(|_| ModelError::new("timeout", "Video generation timed out"))??;
        let video = array(&made["steps"])
            .iter()
            .flat_map(|step| array(&step["content"]))
            .find(|part| part["type"] == "video" && part["data"].as_str().is_some_and(|data| !data.is_empty()))
            .ok_or_else(|| unavailable(format!("No video in the answer: {}", js_slice(&stringify(&made), 300))))?;
        let mime = video["mime_type"].as_str().filter(|s| !s.is_empty()).unwrap_or("video/mp4");
        Ok(json!({"kind":"video","video":{"name":"video","contentType":mime,"contentBase64":video["data"]},"seconds":seconds,"usage":{"input":0,"output":0}}))
    }
}
