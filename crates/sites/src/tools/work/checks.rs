// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use super::*;
use madops_base::front::http_client::{FetchOptions, Redirect, fetch};
use madops_base::js::encode_uri_component;
use std::{process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

async fn local(input: &[u8]) -> Option<Vec<u8>> {
    let root = crate::drawing::repository_root()?;
    let mut command =
        Command::new(std::env::var_os("MADOPS_SITES_NODE").unwrap_or_else(|| "node".into()));
    command
        .current_dir(root)
        .env_clear()
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for name in [
        "PATH",
        "HOME",
        "TMPDIR",
        "PLAYWRIGHT_BROWSERS_PATH",
        "MADOPS_SITES_PLAYWRIGHT",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    let mut child = command
        .args(["-e", include_str!("verify.cjs")])
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(input).await.ok()?;
    let result = child.wait_with_output().await.ok()?;
    result.status.success().then_some(result.stdout)
}

async fn service(origin: &str, body: Vec<u8>) -> Option<Vec<u8>> {
    let mut headers = vec![("Content-Type".into(), "application/json".into())];
    if let Some(host) = origin.strip_prefix("https://") {
        if !host.ends_with(".run.app")
            || !host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
        {
            return None;
        }
        let url = format!(
            "http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/identity?audience={}",
            encode_uri_component(origin)
        );
        let token = fetch(
            &url,
            FetchOptions {
                headers: vec![("Metadata-Flavor".into(), "Google".into())],
                timeout_ms: Some(2500),
                redirect: Redirect::Error,
                ..Default::default()
            },
        )
        .await
        .ok()?;
        if token.status != 200 || token.body.is_empty() {
            return None;
        }
        headers.push((
            "Authorization".into(),
            format!("Bearer {}", token.text().trim()),
        ));
    } else if origin
        .strip_prefix("http://")
        .and_then(|rest| rest.split_once(':'))
        .filter(|(host, port)| {
            (*host == "127.0.0.1" || (!host.is_empty() && host.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')))
                && port.parse::<u16>().is_ok()
        })
        .is_none()
    {
        return None;
    }
    let result = fetch(
        &format!("{origin}/verify"),
        FetchOptions {
            method: Some("POST".into()),
            headers,
            body: Some(body),
            redirect: Redirect::Error,
            timeout_ms: Some(29000),
            ..Default::default()
        },
    )
    .await
    .ok()?;
    (result.status == 200).then_some(result.body)
}

fn issue(finding: &Value) -> Option<String> {
    let label = text(finding, "label");
    let link = if label.is_empty() || !plain(label) {
        "A link".to_owned()
    } else {
        format!("The “{label}” link")
    };
    Some(match text(finding, "code") {
        "destination" => format!("{link} needs a valid destination."),
        "section" => format!("{link} points to a part of this page that doesn’t exist."),
        "page" => format!("{link} points to a page that doesn’t exist."),
        "overflow" if finding["width"] == 390 => "Some content runs off the phone screen.".into(),
        "overflow" => "Some content runs off the desktop screen.".into(),
        "fields" => "A form has no fields to fill in.".into(),
        "submit" => "A form needs a button to send the answers.".into(),
        "required" => "A required field is missing its name.".into(),
        "script" | "console" => "Something on this page didn’t load correctly.".into(),
        _ => return None,
    })
}

async fn measure(input: Value) -> Option<Value> {
    let body = serde_json::to_vec(&input).ok()?;
    let bytes = match std::env::var("MADOPS_SITES_VERIFIER_URL") {
        Ok(origin) => service(&origin, body).await?,
        Err(_) => local(&body).await?,
    };
    let mut data: Value = serde_json::from_slice(&bytes).ok()?;
    let screens = data["screens"].as_array()?;
    if screens.len() != 2 {
        return None;
    }
    for (s, (width, height)) in screens.iter().zip([(1440, 900), (390, 844)]) {
        let image = s["jpeg"].as_str()?;
        if s["width"] != width
            || s["height"] != height
            || image.len() > 3_000_000
            || !image.starts_with("/9j/")
        {
            return None;
        }
    }
    let findings = data["findings"].as_array()?;
    let issues = findings.iter().map(issue).collect::<Option<Vec<_>>>()?;
    Some(json!({"screens":data["screens"].take(),"issues":issues}))
}

pub async fn check(ctx: &Ctx, row: &ProjectRow, w: &mut Value) -> Result<String, Error> {
    let files = files(w)?;
    let page = text(w, "pageId");
    let canvas = render(ctx, row, files, page, number(w, "revision"), "").await?;
    let pages = site_of(files)["pages"].clone();
    let input = json!({"html":canvas["html"],"pages":pages,"id":page});
    w["verified"] = Value::Null;
    w["status"] = json!("blocked");
    w["screens"] = Value::Null;
    let Some(mut result) = timeout(Duration::from_secs(32), measure(input))
        .await
        .ok()
        .flatten()
    else {
        w["browserUnavailable"] = json!(true);
        w["issues"] = json!([
            "The browser could not check this page. Try again when the preview service is available."
        ]);
        return Ok("Browser checks unavailable".into());
    };
    w["browserUnavailable"] = json!(false);
    w["screens"] = result["screens"].take();
    w["issues"] = result["issues"].take();
    if w["issues"] != json!([]) {
        return Ok("Found a problem in the preview".into());
    }
    w["verified"] = w["revision"].clone();
    w["status"] = json!("ready");
    Ok("Checked desktop and phone".into())
}
