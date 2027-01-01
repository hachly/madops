// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::record::Place;
use madops_base::record::attachments::FileOwner;
use madops_base::record::exports::{ExportFound, FindExport, MadeBy, export_owner, read_holds};
use madops_base::tool::RoleAction;
use madops_base::record::hooks::{KindHooks, register_kind_hooks};
use madops_base::record::state::{RecordUndoTarget, Restored, UndoItem};
use madops_base::record::db_of;
use madops_base::seams::live::CONVERSATION_READ;
use madops_base::seams::search::register_search_source;
use madops_base::tool::BoxFuture;
use madops_base::visibility::RecordVisibility;
use madops_base::{Module, Platform};
use serde_json::Value;

use axum::http::Method as HttpMethod;
use madops_base::front::erasing::{ERASE_EVERY_MS, Pass};
use madops_base::front::routes::routes;
use madops_base::seams::declared::conversations::add_own_channel;
use madops_base::seams::declared::relay::add_relay_event_receiver;
use madops_base::seams::engine::add_send_provider;

use crate::deps::{Deps, deps_of, ingress_deps};
use crate::history::{SOUND_OWNER, seen_entry};
use crate::fold::{FOLDED, restore_fold, restore_summary};
use crate::relay_channels::{ChannelEvents, add_channel_senders};
use crate::page_fields::{PAGE_FIELDS_WORKER, TICK_MS, page_fields_tick};
use crate::standing::{EVERY_MS, FIRST_MS, STANDING_WORKER, standing_tick};
use crate::telegram::{LiveChatSender, TELEGRAM_PATH, TelegramConnector, TelegramSender, is_hook_host, telegram_update};
use crate::leaving::{CONVERSATIONS, MANUAL_ACTIONS, TICKETS, leaving};
use crate::moving::{JOINED, JoinedUndo, PLACED, PlacedUndo, moved_event};
use crate::objects::{
    CHANNEL_ACCOUNT, CONVERSATION, DRAFT, MANUAL_ACTION, MESSAGE, OBJECT_SPECS, ObjectUndo, TEAM_CHAT, TEAM_CHAT_MESSAGE, VIEW, describe_object,
    drafts_seen, load_object, restore_object,
};
use crate::tools::messages::{MAIL_FILE_OWNER, sees_mail_file};
use crate::tools::snippets::hide_on_network;
use crate::tools::team_chats::{TEAM_CHAT_FILE_OWNER, after_undo_team_chat, in_team_chat, may_undo_team_chat, may_undo_team_chat_message, team_chats_seen};
use crate::store::MODULE;
use crate::tools::inbox::EXPORT_OWNER;
use crate::store::{check_messages_merge, conversations_seen, follow_contact, follow_contact_merge, message_logged_as, seen_message_ids};
use crate::tickets::{TICKET_KIND, TicketUndo, tickets_seen};
use crate::timeline::{contact_names, conversation_timeline, linkable_conversations};
use crate::tools::channels::ChannelAccountUndo;
use crate::util::{strings, version};

struct ConversationUndo;

#[async_trait]
impl RecordUndoTarget for ConversationUndo {
    async fn lock_version(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
    ) -> Result<Option<i64>, Error> {
        Ok(load_object(db, place, &CONVERSATION, record_id, true)
            .await?
            .map(|row| version(&row)))
    }

    async fn restore(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
        state: &Value,
        was: Option<&Value>,
        _ctx: Option<&Ctx>,
    ) -> Result<Restored, Error> {
        let mut out = restore_object(&CONVERSATION, db, place, record_id, state, was).await?;
        if let Some(version) = restore_summary(db, place, record_id, state, was).await? {
            out.version = version;
        }
        let also = restore_fold(db, place, record_id, state, was).await?;
        if !also.is_empty() {
            out.also_changed = Some(also);
        }
        if let Some(row) = load_object(db, place, &CONVERSATION, record_id, false).await? {
            follow_contact(db, place, &row).await?;
        }
        Ok(out)
    }

