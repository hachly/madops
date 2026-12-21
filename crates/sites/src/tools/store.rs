// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Module;
use madops_base::context::{CallResult, Ctx, kept};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::same_value;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, db_of, place_of, record_tool};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::deps::now_iso;
use crate::format::Problem;
use crate::save::refuse;
use crate::store::{LoadOptions, MODULE, ProjectRow, require_project, set_settings};

const PRODUCT_GET: &str = "payments.products.get";
const REVIEW_SUMMARIES: &str = "payments.product-reviews.summaries";
const REVIEWS_PUBLISHED: &str = "payments.product-reviews.published";
const REVIEW_PHOTO: &str = "payments.product-reviews.photo";

pub const REVIEW_ORDER: [&str; 4] = ["newest", "oldest", "highest", "lowest"];

pub struct StoreSettings {
    pub product_ids: Vec<Value>,
    pub collections: Vec<Value>,
}

impl StoreSettings {
    fn to_json(&self) -> Value {
        json!({ "productIds": self.product_ids, "collections": self.collections })
    }
}

pub fn store_of(settings: &Value) -> StoreSettings {
    let raw = settings.get("store");
    let Some(store) = raw.filter(|r| r.is_object()) else { return StoreSettings { product_ids: Vec::new(), collections: Vec::new() } };
    StoreSettings {
        product_ids: store.get("productIds").and_then(Value::as_array).cloned().unwrap_or_default(),
        collections: store.get("collections").and_then(Value::as_array).cloned().unwrap_or_default(),
    }
}

pub fn store_product() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("description", z::string().nullable()),
        (
            "prices",
            z::array(z::object([
                ("id", ID.clone()),
                ("amount", z::object([("amountMicros", z::number().int()), ("currency", z::string())])),
                ("recurring", z::object([("interval", z::string()), ("every", z::number().int())]).nullable()),
            ])),
        ),
        ("inStock", z::boolean()),
        ("reviews", z::object([("count", z::number().int()), ("average", z::number().nullable())]).nullable().optional()),
    ])
}

pub fn store_reviews() -> Schema {
    z::object([
        ("on", z::boolean()),
        ("summary", z::object([("count", z::number().int()), ("average", z::number().nullable()), ("stars", z::record(z::string(), z::number().int()))])),
        (
            "reviews",
            z::array(z::object([
                ("id", ID.clone()),
                ("rating", z::number().int()),
                ("title", z::string()),
                ("body", z::string()),
                ("author", z::string()),
                ("verified", z::boolean()),
                ("photo", z::boolean()),
                ("reply", z::object([("body", z::string()), ("at", z::string())]).nullable()),
                ("submittedAt", z::string()),
            ])),
        ),
        ("cursor", z::string().nullable()),
        ("writeUrl", z::string().nullable()),
    ])
}

fn not_found() -> Error {
    ToolError::new(ErrorCode::NotFound, "Not found.").into()
}

async fn catalogue_product(ctx: &Ctx, id: &str) -> Result<Option<Value>, Error> {
    match ctx.tools().call(PRODUCT_GET, json!({ "id": id })).await? {
        CallResult::Err(error) if error.code == ErrorCode::NotFound => Ok(None),
        CallResult::Err(error) => Err(error.into()),
        CallResult::Ok { data, .. } => Ok((data.get("deletedAt") == Some(&Value::Null)).then_some(data)),
    }
}

