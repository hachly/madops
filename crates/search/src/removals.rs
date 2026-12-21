// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::future::poll_fn;
use std::sync::Arc;

use madops_base::db::{Database, DbError, Param};
use madops_base::error::Error;
use madops_base::identity::jwt::{b64url, b64url_decode};
use madops_base::seams::search::SourceIndex;
use madops_base::secrets::MasterKey;
use tokio_postgres::{AsyncMessage, NoTls};

use crate::index::Index;

const CONTEXT: &[u8] = b"madops-search-delete";

pub struct Removals {
    pub database: Database,
    pub address: String,
    pub key: Arc<dyn MasterKey>,
}

impl Removals {
    pub async fn send(&self, name: SourceIndex, ids: &[String]) -> Result<(), Error> {
        let mut packets = Vec::new();
        for page in ids.chunks(100) {
            let bytes = serde_json::to_vec(&(name, page))?;
            packets.push(b64url(&self.key.wrap(&bytes, CONTEXT).await?));
        }
        let db = Database::borrow(&self.database.migrator).await?;
        db.query(
            "SELECT pg_notify('madops_search_delete', packet) FROM unnest($1::text[]) AS parts(packet)",
            &[Param::array(&packets)],
        )
        .await?;
        Ok(())
    }

    pub async fn listen(&self, index: &Index, connected: impl Fn()) -> Result<(), Error> {
        let (client, mut connection) = tokio_postgres::connect(&self.address, NoTls).await.map_err(DbError::from)?;
        let listen = client.batch_execute("LISTEN madops_search_delete");
        tokio::pin!(listen);
        let mut ready = false;
        loop {
            tokio::select! {
                result = &mut listen, if !ready => {
                    result.map_err(DbError::from)?;
                    ready = true;
                    connected();
                }
                message = poll_fn(|cx| connection.poll_message(cx)) => {
                    let Some(message) = message else { return Ok(()) };
                    let AsyncMessage::Notification(note) = message.map_err(DbError::from)? else { continue };
                    let Some(packet) = b64url_decode(note.payload()) else { continue };
                    let Ok(plain) = self.key.unwrap(&packet, CONTEXT).await else { continue };
                    if let Ok((name, ids)) = serde_json::from_slice::<(SourceIndex, Vec<String>)>(&plain) {
                        index.write(name, Vec::new(), &ids);
                    }
                }
            }
        }
    }
}
