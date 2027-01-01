// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod address;
pub mod ai;
pub mod brand_colours;
pub mod brand_look;
pub mod calling_hours;
pub mod card_fields;
mod country_data;
pub mod country_words;
pub mod css;
pub mod delivery;
pub mod opt_out;
pub mod domain_name;
pub mod email;
pub mod email_layout;
pub mod email_look;
pub mod form_fields;
pub mod hidden_addresses;
pub mod html;
mod html_entities_data;
pub mod html_text;
pub mod js;
pub mod js_regex;
pub mod links;
pub mod local_time;
mod locale_data;
pub mod log;
pub mod merge_fields;
pub mod money;
mod money_data;
pub mod money_input;
pub mod money_text;
pub mod native;
pub mod network;
pub mod open_hours;
pub mod own;
pub mod person_name;
pub mod phone;
mod phone_metadata;
mod phone_parse;
pub mod phone_zones;
pub mod postal_address;
pub mod provider_details;
pub mod quoted_mail;
pub mod qr_matrix;
pub mod recurrence;
pub mod regions;
pub mod segment;
mod segment_data;
pub mod sip_carriers;
pub mod spf;
pub mod still_due;
pub mod system_emails;
pub mod templates;
pub mod text_marks;
pub mod text_segments;
mod tz;
mod tz_data;
pub mod url;
pub mod visitor_files;
pub mod wall_clock;
pub mod wallet_refusal;
pub mod whatsapp;
pub mod words;
pub mod whole_message;
mod zone_names_data;
mod zones_data;

pub use address::*;
pub use ai::*;
pub use brand_look::*;
pub use card_fields::*;
pub use country_words::*;
pub use css::*;
pub use delivery::*;
pub use domain_name::*;
pub use email::*;
pub use email_layout::*;
pub use email_look::*;
pub use form_fields::*;
pub use hidden_addresses::*;
pub use html::*;
pub use links::*;
pub use local_time::*;
pub use log::*;
pub use merge_fields::*;
pub use money::*;
pub use money_input::*;
pub use money_text::*;
pub use network::*;
pub use own::*;
pub use person_name::*;
pub use phone::*;
pub use postal_address::*;
pub use provider_details::*;
pub use recurrence::*;
pub use sip_carriers::*;
pub use still_due::*;
pub use system_emails::*;
pub use templates::*;
pub use text_marks::*;
pub use text_segments::*;
pub use url::*;
pub use wallet_refusal::*;
pub use whatsapp::*;
pub use whole_message::*;

pub const DEFAULT_PRODUCT_NAME: &str = "madOps";

pub fn product_name(configured: Option<&str>) -> String {
    match configured.map(js::trim) {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => DEFAULT_PRODUCT_NAME.to_owned(),
    }
}
