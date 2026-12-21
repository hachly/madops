// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::front::{Answer, Reply};
use madops_base::seams::declared::sites::SiteDrawing;

use crate::drawing::Renderer;

pub const EMBEDDED: [(&str, &str); 6] = [("/_ps/connect.js", "connect"), ("/_ps/forms.js", "forms"), ("/_ps/chat.js", "chat"), ("/_ps/track.js", "track"), ("/_ps/consent.js", "consent"), ("/_ps/reviews.js", "reviews")];

pub fn embedded(path: &str) -> Option<&'static str> {
    EMBEDDED.iter().find(|(p, _)| *p == path).map(|(_, name)| *name)
}

pub fn file_name(name: &str) -> String {
    if name == "puck" { "puck.css".to_owned() } else { format!("{name}.js") }
}

pub fn reply_of(headers: &[(&str, &str)]) -> Reply {
    let mut reply = Reply::default();
    for (name, value) in headers {
        reply.header(name, *value);
    }
    reply
}

pub async fn browser_response(renderer: &Renderer, name: &str, headers: &[(&str, &str)]) -> Answer {
    let body = match renderer.browser_file(name).await {
        Ok(body) => body,
        Err(error) => {
            eprintln!("sites: browser script {name} failed: {error}");
            return Reply::default().body(500, Some("text/plain; charset=utf-8"), b"Internal Server Error".to_vec());
        }
    };
    let mut reply = reply_of(headers);
    reply.header("content-type", if name == "puck" { "text/css; charset=utf-8" } else { "text/javascript; charset=utf-8" });
    reply.header("vary", "Accept-Encoding");
    reply.body(200, None, body)
}
