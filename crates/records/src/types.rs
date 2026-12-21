// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::permission::PermissionCheck;
use madops_base::record::attachments::{FileOwner, FilePut};
use madops_base::record::{FieldDef, LoadFields, Place, RecordUndoTarget, load_fields};
use madops_base::runtime::Runtime;
use madops_base::seams::declared::records::{FileLinks, FileMedia, MediaResponse, put_file_links, put_file_media, put_file_reads};
use madops_base::tool::{BoxFuture, Tool};
use tokio::sync::Notify;

use crate::files::{FileServer, PostgresFileStore, SignedFileLinks};

#[derive(Default)]
pub struct Records {
    platform: OnceLock<Platform>,
    store: OnceLock<Arc<PostgresFileStore>>,
    links: OnceLock<Arc<SignedFileLinks>>,
    server: OnceLock<Arc<FileServer>>,
    pub woken: Arc<Notify>,
    #[cfg(feature = "harness")]
    pub(crate) bulk_stopped: OnceLock<bool>,
}

struct Media(Arc<FileServer>);

#[async_trait]
impl FileMedia for Media {
    async fn media(&self, url: &str) -> Result<Option<MediaResponse>, Error> {
        Ok(Some(self.0.media(url).await?))
    }
}

impl Records {
    pub fn provide(&self, platform: &Platform) {
        let _ = self.platform.set(platform.clone());
        let store = Arc::new(PostgresFileStore::new(platform.database.clone()));
        let origin = platform.settings().map(|s| s.file_origin.clone()).unwrap_or_default();
        let secret = platform.key("file-links").unwrap_or([0; 32]);
        let links = Arc::new(SignedFileLinks::new(origin, secret, platform.clock.clone()));
        let server = Arc::new(FileServer::new(links.clone(), store.clone(), platform.database.clone()));
        platform.seams.put::<dyn FilePut>(store.clone());
        put_file_reads(&platform.seams, store.clone());
        put_file_links(&platform.seams, links.clone());
        put_file_media(&platform.seams, Arc::new(Media(server.clone())));
        let _ = self.store.set(store);
        let _ = self.links.set(links);
        let _ = self.server.set(server);
    }

    pub fn platform(&self) -> &Platform {
        self.platform.get().expect("records are not ready")
    }

    pub async fn defs(&self, db: &Db, place: &Place, kind: &str) -> Result<Vec<FieldDef>, Error> {
        load_fields(db, place, Some(kind), LoadFields::default()).await
    }

    pub fn defs_of(db: &Db, place: &Place) -> impl Fn(String) -> BoxFuture<Result<Vec<FieldDef>, Error>> + Send + Sync + use<> {
        let db = db.clone();
        let place = place.clone();
        move |kind: String| {
            let db = db.clone();
            let place = place.clone();
            Box::pin(async move { load_fields(&db, &place, Some(&kind), LoadFields::default()).await }) as BoxFuture<Result<Vec<FieldDef>, Error>>
        }
    }

    pub fn files(&self) -> Arc<PostgresFileStore> {
        self.store.get().expect("records are not ready").clone()
    }

    pub fn links(&self) -> Arc<SignedFileLinks> {
        self.links.get().expect("records are not ready").clone()
    }

    pub fn file_links(&self) -> Arc<dyn FileLinks> {
        self.links()
    }

    pub fn file_server(&self) -> Arc<FileServer> {
        self.server.get().expect("records are not ready").clone()
    }

    pub fn wake(&self) {
        self.woken.notify_one();
    }

    pub fn undo_targets(&self) -> BTreeMap<String, Arc<dyn RecordUndoTarget>> {
        self.platform().keyed::<dyn RecordUndoTarget>()
    }

    pub fn file_owners(&self) -> BTreeMap<String, Arc<dyn FileOwner>> {
        self.platform().keyed::<dyn FileOwner>()
    }

    pub fn tool(&self, name: &str) -> Option<Arc<Tool>> {
        self.platform.get()?.runtime().registry().get(name)
    }

    pub fn tools(&self) -> Vec<Arc<Tool>> {
        self.platform.get().map_or_else(Vec::new, |p| p.runtime().registry().tools().to_vec())
    }

    pub fn permissions(&self) -> Arc<dyn PermissionCheck> {
        self.platform().permissions()
    }

    pub fn now(&self) -> i64 {
        self.platform().now()
    }

    pub fn runtime(&self) -> &Runtime {
        self.platform().runtime()
    }
}
