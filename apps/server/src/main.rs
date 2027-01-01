// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod texts;

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn modules() -> Vec<madops_base::Module> {
    vec![
        madops_account::module(),
        madops_affiliates::module(),
        madops_ai::module(),
        madops_app_backends::module(),
        madops_billing::module(),
        madops_brands::module(),
        madops_builder::module(),
        madops_calendar_providers::module(),
        madops_calendars::module(),
        madops_code_runtime::module(),
        madops_companies::module(),
        madops_consent::module(),
        madops_contacts::module(),
        madops_conversations::module(),
        madops_copying::module(),
        madops_custom_objects::module(),
        madops_edge::module(),
        madops_email::module(),
        madops_engine::module(),
        madops_helpdesk::module(),
        madops_integrations::module(),
        madops_links::module(),
        madops_live::module(),
        madops_mail_sync::module(),
        madops_marketing::module(),
        madops_marketplace::module(),
        madops_media::module(),
        madops_memberships::module(),
        madops_networks::module(),
        madops_opportunities::module(),
        madops_pages::module(),
        madops_payment_providers::module(),
        madops_payments::module(),
        madops_phone::module(),
        madops_platform::module(),
        madops_prospecting::module(),
        madops_records::module(),
        madops_relay::module(),
        madops_reporting::module(),
        madops_rooms::module(),
        madops_search::module(),
        madops_shared_items::module(),
        madops_sites::module(),
        madops_snapshots::module(),
        madops_tasks::module(),
        madops_twilio::module(),
        madops_wallet::module(),
        madops_workflows::module(),
    ]
}

fn main() {
    texts::give();
    #[cfg(feature = "harness")]
    if std::env::args().nth(1).as_deref() == Some("price-book") {
        let prices = match std::env::args_os().nth(2) {
            Some(file) => madops_base::pricing::read_price_list(std::path::Path::new(&file)),
            None => madops_base::pricing::price_list_from(&Default::default(), "local", None),
        };
        match prices {
            Ok(list) => println!("{}", list.book["items"]),
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
        return;
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(std::thread::available_parallelism().map_or(4, |cpus| cpus.get().max(4)))
        .enable_all()
        .thread_stack_size(16 * 1024 * 1024)
        .build()
        .expect("the async runtime starts");
    runtime.block_on(async {
        if let Err(error) = madops_base::front::start::run(modules()).await {
            eprintln!("{}", serde_json::json!({ "level": "ERROR", "message": "start failed", "error": error.to_string() }));
            std::process::exit(1);
        }
    });
}