async fn store_project(ctx: &Ctx, project_id: &str, lock: bool) -> Result<ProjectRow, Error> {
    let project = require_project(db_of(ctx)?, &place_of(&ctx.tenant)?, project_id, &now_iso(ctx), LoadOptions { lock, trash: false }).await?;
    if project.type_ != "store" {
        return Err(refuse(&[Problem::new("projectId", format!("{} is a {}, not a store.", project.name, project.type_))]));
    }
    Ok(project)
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let project = store_project(&ctx, input["projectId"].as_str().unwrap_or(""), true).await?;
    let current = store_of(&project.settings);
    let next = StoreSettings {
        product_ids: input.get("productIds").and_then(Value::as_array).cloned().unwrap_or_else(|| current.product_ids.clone()),
        collections: input.get("collections").and_then(Value::as_array).cloned().unwrap_or_else(|| current.collections.clone()),
    };
    let mut ids: Vec<String> = Vec::new();
    let named = next.product_ids.iter().chain(next.collections.iter().flat_map(|c| c.get("productIds").and_then(Value::as_array).map_or(&[][..], Vec::as_slice)));
    for id in named {
        let id = id.as_str().unwrap_or("").to_owned();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids.sort_by(|a, b| madops_base::json::js_cmp(a, b));
    for id in &ids {
        if catalogue_product(&ctx, id).await?.is_none() {
            return Err(not_found());
        }
    }
    let answer = json!({ "projectId": project.id, "productIds": next.product_ids, "cartUrl": null });
    if same_value(&next.to_json(), &current.to_json()) {
        return Ok(kept(&ctx, answer));
    }
    let mut settings = project.settings.as_object().cloned().unwrap_or_default();
    settings.insert("store".into(), next.to_json());
    set_settings(&ctx, db, &place, &project, &Value::Object(settings), &now_iso(&ctx)).await?;
    Ok(answer)
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let project = store_project(&ctx, input["projectId"].as_str().unwrap_or(""), false).await?;
    let store = store_of(&project.settings);
    Ok(json!({ "projectId": project.id, "productIds": store.product_ids, "collections": store.collections }))
}

fn in_stock(found: &Value) -> bool {
    let variants = found.get("variants").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    found.get("allowBackorders") == Some(&Value::Bool(true))
        || variants.is_empty()
        || variants.iter().any(|v| v.get("stock") == Some(&Value::Null) || v.get("stock").and_then(Value::as_f64).is_some_and(|s| s > 0.0))
}

async fn catalogue(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let project = store_project(&ctx, input["projectId"].as_str().unwrap_or(""), false).await?;
    let mut products: Vec<Map<String, Value>> = Vec::new();
    for id in store_of(&project.settings).product_ids {
        let Some(found) = catalogue_product(&ctx, id.as_str().unwrap_or("")).await? else { continue };
        let prices: Vec<Value> = found
            .get("prices")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter(|p| madops_base::js::truthy(p.get("active").unwrap_or(&Value::Null)))
            .map(|p| json!({ "id": p.get("id"), "amount": p.get("amount"), "recurring": p.get("recurring") }))
            .collect();
        if prices.is_empty() {
            continue;
        }
        let mut product = Map::new();
        product.insert("id".into(), found.get("id").cloned().unwrap_or(Value::Null));
        product.insert("name".into(), found.get("name").cloned().unwrap_or(Value::Null));
        product.insert("description".into(), found.get("description").cloned().unwrap_or(Value::Null));
        product.insert("prices".into(), Value::Array(prices));
        product.insert("inStock".into(), Value::Bool(in_stock(&found)));
        products.push(product);
    }
    if !products.is_empty() {
        let ids: Vec<Value> = products.iter().map(|p| p["id"].clone()).collect();
        if let CallResult::Ok { data, .. } = ctx.tools().call(REVIEW_SUMMARIES, json!({ "productIds": ids })).await? {
            let on = data.get("on") == Some(&Value::Bool(true));
            let summaries = data.get("summaries").and_then(Value::as_array).cloned().unwrap_or_default();
            for p in &mut products {
                let summary = summaries.iter().find(|x| x.get("productId") == p.get("id"));
                let reviews = if on {
                    json!({
                        "count": summary.and_then(|s| s.get("count")).filter(|c| !c.is_null()).cloned().unwrap_or(json!(0)),
                        "average": summary.and_then(|s| s.get("average")).cloned().unwrap_or(Value::Null),
                    })
                } else {
                    Value::Null
                };
                p.insert("reviews".into(), reviews);
            }
        }
    }
    Ok(json!({ "products": products }))
}

async fn sold_here(ctx: &Ctx, project_id: &str, product_id: &str) -> Result<(), Error> {
    let project = store_project(ctx, project_id, false).await?;
    if !store_of(&project.settings).product_ids.iter().any(|p| p.as_str() == Some(product_id)) {
        return Err(not_found());
    }
    if catalogue_product(ctx, product_id).await?.is_none() {
        return Err(not_found());
    }
    Ok(())
}

async fn reviews(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let project_id = input["projectId"].as_str().unwrap_or("");
    let product_id = input["productId"].as_str().unwrap_or("");
    sold_here(&ctx, project_id, product_id).await?;
    let mut asked = json!({ "productId": product_id, "limit": 10 });
    if let Some(order) = input.get("order").and_then(Value::as_str).filter(|o| !o.is_empty()) {
        asked["order"] = json!(order);
    }
    if let Some(cursor) = input.get("cursor").and_then(Value::as_str).filter(|c| !c.is_empty()) {
        asked["cursor"] = json!(cursor);
    }
    match ctx.tools().call(REVIEWS_PUBLISHED, asked).await? {
        CallResult::Err(error) => Err(error.into()),
        CallResult::Ok { data, .. } => store_reviews().parse(&data).map_err(|issues| Error::other(format!("{issues:?}"))),
    }
}

async fn review_photo(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let project_id = input["projectId"].as_str().unwrap_or("");
    let product_id = input["productId"].as_str().unwrap_or("");
    sold_here(&ctx, project_id, product_id).await?;
    match ctx.tools().call(REVIEW_PHOTO, json!({ "id": input["reviewId"], "productId": product_id, "publishedOnly": true })).await? {
        CallResult::Err(error) => Err(error.into()),
        CallResult::Ok { data, .. } => Ok(json!({ "contentBase64": data.get("contentBase64"), "width": data.get("width"), "height": data.get("height") })),
    }
}

pub fn tools() -> Vec<Tool> {
    let view = || Permission { module: MODULE, action: RoleAction::View };
    vec![
        record_tool(Tool {
            name: "sites.store.update",
            title: "Choose what a store sells",
            description: "Which catalogue products and collections a store shows, at once. Prices, stock and tax are read from the catalogue each time a page is viewed, never copied into the pages. A published store lists its products on its home page (the products component) and serves each at /products/<product id>; a product gone from the catalogue answers not found there.",
            input: z::object([
                ("projectId", ID.clone()),
                ("productIds", z::array(ID.clone()).max(500).optional()),
                ("collections", z::array(z::object([("name", z::string().trim().min(1).max(120)), ("productIds", z::array(ID.clone()).max(500))])).max(50).optional()),
            ]),
            output: z::object([("projectId", ID.clone()), ("productIds", z::array(ID.clone())), ("cartUrl", z::string().nullable())]),
            tables: vec!["sites_projects"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            includes: vec![PRODUCT_GET],
            examples: vec![json!({ "projectId": EXAMPLE_ID, "productIds": [EXAMPLE_ID] })],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.store.get",
            title: "Read what a store sells",
            description: "The catalogue products and collections a store shows, by id, as sites.store.update chose them. Their names, prices and stock are the catalogue's (payments.products.get), read at each view.",
            input: z::object([("projectId", ID.clone())]),
            output: z::object([("projectId", ID.clone()), ("productIds", z::array(ID.clone())), ("collections", z::array(z::object([("name", z::string()), ("productIds", z::array(ID.clone()))])))]),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({ "projectId": EXAMPLE_ID })],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.store.catalogue",
            title: "A store's products as the catalogue has them now",
            description: "The platform's own read for a published store's pages: each product the store shows that the catalogue still sells, with its active prices and whether it is in stock, read at the moment of the view.",
            input: z::object([("projectId", ID.clone())]),
            output: z::object([("products", z::array(store_product()))]),
            action_class: ActionClass::Read,
            permission: view(),
            principals: vec![PrincipalKind::System],
            platform_calls: vec![PRODUCT_GET, REVIEW_SUMMARIES],
            examples: vec![json!({ "projectId": EXAMPLE_ID })],
            handler: handler(catalogue),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.store.reviews",
            title: "A store product's published reviews",
            description: "The platform's own read for a published store's product page: the product's published reviews and their figures as Payments has them now, in the order asked (newest, oldest, highest, lowest), a page at a time, and the address of its review form while anyone may review it. Only for a product the store sells.",
            input: z::object([("projectId", ID.clone()), ("productId", ID.clone()), ("order", z::enumeration(&REVIEW_ORDER).optional()), ("cursor", z::string().max(500).optional())]),
            output: store_reviews(),
            action_class: ActionClass::Read,
            permission: view(),
            principals: vec![PrincipalKind::System],
            platform_calls: vec![PRODUCT_GET, REVIEWS_PUBLISHED],
            examples: vec![json!({ "projectId": EXAMPLE_ID, "productId": EXAMPLE_ID })],
            handler: handler(reviews),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.store.review-photo",
            title: "A store product review's picture",
            description: "The platform's own read for a published store's product page: a published review's picture of a product the store sells, as a JPEG in base64.",
            input: z::object([("projectId", ID.clone()), ("productId", ID.clone()), ("reviewId", ID.clone())]),
            output: z::object([("contentBase64", z::string()), ("width", z::number().int()), ("height", z::number().int())]),
            action_class: ActionClass::Read,
            permission: view(),
            principals: vec![PrincipalKind::System],
            platform_calls: vec![PRODUCT_GET, REVIEW_PHOTO],
            examples: vec![json!({ "projectId": EXAMPLE_ID, "productId": EXAMPLE_ID, "reviewId": EXAMPLE_ID })],
            handler: handler(review_photo),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
