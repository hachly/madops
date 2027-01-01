// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::identity::crypto::{hex, sha256};
use madops_base::js::node_base64;
use madops_base::seams::Seams;
use madops_base::seams::declared::platform::{RelayProvider, relay_link};
use madops_base::seams::engine::{StageMedia, Staged};
use madops_base::seams::relay::{
    FILES_SEAM, FetchRequest, LONG_ANSWER_LIMIT, RelayConnector, RelayError, RelayFetch, RelayFilesPort, SeamOptions, StagedFile, Unstage, relay_files, relay_seam,
};
use serde_json::{Value, json};

async fn put(fetch: &dyn RelayFetch, url: &str, content: &[u8]) -> Result<(), RelayError> {
    let headers = vec![("content-type".to_owned(), "application/octet-stream".to_owned())];
    let mut request = FetchRequest::new("PUT", url, headers, Some(content));
    request.limit = Some(LONG_ANSWER_LIMIT);
    let response = fetch.fetch(request).await.map_err(|e| RelayError::Other(e.to_string()))?;
    if response.status == 200 {
        return Ok(());
    }
    let answer = serde_json::from_str::<Value>(&response.body).unwrap_or(Value::Null);
    Err(RelayError::Other(answer["reason"].as_str().map(str::to_owned).unwrap_or_else(|| format!("The relay answered {} to the file.", response.status))))
}

async fn upload(files: &dyn RelayFilesPort, fetch: &dyn RelayFetch, staged: StagedFile, content: &[u8]) -> Result<Staged, RelayError> {
    if let Err(error) = put(fetch, &staged.upload_url, content).await {
        let _ = files.unstage(&Unstage { id: staged.id, sent: None }).await;
        return Err(error);
    }
    Ok(Staged::Releasable { id: staged.id, url: staged.url })
}

pub(crate) fn media(seams: Seams, connector: Arc<dyn RelayConnector>, fetch: Arc<dyn RelayFetch>) -> StageMedia {
    let files = relay_files(&connector);
    let calls = relay_seam(
        &connector,
        &FILES_SEAM,
        SeamOptions {
            sub_account: Some(Arc::new(|method, args| {
                if method != "stage" {
                    return None;
                }
                args.first()?.get("subAccountId")?.as_str().map(str::to_owned)
            })),
            ..Default::default()
        },
    );
    Arc::new(move |file, request| {
        let serves = relay_link(&seams).is_some_and(|link| link.serves(RelayProvider::Phone, &FILES_SEAM.name));
        let (calls, files, fetch) = (calls.clone(), files.clone(), fetch.clone());
        Box::pin(async move {
            if !serves {
                return Ok(None);
            }
            let content = node_base64(&file.content_base64);
            let mut input = json!({ "name": file.file_name, "contentType": file.content_type });
            if let Some(sub) = request.sub_account_id {
                input["subAccountId"] = Value::String(sub);
            }
            input["bytes"] = json!(content.len());
            input["sha256"] = Value::String(hex(&sha256(&content)));
            let staged = calls.call_as("stage", vec![input]).await?;
            upload(files.as_ref(), fetch.as_ref(), staged, &content).await.map(Some)
        })
    })
}
