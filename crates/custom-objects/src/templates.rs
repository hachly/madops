// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::indexmap::IndexSet;
use madops_base::shared::templates::{TemplateCard, card_matches, text_preview};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct Field {
    pub name: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub folder: Option<String>,
    pub options: Vec<String>,
    pub unique: bool,
    pub required: bool,
}

impl Field {
    pub fn new(name: &str, type_: &str, folder: Option<&str>) -> Self {
        Self {
            name: name.into(),
            type_: type_.into(),
            folder: folder.map(str::to_owned),
            ..Self::default()
        }
    }

    fn choice(name: &str, folder: Option<&str>, options: &[&str]) -> Self {
        Self {
            options: options.iter().map(|s| s.to_string()).collect(),
            ..Self::new(name, "single-choice", folder)
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    pub to_kind: String,
    pub name: String,
    pub other_name: Option<String>,
}

pub struct Template {
    pub id: &'static str,
    pub name: &'static str,
    pub category: &'static str,
    pub singular: &'static str,
    pub plural: &'static str,
    pub name_field: &'static str,
    pub fields: Vec<Field>,
    pub links: Vec<Link>,
}

pub static TEMPLATES: LazyLock<[Template; 3]> = LazyLock::new(|| {
    let contact = |name: &str, other: &str| {
        vec![Link {
            to_kind: "contact".into(),
            name: name.into(),
            other_name: Some(other.into()),
        }]
    };
    [
        Template {
            id: "real-estate-properties",
            name: "Properties",
            category: "real-estate",
            singular: "Property",
            plural: "Properties",
            name_field: "Address",
            fields: vec![
                Field::new("Address", "text", None),
                Field::new("City", "text", None),
                Field::new("Price", "money", Some("Listing")),
                Field::choice("Status", Some("Listing"), &["For sale", "Under offer", "Sold"]),
                Field::new("Bedrooms", "number", Some("Details")),
                Field::new("Floor area", "number", Some("Details")),
            ],
            links: contact("Seller", "Property"),
        },
        Template {
            id: "automotive-vehicles",
            name: "Vehicles",
            category: "automotive",
            singular: "Vehicle",
            plural: "Vehicles",
            name_field: "Registration",
            fields: vec![
                Field::new("Registration", "text", None),
                Field::new("Make", "text", Some("Vehicle")),
                Field::new("Model", "text", Some("Vehicle")),
                Field::new("Year", "number", Some("Vehicle")),
                Field::new("Mileage", "number", Some("Service")),
                Field::new("Next service", "date", Some("Service")),
            ],
            links: contact("Owner", "Vehicle"),
        },
        Template {
            id: "pets",
            name: "Pets",
            category: "pets",
            singular: "Pet",
            plural: "Pets",
            name_field: "Pet name",
            fields: vec![
                Field::new("Pet name", "text", None),
                Field::choice("Species", None, &["Dog", "Cat", "Bird", "Rabbit", "Other"]),
                Field::new("Breed", "text", None),
                Field::new("Birthday", "date", None),
            ],
            links: contact("Owner", "Pet"),
        },
    ]
});

pub fn describe(fields: &[Field], links: &[Link]) -> Value {
    let folders: IndexSet<_> = fields.iter().filter_map(|f| f.folder.as_deref()).collect();
    let fields: Vec<_> = fields.iter().map(|f| json!({"name": f.name, "type": f.type_, "folder": f.folder})).collect();
    let links: Vec<_> = links.iter().map(|l| json!({"toKind": l.to_kind, "name": l.name})).collect();
    json!({"fields": fields, "folders": folders.into_iter().collect::<Vec<_>>(), "links": links})
}

pub async fn list(input: Value, _: Ctx) -> Result<Value, Error> {
    let mut templates = Vec::new();
    let mut cards = Vec::new();
    for t in TEMPLATES.iter() {
        let names = t.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>().join(", ");
        let card = TemplateCard {
            id: t.id.into(),
            kind: "custom-object".into(),
            name: t.name.into(),
            description: Some(format!("{} as Records, each named by its {}.", t.plural, t.name_field.to_lowercase())),
            category: Some(t.category.into()),
            tags: vec![],
            source: "built-in".into(),
            updated_at: None,
            preview: text_preview(Some(&names)),
            saved: None,
        };
        if card_matches(&card, input["query"].as_str(), input["category"].as_str(), input["source"].as_str()) {
            let mut out = describe(&t.fields, &t.links);
            out["id"] = json!(t.id);
            out["name"] = json!(t.name);
            out["category"] = json!(t.category);
            out["singular"] = json!(t.singular);
            out["plural"] = json!(t.plural);
            templates.push(out);
            cards.push(card);
        }
    }
    Ok(json!({"templates": templates, "cards": cards, "nextCursor": null}))
}