    async fn describe(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
        _visibility: &RecordVisibility,
    ) -> Result<Option<String>, Error> {
        describe_object(&CONVERSATION, db, place, record_id).await
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let db = db_of(ctx)?;
        for item in items {
            let Some(folded) = item.was.as_ref().and_then(|was| was.get(FOLDED)) else { continue };
            let from = load_object(db, place, &CONVERSATION, folded["into"].as_str().unwrap_or_default(), false).await?;
            if let (Some(from), Some(into)) = (from, load_object(db, place, &CONVERSATION, &item.record_id, false).await?) {
                ctx.activity.event(moved_event(&strings(&folded["messageIds"]), &from, &into));
            }
        }
        Ok(())
    }
}

struct MessageUndo;

fn hidden_of(row: Option<&crate::util::Row>) -> Option<Value> {
    row.and_then(|r| r.get("social_comment")).and_then(|social| social.get("hidden")).cloned()
}

#[async_trait]
impl RecordUndoTarget for MessageUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        Ok(load_object(db, place, &MESSAGE, record_id, true).await?.map(|row| version(&row)))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let before = hidden_of(load_object(db, place, &MESSAGE, record_id, false).await?.as_ref());
        let out = restore_object(&MESSAGE, db, place, record_id, state, was).await?;
        let row = load_object(db, place, &MESSAGE, record_id, false).await?;
        let now = hidden_of(row.as_ref());
        if let (Some(row), Some(now), Some(before)) = (row, now, before) {
            if now != before {
                let deps = match ctx {
                    Some(ctx) => deps_of(ctx)?,
                    None => ingress_deps().ok_or_else(|| Error::other("conversations is not provided yet"))?,
                };
                hide_on_network(&deps, db, place, &row, madops_base::js::truthy(&now)).await?;
            }
        }
        Ok(out)
    }

    async fn describe(&self, db: &Db, place: &Place, record_id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        describe_object(&MESSAGE, db, place, record_id).await
    }
}

struct TeamChatMessageUndo;

#[async_trait]
impl RecordUndoTarget for TeamChatMessageUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        Ok(load_object(db, place, &TEAM_CHAT_MESSAGE, record_id, true).await?.map(|row| version(&row)))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        restore_object(&TEAM_CHAT_MESSAGE, db, place, record_id, state, was).await
    }

    async fn describe(&self, db: &Db, place: &Place, record_id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        describe_object(&TEAM_CHAT_MESSAGE, db, place, record_id).await
    }

    async fn may_undo(&self, ctx: &Ctx, place: &Place, record_id: &str) -> Result<(), Error> {
        may_undo_team_chat_message(ctx, place, record_id).await
    }
}

struct TeamChatUndo;

#[async_trait]
impl RecordUndoTarget for TeamChatUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        Ok(load_object(db, place, &TEAM_CHAT, record_id, true).await?.map(|row| version(&row)))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        restore_object(&TEAM_CHAT, db, place, record_id, state, was).await
    }

    async fn describe(&self, db: &Db, place: &Place, record_id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        describe_object(&TEAM_CHAT, db, place, record_id).await
    }

    async fn may_undo(&self, ctx: &Ctx, place: &Place, record_id: &str) -> Result<(), Error> {
        may_undo_team_chat(ctx, place, record_id).await
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let items: Vec<(String, Value)> = items.iter().map(|item| (item.record_id.clone(), item.was.clone().unwrap_or(Value::Null))).collect();
        after_undo_team_chat(ctx, place, &items).await
    }
}

struct TeamChatFiles;

#[async_trait]
impl FileOwner for TeamChatFiles {
    async fn can_open(&self, ctx: &Ctx, place: &Place, owner_id: &str, _file_id: Option<&str>) -> Result<bool, Error> {
        in_team_chat(ctx, place, owner_id).await
    }
}

struct MessageFiles;

#[async_trait]
impl FileOwner for MessageFiles {
    async fn can_open(&self, ctx: &Ctx, place: &Place, owner_id: &str, _file_id: Option<&str>) -> Result<bool, Error> {
        Ok(seen_message_ids(ctx, db_of(ctx)?, place, &[owner_id.to_owned()]).await?.contains(owner_id))
    }

