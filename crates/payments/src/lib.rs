// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod card_link_store;
pub mod catch_up;
pub mod checkout_theme;
pub mod client_cards;
pub mod common;
pub mod coupons;
pub mod deliveries;
pub mod deps;
pub mod document_emails;
pub mod document_starters;
pub mod drafts;
pub mod invoice_terms;
pub mod invoicing;
pub mod ledger;
pub mod listing;
pub mod manual_methods;
pub mod merge;
pub mod money;
pub mod net_sales;
pub mod order_receipt;
pub mod pages;
pub mod pricing;
pub mod processing_fees;
pub mod product_reviews;
pub mod records;
pub mod references;
pub mod regions;
pub mod relay;
pub mod renewals;
pub mod returns;
pub mod schemas;
pub mod sent_links;
pub mod standing;
pub mod store;
pub mod stripe;
pub mod tax;
pub mod timeline;
pub mod tools;
pub mod tracking;
pub mod util;

use std::sync::Arc;

use madops_base::record::RecordUndoTarget;
use madops_base::record::attachments::{FileOwner, RightOwner};
use madops_base::record::hooks::KindHooks;
use madops_base::record::register_kind_hooks;

fn all_tools() -> Vec<madops_base::tool::Tool> {
    [
        tools::accounts::tools(),
        tools::events::tools(),
        tools::catalogue::tools(),
        tools::product_copy::tools(),
        tools::provider_import::tools(),
        tools::product_csv::tools(),
        tools::invoices::tools(),
        tools::estimates::tools(),
        tools::invoice_templates::tools(),
        tools::sales::tools(),
        tools::checks::tools(),
        tools::subscription_checkouts::tools(),
        tools::subscriptions::tools(),
        tools::money_tools::tools(),
        tools::gift_cards::tools(),
        tools::manual_methods::tools(),
        tools::checkout_theme::tools(),
        tools::processing_fees::tools(),
        tools::payouts::tools(),
        tools::history::tools(),
        tools::card_links::tools(),
        tools::trial_pages::tools(),
        tools::documents::tools(),
        tools::lists::tools(),
        tools::notices::tools(),
        tools::receipts::tools(),
        tools::product_reviews::tools(),
        net_sales::tools(),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn undo_targets() -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    let mut targets: Vec<(&'static str, Arc<dyn RecordUndoTarget>)> = common::KIND_TABLES.iter().map(|(kind, _)| (*kind, common::row_undo_target(kind))).collect();
    targets.extend([
        ("coupon", coupons::coupon_undo_target()),
        (records::PRODUCT_KIND, records::product_undo_target()),
        ("price", records::product_part_undo_target("price")),
        ("variant", records::product_part_undo_target("variant")),
        ("subscription", tools::subscriptions::subscription_undo_target()),
        ("invoice-schedule", tools::invoices::schedule_undo_target()),
        (tools::product_csv::PRODUCT_IMPORT, tools::product_csv::product_import_undo_target()),
    ]);
    merge::merge_undo_targets(targets)
}

fn file_owners() -> Vec<(&'static str, Arc<dyn FileOwner>)> {
    vec![
        (tools::sales::EXPORT_OWNER, tools::sales::export_file_owner()),
        (tools::invoices::INVOICE_FILES, tools::invoices::invoice_file_owner()),
        (tools::product_csv::PRODUCT_IMPORT, tools::product_csv::product_import_owner()),
        (common::INVOICE_PDF, Arc::new(RightOwner("payments"))),
        (common::DOCUMENT_PDF, tools::documents::signed_file_owner()),
    ]
}

fn buyer_hooks(kind: &'static str) -> KindHooks {
    KindHooks {
        sees_objects: Some(tools::sales::buyer_rows_seen(kind)),
        logged_as: Some(Arc::new(|_ctx, _place, snapshot, hidden| Box::pin(async move { Ok(common::buyer_logged_as(snapshot, &hidden)) }))),
        ..KindHooks::default()
    }
}

fn register_hooks() {
    register_kind_hooks(records::PRODUCT_KIND, records::product_hooks(), "payments");
    register_kind_hooks(
        timeline::INVOICE_TIMELINE,
        KindHooks {
            timeline: Some(Arc::new(|ctx, place, subject| Box::pin(timeline::payments_timeline(ctx, place, subject)))),
            merged: Some(Arc::new(|ctx, place, merge| Box::pin(merge::follow_payments_merge(ctx, place, merge)))),
            merge_check: Some(Arc::new(|ctx, place, merge| Box::pin(merge::check_payments_merge(ctx, place, merge)))),
            ..KindHooks::default()
        },
        "payments",
    );
    register_kind_hooks("checkout", buyer_hooks("checkout"), "payments");
    register_kind_hooks("order", KindHooks { sees_objects: None, ..buyer_hooks("order") }, "payments");
    register_kind_hooks("gift-card", buyer_hooks("gift-card"), "payments");
}

pub fn module() -> madops_base::Module {
    let mut module = madops_base::Module::new("payments").tools(all_tools()).provide(|platform| {
        let made = Arc::new(deps::Deps::new(platform));
        platform.seams.put::<deps::Deps>(made.clone());
        platform.seams.put::<dyn madops_base::seams::declared::payments::SentPaymentLinks>(Arc::new(sent_links::SentLinks(made.clone())));
        platform.seams.put::<dyn madops_base::seams::declared::payments::OrdersDue>(Arc::new(deliveries::DueOrders));
        madops_base::seams::declared::wallet::put_client_cards(&platform.seams, Arc::new(client_cards::PaymentClientCards::new(made)));
        relay::install(platform);
        register_hooks();
    });
    for (kind, target) in undo_targets() {
        module = module.keyed::<dyn RecordUndoTarget>(kind, target);
    }
    for (kind, owner) in file_owners() {
        module = module.keyed::<dyn FileOwner>(kind, owner);
    }
    module = module
        .ingress_from(relay::PAYMENT_EVENT, tools::events::ingress)
        .at_start("own business payments", relay::start_own_payments)
        .worker(net_sales::WORKER, net_sales::COUNT_EVERY_MS, net_sales::count_once)
        .worker_after(standing::WORKER, standing::FIRST_MS, standing::EVERY_MS, standing::look_at_all)
        .worker_after(catch_up::WORKER, catch_up::FIRST_MS, catch_up::EVERY_MS, catch_up::catch_up)
        .routes(stripe::stripe_routes);
    #[cfg(feature = "harness")]
    let module = module
        .routes(|platform| {
            let routes = madops_base::front::routes::routes(platform);
            if madops_base::harness::bridge(&platform.seams).is_none() {
                return routes.done();
            }
            let at = platform.clone();
            routes.get("/invoices/*", move |request| pages::invoice_page(at.clone(), request)).done()
        })
        .harness("advance", |platform, input| async move { harness::advance(&platform, &input).await });
    module
}

#[cfg(feature = "harness")]
mod harness;
