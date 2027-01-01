// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod detect;
mod images;
mod library;
mod references;
mod store;
mod tools;
mod usage;

use std::sync::{Arc, OnceLock};

use madops_base::Module;
use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::front::erasing::{ERASE_EVERY_MS, Pass};
use madops_base::record::{FilePut, Place, RecordUndoTarget, db_of, place_of};
use madops_base::record::{list_key, read_cursor, write_cursor};
use madops_base::seams::Seams;
use madops_base::seams::declared::media::put_image_sizes;
use madops_base::seams::declared::records::{FileLinks, FileMedia, FilePlace, FileReads, file_media, require_file_links, require_file_reads};
use madops_base::tool::{Handler, handler};
use madops_base::z::{self, Schema};
use serde_json::Value;

struct Page {
    key: String,
    offset: usize,
    limit: usize,
}

impl Page {
    fn read(input: &Value, parts: Value) -> Result<Self, ToolError> {
        let key = list_key(&parts);
        let offset = input["cursor"].as_str().map(|raw| read_cursor(raw, &key)).transpose()?.unwrap_or(0) as usize;
        let limit = input["limit"].as_f64().unwrap_or(50.0) as usize;
        Ok(Self { key, offset, limit })
    }

    fn cursor(&self, more: bool) -> Option<String> {
        more.then(|| write_cursor((self.offset + self.limit) as i64, &self.key))
    }
}

fn page_input() -> Schema {
    z::object([
        ("cursor", z::string().optional()),
        ("limit", z::coerce_number().int().min(1).max(200).optional()),
    ])
}

struct Library {
    ctx: Ctx,
    db: Db,
    place: Place,
    file_place: FilePlace,
    put: Arc<dyn FilePut>,
    reads: Arc<dyn FileReads>,
    links: Arc<dyn FileLinks>,
    media: Option<Arc<dyn FileMedia>>,
}

impl Library {
    fn new(ctx: Ctx, seams: &Seams) -> Result<Self, Error> {
        let db = db_of(&ctx)?.clone();
        let place = place_of(&ctx.tenant)?;
        let file_place = FilePlace {
            account_id: place.account_id.clone(),
            sub_account_id: place.sub_account_id.clone(),
        };
        Ok(Self {
            ctx,
            db,
            place,
            file_place,
            put: seams.get::<dyn FilePut>()?,
            reads: require_file_reads(seams)?,
            links: require_file_links(seams)?,
            media: file_media(seams),
        })
    }
}

#[derive(Default)]
struct Media(Arc<OnceLock<Seams>>);

impl Media {
    fn bind<Fut>(&self, run: fn(Value, Library) -> Fut) -> Handler
    where
        Fut: Future<Output = Result<Value, Error>> + Send + 'static,
    {
        let seams = self.0.clone();
        handler(move |input, ctx| {
            let library = Library::new(ctx, seams.get().expect("media is not ready"));
            async move { run(input, library?).await }
        })
    }
}

pub fn module() -> Module {
    let media = Media::default();
    let module = Module::new("media").worker(library::TRASH_WORKER, ERASE_EVERY_MS, |platform| library::purge_due(platform, Pass::Worker));
    #[cfg(feature = "harness")]
    let module = module.harness("advance", |platform, _input| async move {
        library::purge_due(platform, Pass::Now).await?;
        Ok(serde_json::json!({}))
    });
    module.tools(tools::all(&media)).tools([usage::tool()]).provide(move |platform| {
        let _ = media.0.set(platform.seams.clone());
        put_image_sizes(&platform.seams, Arc::new(images::Sizes));
        platform.add_keyed::<dyn RecordUndoTarget>(store::FILE, Arc::new(store::FileUndo(platform.clock.clone())));
        platform.add_keyed::<dyn RecordUndoTarget>(store::FOLDER, Arc::new(store::FolderUndo(platform.clock.clone())));
    })
}