    async fn opens(&self, ctx: &Ctx, place: &Place, files: &[(String, String)]) -> Result<HashSet<String>, Error> {
        let messages: Vec<String> = files.iter().map(|(message, _)| message.clone()).collect();
        let seen = seen_message_ids(ctx, db_of(ctx)?, place, &messages).await?;
        Ok(files.iter().filter(|(message, _)| seen.contains(message)).map(|(_, file)| file.clone()).collect())
    }

    fn right(&self) -> Option<(String, RoleAction)> {
        Some((MODULE.to_owned(), RoleAction::View))
    }
}

struct MailFiles;

#[async_trait]
impl FileOwner for MailFiles {
    async fn can_open(&self, ctx: &Ctx, place: &Place, owner_id: &str, _file_id: Option<&str>) -> Result<bool, Error> {
        sees_mail_file(ctx, place, owner_id).await
    }

    fn right(&self) -> Option<(String, RoleAction)> {
        Some((MODULE.to_owned(), RoleAction::View))
    }
}

struct ImportedSounds;

#[async_trait]
impl FileOwner for ImportedSounds {
    async fn can_open(&self, ctx: &Ctx, place: &Place, owner_id: &str, _file_id: Option<&str>) -> Result<bool, Error> {
        Ok(seen_entry(ctx, db_of(ctx)?, place, owner_id).await?.is_some())
    }

    fn right(&self) -> Option<(String, RoleAction)> {
        Some((MODULE.to_owned(), RoleAction::View))
    }
}

fn register_hooks() {
    register_kind_hooks(
        TICKET_KIND,
        KindHooks {
            merged: Some(Arc::new(|ctx: Ctx, place: Place, merge| {
                Box::pin(async move { follow_contact_merge(&ctx, &place, &merge).await })
                    as BoxFuture<Result<(), Error>>
            })),
            merge_check: Some(Arc::new(|ctx: Ctx, place: Place, merge| Box::pin(async move { check_messages_merge(&ctx, &place, &merge).await }))),
            sees: Some(Arc::new(
                |ctx: Ctx, place: Place, records: Vec<madops_base::record::state::RecordInfo>| {
                    Box::pin(async move {
                        let ids: Vec<String> = records.into_iter().map(|r| r.id).collect();
                        tickets_seen(&ctx, &place, &ids).await
                    }) as BoxFuture<Result<HashSet<String>, Error>>
                },
            )),
            leaving: Some(leaving(&TICKETS)),
            ..KindHooks::default()
        },
        "",
    );
    register_kind_hooks(
        CONVERSATION.kind,
        KindHooks {
            timeline: Some(Arc::new(|ctx: Ctx, place: Place, subject| {
                Box::pin(async move { conversation_timeline(&ctx, &place, &subject).await })
            })),
            linkable: Some(Arc::new(
                |ctx: Ctx, place: Place, targets: Vec<madops_base::record::hooks::LinkTarget>| {
                    Box::pin(async move {
                        Ok(linkable_conversations(&ctx, &place, &targets)
                            .await?
                            .into_iter()
                            .collect())
                    })
                },
            )),
            notification_names: Some(Arc::new(|ctx: Ctx, place: Place, ids: Vec<String>| Box::pin(async move { contact_names(&ctx, &place, &ids).await }))),
            leaving: Some(leaving(&CONVERSATIONS)),
            ..KindHooks::default()
        },
        "",
    );
    register_kind_hooks(MANUAL_ACTION.kind, KindHooks { leaving: Some(leaving(&MANUAL_ACTIONS)), ..KindHooks::default() }, "");
    register_kind_hooks(
        CONVERSATION_READ,
        KindHooks {
            sees_objects: Some(Arc::new(|ctx: Ctx, place: Place, ids: Vec<String>| {
                Box::pin(async move { conversations_seen(&ctx, &place, &ids).await })
            })),
            ..KindHooks::default()
        },
        "",
    );
    register_kind_hooks(
        MESSAGE.kind,
        KindHooks {
            logged_as: Some(Arc::new(
                |_ctx: Ctx,
                 _place: Place,
                 snapshot: Value,
                 hidden: std::collections::BTreeSet<String>| {
                    Box::pin(async move {
                        let hidden: HashSet<String> = hidden.into_iter().collect();
                        Ok(message_logged_as(&snapshot, &hidden))
                    })
                },
            )),
            ..KindHooks::default()
        },
        "conversations",
    );
    for (kind, messages) in [("team-chat", false), ("team-chat-message", true)] {
        register_kind_hooks(
            kind,
            KindHooks {
                sees_objects: Some(Arc::new(move |ctx: Ctx, place: Place, ids: Vec<String>| {
                    Box::pin(async move { Ok(team_chats_seen(&ctx, &place, &ids, messages).await?.into_iter().collect()) })
                })),
                ..KindHooks::default()
            },
            "",
        );
    }
    register_kind_hooks(
        DRAFT.kind,
        KindHooks {
            sees_objects: Some(Arc::new(|ctx: Ctx, place: Place, ids: Vec<String>| {
                Box::pin(
                    async move { Ok(drafts_seen(&ctx, &place, &ids).await?.into_iter().collect()) },
                )
            })),
            ..KindHooks::default()
        },
        "",
    );
    register_kind_hooks(
        VIEW.kind,
        KindHooks {
            private: true,
            ..KindHooks::default()
        },
        "",
    );
}

