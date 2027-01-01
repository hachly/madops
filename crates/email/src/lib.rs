// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use madops_base::Platform;
use madops_base::record::state::RecordUndoTarget;
use madops_base::seams::Seams;
use madops_base::seams::engine::{SEND_LAYER_ROUTE, SendProvider, add_send_layer, add_send_provider};

pub mod attention;
pub mod common;
pub mod dns;
pub mod erasures;
pub mod document;
#[cfg(feature = "harness")]
pub mod harness;
#[cfg(feature = "harness")]
mod harness_mail;
pub mod live;
pub mod merge;
pub mod notices;
pub mod objects;
pub mod own_email;
mod own_providers;
pub mod platform_mail;
pub mod providers;
pub mod recipient_links;
pub mod schemas;
mod ses;
mod smtp;
pub mod sync;
pub mod system_email;
pub mod tokens;
pub mod tools;

use madops_base::record::acting_user;
use madops_base::record::hooks::{KindHooks, Sight, register_kind_hooks};
use objects::{BLOCK, DOMAIN, EMAIL, MAILBOX, ObjectUndo, PREFERENCES, REPLY_SETTINGS, SENDER, SUPPRESSION, TEMPLATE, USER_DEFAULT, VALIDATION_SETTINGS, undo_target};
use providers::email;

const CONVERSATION_MESSAGE: &str = "message";

fn register_hooks() {
    register_kind_hooks(
        MAILBOX.kind,
        KindHooks {
            sees_objects: Some(Arc::new(|ctx, place, ids| Box::pin(async move { tools::mailboxes::known_mailboxes(&ctx, &place, &ids).await }))),
            own: Some(tools::mailboxes::own_mailboxes()),
            ..KindHooks::default()
        },
        "",
    );
    register_kind_hooks(
        EMAIL.kind,
        KindHooks {
            sees_objects: Some(Arc::new(|ctx, place, ids| Box::pin(async move { tools::log::seen_emails(&ctx, &place, &ids).await }))),
            merged: Some(Arc::new(|ctx, place, merge| Box::pin(async move { merge::follow_email_merge(&ctx, &place, &merge).await }))),
            entries_moved: Some(Arc::new(|ctx, place, moved| Box::pin(async move { merge::follow_moved_emails(&ctx, &place, &moved).await }))),
            logged_as: Some(Arc::new(|_ctx, _place, snapshot, hidden| Box::pin(async move { Ok(tools::log::email_logged_as(snapshot, &hidden)) }))),
            ..KindHooks::default()
        },
        "",
    );
    register_kind_hooks(
        CONVERSATION_MESSAGE,
        KindHooks {
            query: Some(Arc::new(|ctx, _place, _admin| Box::pin(async move { Ok(Sight { where_: Some(sync::mailbox_sight(acting_user(&ctx.tenant))), owned: None }) }))),
            ..KindHooks::default()
        },
        "email",
    );
}

fn register_senders(seams: &Seams, mailbox: Arc<dyn SendProvider>, email: Arc<dyn SendProvider>) {
    add_send_provider(seams, "mailbox", mailbox);
    add_send_layer(seams, "email", SEND_LAYER_ROUTE, email);
}

fn provide(platform: &Platform) {
    let deps = email();
    register_hooks();
    deps.set_platform(platform);
    madops_base::seams::declared::email::put_brand_mail(&platform.seams, Arc::new(dns::OwnBrandMail));
    for link in recipient_links::email_recipient_links(madops_base::front::routes::via_api(&platform.seams), platform.clone()) {
        platform.seams.add(Arc::new(link));
    }
    madops_base::seams::declared::relay::add_relay_event_receiver(&platform.seams, Arc::new(live::EmailNotices::new(platform.clone())));
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
        use harness::{Bridged, BridgedRawStore, BridgedValidation};
        let bridged = Bridged { bridge };
        deps.set_validation(Some(Arc::new(BridgedValidation(bridged.clone()))));
        deps.set_raw_store(Some(Arc::new(BridgedRawStore(bridged.clone()))));
        deps.set_own_zones(None);
        madops_base::seams::declared::platform::put_platform_mail(&platform.seams, Arc::new(madops_base::seams::declared::platform::bridged::BridgedPlatformMail::new(bridged.bridge.clone())));
        let _ = deps.harness.set(Some(bridged));
        return;
    }
    if let Ok(key) = platform.key("email-links") {
        deps.set_link_key(URL_SAFE_NO_PAD.encode(key));
    }
    madops_base::seams::declared::email::put_aws_transport(&platform.seams, madops_base::aws::https_transport(None));
    own_providers::register(platform);
    deps.set_sending(Some(Arc::new(live::LiveSending::new(platform.clone()))));
    deps.set_mailboxes(Some(Arc::new(live::LiveMailboxes::new(platform.clone()))));
    deps.set_raw_store(None);
    deps.set_own_zones(providers::zones_from_env(platform));
    register_senders(&platform.seams, Arc::new(live::LiveMailboxSend::new(platform.clone())), Arc::new(live::LiveEmailSend::new(platform.clone())));
    madops_base::seams::declared::platform::put_platform_mail(&platform.seams, Arc::new(platform_mail::OwnPlatformMail::new(platform.clone())));
}

