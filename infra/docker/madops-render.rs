// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_sites::drawing::{DenoChild, Transport};
use serde_json::json;

#[tokio::main]
async fn main() {
    let page = json!({"title":"madOps", "tokens":{}, "body":[
        {"type":"heading", "props":{"text":"Hello madOps"}, "children":[], "path":"0"}
    ]});
    let renderer = DenoChild::new();
    let html = renderer.call("renderWebPage", vec![page], None).await.expect("render a Site page");
    renderer.stop().await;
    assert!(html.as_str().is_some_and(|s| s.contains("<title>madOps</title>") && s.contains(">Hello madOps</h1>")));
    println!("madOps Site page rendered");
}