struct ExportFinder;

#[async_trait]
impl FindExport for ExportFinder {
    async fn find(&self, ctx: &Ctx, place: &Place, owner_id: &str) -> Result<Option<ExportFound>, Error> {
        let row = crate::util::one_of(
            madops_base::record::db_of(ctx)?,
            "SELECT created_by_kind, created_by_id, created_for, holds FROM conversation_exports WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[crate::util::p(place.sub_account_id.as_str()), crate::util::p(place.account_id.as_str()), crate::util::p(owner_id)],
        )
        .await?;
        if let Some(row) = row {
            return Ok(Some(ExportFound {
                made_by: Some(MadeBy { kind: crate::util::text(&row, "created_by_kind"), id: crate::util::text(&row, "created_by_id"), for_user: crate::util::text(&row, "created_for") }),
                holds: read_holds(crate::util::get(&row, "holds")),
            }));
        }
        Ok(Some(ExportFound {
            made_by: Some(MadeBy { kind: Some(ctx.tenant.principal.kind.as_str().to_owned()), id: Some(owner_id.to_owned()), for_user: Some(owner_id.to_owned()) }),
            holds: None,
        }))
    }
}

#[cfg(feature = "harness")]
fn harnessed(platform: &Platform) -> bool {
    madops_base::harness::bridge(&platform.seams).is_some()
}

#[cfg(not(feature = "harness"))]
fn harnessed(_platform: &Platform) -> bool {
    false
}