pub fn module() -> madops_base::Module {
    let module = madops_base::Module::new("email").tools(madops_base::cloud::setup("email", &["sendingDomainVerified"], &["googleMailbox"], &["mailboxIssues"], Some("failedEmails"), true))
        .tools(tools::domains::domain_tools())
        .tools(tools::domains::sender_tools())
        .tools(tools::settings::settings_tools())
        .tools(vec![tools::sending::send_tool(), tools::sending::retry_tool(), tools::sending::bulk_cancel_tool()])
        .tools(vec![tools::templates::spam_check_tool()])
        .tools(tools::templates::template_tools())
        .tools(tools::templates::block_tools())
        .tools(tools::dispatch::dispatch_tools())
        .tools(vec![tools::events::events_tool()])
        .tools(tools::log::suppression_tools())
        .tools(tools::log::health_tools())
        .tools(tools::log::log_tools())
        .tools(tools::stats::stats_tools())
        .tools(tools::stats::engagement_tools())
        .tools(tools::recipient::recipient_tools())
        .tools(tools::mailboxes::mailbox_tools())
        .tools(tools::retention::retention_tools())
        .tools(tools::platform_mail::platform_mail_tools())
        .provide(provide)
        .routes(ses::routes)
        .worker_after("email.ses", 0, 60_000, |platform| async move {
            if let Some(ses) = platform.seams.find::<ses::Ses>() {
                ses.maintain().await;
            }
            Ok(())
        })
        .at_start("email.providers", |platform| async move {
            #[cfg(feature = "harness")]
            if let Some(Some(bridged)) = email().harness.get() {
                return harness::add_send_providers(&platform, bridged).await;
            }
            use madops_base::seams::declared::platform::{RelayProvider, add_relay_own};
            use madops_base::front::log::{Severity, log};
            let settings = ses::Settings::from_env(&platform)?;
            let smtp = smtp::Smtp::from_env(&platform)?;
            if let Some(smtp) = &smtp {
                let message = if settings.is_some() { "SMTP is set up but SES sends here, so SMTP is not used" } else { "email goes through SMTP" };
                log(Severity::Info, message, serde_json::json!({ "host": smtp.host, "port": smtp.port }));
            }
            if let (Some(settings), Some(zones)) = (settings, providers::zones_from_env(&platform)) {
                let transport = madops_base::seams::declared::email::require_aws_transport(&platform.seams)?;
                let prices = ses::AmazonPrices { platform: platform.clone(), region: settings.region.clone() };
                let ses = Arc::new(ses::Ses::new(platform.clone(), settings, zones, platform.settings()?.hook_base.clone(), transport)?);
                if platform.env("MADOS_EMAIL_VERIFICATION").map(madops_base::shared::js::trim) == Some("ses") {
                    email().set_validation(Some(ses.clone()));
                    madops_base::seams::declared::wallet::put_own_supplier_rates(&platform.seams, Arc::new(prices));
                }
                add_relay_own(&platform.seams, RelayProvider::Email);
                add_send_provider(&platform.seams, "email", ses.clone());
                platform.seams.put(ses);
            } else if let Some(smtp) = smtp {
                add_relay_own(&platform.seams, RelayProvider::Email);
                let smtp = Arc::new(smtp);
                add_send_provider(&platform.seams, "email", smtp.clone());
                platform.seams.put(smtp);
            }
            Ok(())
        })
        .worker(erasures::WORKER, 5_000, |platform| async move { erasures::pass(&platform, true).await })
        .worker(erasures::CATCH_UP, 600_000, |platform| async move { erasures::pass(&platform, false).await })
        .worker("email.mailbox-sync", sync::RECONCILE_EVERY_MS, |_platform| async move {
            match email().mailboxes() {
                Some(service) => service.reconcile().await.unwrap_or(Ok(())),
                None => Ok(()),
            }
        })
        .keyed::<dyn RecordUndoTarget>(DOMAIN.kind, Arc::new(ObjectUndo { kind: &DOMAIN, hooks: tools::domains::DomainRestore }))
        .keyed::<dyn RecordUndoTarget>(SENDER.kind, Arc::new(ObjectUndo { kind: &SENDER, hooks: tools::domains::SenderRestore }))
        .keyed::<dyn RecordUndoTarget>(USER_DEFAULT.kind, Arc::new(undo_target(&USER_DEFAULT)))
        .keyed::<dyn RecordUndoTarget>(REPLY_SETTINGS.kind, Arc::new(undo_target(&REPLY_SETTINGS)))
        .keyed::<dyn RecordUndoTarget>(VALIDATION_SETTINGS.kind, Arc::new(undo_target(&VALIDATION_SETTINGS)))
        .keyed::<dyn RecordUndoTarget>(SUPPRESSION.kind, Arc::new(undo_target(&SUPPRESSION)))
        .keyed::<dyn RecordUndoTarget>(PREFERENCES.kind, Arc::new(undo_target(&PREFERENCES)))
        .keyed::<dyn RecordUndoTarget>(MAILBOX.kind, Arc::new(tools::mailboxes::MailboxUndo))
        .keyed::<dyn RecordUndoTarget>(TEMPLATE.kind, Arc::new(undo_target(&TEMPLATE)))
        .keyed::<dyn RecordUndoTarget>(BLOCK.kind, Arc::new(undo_target(&BLOCK)))
        .keyed::<dyn RecordUndoTarget>(EMAIL.kind, Arc::new(merge::EmailUndo));
    #[cfg(feature = "harness")]
    let module = module
        .harness("settle", |platform, _input| async move {
            erasures::pass(&platform, true).await?;
            Ok(serde_json::json!({}))
        })
        .harness("advance", |platform, _input| async move {
            erasures::pass(&platform, false).await?;
            Ok(serde_json::json!({}))
        })
        .routes(harness_mail::callback)
        .harness("push", harness_mail::push)
        .harness("restart", |platform, _input| async move {
        if let Some(Some(bridged)) = email().harness.get() {
            harness::restart_sync(&platform, bridged).await?;
        }
        Ok(serde_json::json!({}))
    });
    module
}
