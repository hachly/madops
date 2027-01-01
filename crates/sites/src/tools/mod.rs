// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod projects;
pub mod connect;
mod link_targets;
pub mod files;
pub mod editor;
pub mod canvas;
mod comments;
mod work;
mod review;
pub mod code;
pub mod fonts;
pub mod languages;
pub mod schema;
pub mod seo;
pub mod blocks;
pub mod publish;
pub mod moderation;
pub mod split_tests;
pub mod domains;
pub mod store;
pub mod forms;
pub mod submit;
pub mod tracking;
pub mod consent_banner;
pub mod analytics;
pub mod chat_widgets;
pub mod blog;
pub mod webinars;
pub mod share;
pub mod git;
pub mod generate;

use madops_base::Module;

pub fn wire(module: Module) -> Module {
    let module = projects::wire(module).tools(vec![connect::tool(), link_targets::tool(), crate::page_fields::tool()]);
    let module = files::wire(module);
    let module = editor::wire(module);
    let module = canvas::wire(module);
    let module = comments::wire(module);
    let module = work::wire(module);
    let module = review::wire(module);
    let module = code::wire(module);
    let module = fonts::wire(module);
    let module = languages::wire(module);
    let module = schema::wire(module);
    let module = seo::wire(module);
    let module = blocks::wire(module);
    let module = publish::wire(module);
    let module = module.tools(moderation::tools());
    let module = split_tests::wire(module);
    let module = domains::wire(module);
    let module = store::wire(module);
    let module = forms::wire(module);
    let module = submit::wire(module);
    let module = tracking::wire(module);
    let module = consent_banner::wire(module);
    let module = analytics::wire(module);
    let module = chat_widgets::wire(module);
    let module = blog::wire(module);
    let module = webinars::wire(module);
    let module = share::wire(module);
    let module = git::wire(module);
    let module = generate::wire(module);
    module
}