pub fn module(module: Module) -> Module {
    let mut module = module.provide(|platform: &Platform| {
        let deps = Arc::new(Deps::new(platform.clone()));
        crate::deps::keep_for_ingress(deps.clone());
        platform.seams.put::<Deps>(deps);
        register_search_source(crate::search::messages_source());
        register_hooks();
        add_relay_event_receiver(&platform.seams, Arc::new(ChannelEvents { platform: platform.clone() }));
        if !harnessed(platform) {
            add_channel_senders(&platform.seams);
            add_own_channel(&platform.seams, "telegram", Arc::new(TelegramConnector::new(platform.clone())));
            add_send_provider(&platform.seams, "live-chat", Arc::new(LiveChatSender));
            add_send_provider(&platform.seams, "telegram", Arc::new(TelegramSender::new(platform.clone())));
        }
    });
    module = module
        .routes(|platform: &Platform| {
            let tested = platform.clone();
            let given = platform.clone();
            let pictures = platform.clone();
            routes(platform)
                .on(HttpMethod::GET, "/mail-pictures/*", None, move |request| crate::mail_pictures::fetch(pictures.clone(), request))
                .on(
                    HttpMethod::POST,
                    &format!("{TELEGRAM_PATH}/:bot"),
                    Some(Arc::new(move |host: &str| is_hook_host(&tested, host))),
                    move |request| telegram_update(given.clone(), request),
                )
                .done()
        })
        .worker(PAGE_FIELDS_WORKER, TICK_MS, page_fields_tick)
        .worker_after(STANDING_WORKER, FIRST_MS, EVERY_MS, standing_tick)
        .worker("conversations.same-account", TICK_MS, crate::tools::same_account::merge_once)
        .worker(crate::erasures::WORKER, 5_000, |platform| async move { crate::erasures::pass(&platform, true).await })
        .worker(crate::erasures::CATCH_UP, 600_000, |platform| async move { crate::erasures::pass(&platform, false).await })
        .worker(crate::erasures::TRASH_WORKER, ERASE_EVERY_MS, |platform| crate::erasures::purge_trash(platform, Pass::Worker));
    #[cfg(feature = "harness")]
    {
        module = module
            .at_start("channels through the relay", |platform| async move {
                use madops_base::seams::declared::platform::{RelayProvider, starts_relayed};
                if harnessed(&platform) && starts_relayed(&platform.seams, RelayProvider::Networks).await? {
                    add_channel_senders(&platform.seams);
                }
                Ok(())
            })
            .harness("standing", |platform, _input| async move {
                crate::standing::standing_pass(&platform, &[]).await?;
                Ok(serde_json::json!({}))
            })
            .harness("settle", |platform, _input| async move {
                crate::erasures::pass(&platform, true).await?;
                Ok(serde_json::json!({}))
            })
            .harness("advance", |platform, _input| async move {
                crate::erasures::pass(&platform, false).await?;
                crate::erasures::purge_trash(platform, Pass::Now).await?;
                Ok(serde_json::json!({}))
            });
    }
    for spec in OBJECT_SPECS {
        if [CONVERSATION.kind, CHANNEL_ACCOUNT.kind, MESSAGE.kind, TEAM_CHAT.kind, TEAM_CHAT_MESSAGE.kind].contains(&spec.kind) {
            continue;
        }
        module = module.keyed::<dyn RecordUndoTarget>(spec.kind, Arc::new(ObjectUndo { spec }));
    }
    module
        .keyed::<dyn RecordUndoTarget>(MESSAGE.kind, Arc::new(MessageUndo))
        .keyed::<dyn RecordUndoTarget>(PLACED, Arc::new(PlacedUndo))
        .keyed::<dyn RecordUndoTarget>(JOINED, Arc::new(JoinedUndo))
        .keyed::<dyn RecordUndoTarget>(CONVERSATION.kind, Arc::new(ConversationUndo))
        .keyed::<dyn RecordUndoTarget>(CHANNEL_ACCOUNT.kind, Arc::new(ChannelAccountUndo))
        .keyed::<dyn RecordUndoTarget>(TICKET_KIND, Arc::new(TicketUndo))
        .keyed::<dyn RecordUndoTarget>(TEAM_CHAT_MESSAGE.kind, Arc::new(TeamChatMessageUndo))
        .keyed::<dyn RecordUndoTarget>(TEAM_CHAT.kind, Arc::new(TeamChatUndo))
        .keyed::<dyn FileOwner>(EXPORT_OWNER, export_owner(MODULE, RoleAction::Export, Arc::new(ExportFinder)))
        .keyed::<dyn FileOwner>(TEAM_CHAT_FILE_OWNER, Arc::new(TeamChatFiles))
        .keyed::<dyn FileOwner>(MESSAGE.kind, Arc::new(MessageFiles))
        .keyed::<dyn FileOwner>(MAIL_FILE_OWNER, Arc::new(MailFiles))
        .keyed::<dyn FileOwner>(SOUND_OWNER, Arc::new(ImportedSounds))
}
