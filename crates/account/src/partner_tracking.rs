// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use axum::http::Method;
use madops_base::Platform;
use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Param, Row};
use madops_base::error::Error;
use madops_base::front::{Answer, Incoming, Reply, routes::{AsyncHostTest, routes}};
use madops_base::identity::{ProxyTrust, edge_place, request::js_host, request_origin};
use madops_base::ids::random_uuid;
use madops_base::record::{db_of, invalid, json_object, not_found, one};
use madops_base::runtime::CallOptions;
use madops_base::shared::qr_matrix;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{
    ActionClass, CopyRule, Permission, RoleAction, Surface, Tool, UndoRule, handler,
};
use madops_base::url::Url;
use madops_base::user_agent::{is_mail_scanner, parse_agent};
use madops_base::z;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::shapes::{account_tool, defaults, id};
use crate::tools::text;

const VISIT: &str = "accounts.partner-visits.record";

pub async fn attribute(input: &Value, ctx: &Ctx) -> Result<(), Error> {
    let params = [
        "referralCode",
        "referralClick",
        "recruitClick",
        "discountCode",
        "planId",
    ]
    .map(|field| Param::from_value(&input[field]));
    if params[..4].iter().all(|p| matches!(p, Param::Null)) {
        return Ok(());
    }
    let r = one(
        db_of(ctx)?,
        "SELECT partners.on_signup($1,$2,$3,$4,$5) AS result",
        &params,
    )
    .await?
    .ok_or_else(not_found)?;
    match r.string("result").as_str() {
        "recorded" => {
            ctx.activity.event(BusinessEventInput::new(
                "accounts.partner-introduction.recorded",
                json_object(&json!({"accountId":ctx.tenant.account_id})),
            ));
            Ok(())
        }
        "none" => Ok(()),
        "conflictingCodes" => Err(invalid(
            "referralCode",
            "The referral and discount codes belong to different partners. Remove one code to continue.",
        )
        .into()),
        "referralCode" => Err(invalid(
            "referralCode",
            "That referral code isn't available. Check the code or leave it blank.",
        )
        .into()),
        _ => Err(invalid(
            "discountCode",
            "That discount is no longer available for this Plan. Check the code or leave it blank.",
        )
        .into()),
    }
}

async fn record(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let params = [
        "partnerCampaignId",
        "visitor",
        "kind",
        "country",
        "device",
        "source",
    ]
    .map(|field| Param::from_value(&input[field]));
    let row = one(
        db_of(&ctx)?,
        "INSERT INTO partners.landing(campaign_id,visitor,kind,country,device,source) VALUES($1,$2,$3,$4,$5,$6) RETURNING id",
        &params,
    )
    .await?;
    let visit_id = row.and_then(|r| r.str("id")).ok_or_else(not_found)?;
    ctx.activity.event(BusinessEventInput::new(
        "accounts.partner-visit.recorded",
        json_object(&json!({"id":visit_id,"campaignId":input["partnerCampaignId"],"kind":input["kind"]})),
    ));
    Ok(json!({"id":visit_id}))
}

pub fn tool() -> Tool {
    account_tool(Tool {
        name: VISIT,
        title: "Count a partner link opening",
        description: "The installation's link service counts a click, a direct landing (both a click and a view), or a page view for a partner campaign. Excludes previews and mail scanners.",
        input: z::object([
            ("partnerCampaignId", id()),
            ("visitor", id()),
            ("kind", z::enumeration(&["click", "landing", "view"])),
            ("country", z::string().max(2).nullable()),
            ("device", z::string().max(16)),
            ("source", z::string().max(253)),
        ]),
        output: z::object([("id", id())]),
        tables: vec!["partners.visits"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An opening happened and belongs to its original campaign."),
        principals: vec![PrincipalKind::Visitor],
        permission: Permission {
            module: "users",
            action: RoleAction::View,
        },
        copy: CopyRule::not_applicable("Traffic belongs to the installation's partner."),
        examples: vec![
            json!({"partnerCampaignId":"00000000-0000-4000-8000-000000000001","visitor":"00000000-0000-4000-8000-000000000002","kind":"click","country":"GB","device":"mobile","source":"example.com"}),
        ],
        handler: handler(record),
        ..defaults()
    })
}

fn approved(value: &str, settings: &Value) -> Option<Url> {
    let u = Url::parse(value).ok()?;
    if u.scheme() != "https" || !u.username().is_empty() || u.password().is_some() {
        return None;
    }
    ["siteUrl", "signupUrl"]
        .iter()
        .any(|field| {
            text(settings, field)
                .and_then(|s| Url::parse(s).ok())
                .is_some_and(|s| u.origin() == s.origin())
        })
        .then_some(u)
}

fn slug(value: &str) -> bool {
    (2..=63).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn landing_url(mut url: Url, kind: &str, code: &str, campaign: &str, click: Option<&str>) -> Url {
    let kept = url
        .query_pairs()
        .filter(|(k, _)| {
            !matches!(
                &**k,
                "ref" | "recruiter" | "sub" | "mp_click" | "mp_recruit"
            )
        })
        .into_iter()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect::<Vec<_>>();
    url.query_pairs_mut()
        .clear()
        .extend_pairs(kept)
        .append_pair(
            if kind == "recruit" {
                "recruiter"
            } else {
                "ref"
            },
            code,
        )
        .append_pair("sub", campaign);
    if let Some(id) = click {
        url.query_pairs_mut().append_pair(
            if kind == "recruit" {
                "mp_recruit"
            } else {
                "mp_click"
            },
            id,
        );
    }
    url
}

fn source(input: &str) -> String {
    Url::parse(input)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .and_then(|url| url.domain().filter(|s| s.len() <= 253).map(str::to_owned))
        .unwrap_or_else(|| "direct".to_owned())
}

async fn resolve(
    platform: &Platform,
    code: &str,
    campaign: &str,
    kind: &str,
    click: Option<&str>,
) -> Result<Option<Row>, Error> {
    let args = [
        Param::from(code),
        Param::from(campaign),
        Param::from(kind),
        Param::from(click),
    ];
    platform.database.system(|db|async move {
        Ok(db.query_opt(
            "SELECT c.id,c.partner_id,c.destination,c.slug,c.kind,p.code,s.data,v.visitor
             FROM partners.campaigns c
             JOIN partners.partners p ON p.account_id=c.partner_id
             JOIN partners.settings s ON s.id
             LEFT JOIN partners.visits v ON v.id=$4 AND v.kind='click' AND v.campaign_id=c.id
             WHERE p.status='active' AND coalesce(s.data->>'mode','local') IN ('both','local')
               AND (c.kind<>'recruit' OR p.terms->>'canRecruit'='true')
               AND (CASE WHEN $4 IS NOT NULL THEN v.at >= now() - make_interval(days=>least(365,greatest(1,coalesce((s.data->>'windowDays')::int,90))))
                         ELSE NOT c.archived AND CASE WHEN $3='' THEN c.slug=$2
                           ELSE p.code=$1 AND c.kind=$3 AND ($2='' OR c.slug=$2) END END)
             ORDER BY (c.slug=p.code) DESC,c.created_at,c.id LIMIT 1", &args).await?)
    }).await
}

fn no_tracking(request: &Incoming) -> bool {
    let agent = request.header("user-agent").unwrap_or_default();
    request.method == Method::HEAD
        || request.header("dnt").as_deref() == Some("1")
        || request.header("sec-gpc").as_deref() == Some("1")
        || agent.is_empty()
        || is_mail_scanner(&agent)
        || ["purpose", "sec-purpose"]
            .iter()
            .any(|n| request.header(n).is_some_and(|v| v.contains("prefetch")))
}

fn visitor_token(value: Option<&str>) -> Option<String> {
    Some(Uuid::parse_str(value?).ok()?.to_string())
}

async fn serve(platform: Platform, req: Incoming) -> Result<Answer, Error> {
    let mut out = Reply::default();
    out.header("cache-control", "no-store");
    out.header("referrer-policy", "no-referrer");
    out.header("x-content-type-options", "nosniff");
    out.header("x-robots-tag", "noindex, nofollow");
    let trust = platform.seams.find::<ProxyTrust>().unwrap_or_default();
    let origin = request_origin(&req, &trust);
    let host = origin
        .as_ref()
        .map(|o| o.host.clone())
        .unwrap_or_else(|| js_host(&req.url));
    let direct = req.method == Method::POST;
    let mut input = Value::Null;
    if direct {
        let Some(body) = req.body.as_ref().filter(|b| b.len() <= 1200) else {
            return Ok(out.empty(400));
        };
        let Ok(parsed) = serde_json::from_slice::<Value>(body) else {
            return Ok(out.empty(400));
        };
        input = parsed;
    }
    let path = req
        .url
        .path()
        .strip_prefix("/r/")
        .unwrap_or("")
        .trim_end_matches('/');
    let qr = path.ends_with("/qr.svg");
    let code = text(&input, "code")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let campaign = if direct {
        text(&input, "sub").unwrap_or_default()
    } else {
        path.strip_suffix("/qr.svg").unwrap_or(path)
    }
    .to_ascii_lowercase();
    let click = visitor_token(text(&input, "click"));
    let kind = if !direct {
        ""
    } else if input["recruit"] == true {
        "recruit"
    } else {
        "referral"
    };
    if click.is_none()
        && ((!direct && !slug(&campaign))
            || (direct && (!slug(&code) || (!campaign.is_empty() && !slug(&campaign)))))
    {
        return Ok(out.empty(404));
    }
    let Some(row) = resolve(&platform, &code, &campaign, kind, click.as_deref()).await? else {
        return Ok(out.empty(404));
    };
    let settings = row.value("data");
    let signup_host = is_signup_host(&platform, &host);
    if !serves_link(&settings, &host, signup_host) && !(direct && signup_host) {
        return Ok(out.empty(404));
    }
    let Some(dest) = approved(&row.string("destination"), &settings) else {
        return Ok(out.empty(404));
    };
    if direct {
        let Some(from) = req.header("origin") else {
            return Ok(out.empty(403));
        };
        if approved(&from, &settings).is_none()
            && !(signup_host && from == format!("https://{host}"))
        {
            return Ok(out.empty(403));
        }
        out.header("access-control-allow-origin", from);
        out.header("vary", "Origin");
    }
    if qr {
        let Some(matrix) = qr_matrix::encode(&format!("https://{host}/r/{campaign}"), false) else {
            return Ok(out.empty(400));
        };
        out.header("content-security-policy", "default-src 'none'");
        return Ok(out.body(
            200,
            Some("image/svg+xml"),
            qr_matrix::svg(&matrix, "#000000", "#ffffff"),
        ));
    }
    let mut token = click.clone();
    if !no_tracking(&req) {
        let visitor = row
            .str("visitor")
            .or_else(|| visitor_token(text(&input, "visitor")))
            .unwrap_or_else(random_uuid);
        let agent = req.header("user-agent").unwrap_or_default();
        let device = parse_agent(&agent).platform.unwrap_or("other");
        let place = edge_place(&req, &trust);
        let via = if direct {
            text(&input, "source").map(str::to_owned)
        } else {
            req.header("referer")
        };
        let data = json!({"partnerCampaignId":row.string("id"),"visitor":visitor,"kind":if !direct{"click"}else if click.is_some(){"view"}else{"landing"},"country":place.country,"device":device,"source":source(via.as_deref().unwrap_or(""))});
        let tenant = TenantContext::new(
            row.string("partner_id"),
            None,
            Principal::new(PrincipalKind::Visitor, format!("host:partner-link:{}", Uuid::new_v4().simple())),
            1,
        );
        let mut call = CallOptions::new(tenant, Surface::Rest);
        call.client_address = origin.and_then(|o| o.client_address);
        let result = platform.runtime().run(VISIT, data, call).await;
        let Some(answer) = result.data() else {
            return Ok(out.empty(404));
        };
        if token.is_none() {
            token = text(answer, "id").map(str::to_owned)
        }
        if direct {
            return Ok(out.json(200,&json!({"click":token,"visitor":visitor,"kind":row.string("kind"),"windowDays":settings["windowDays"]})));
        }
    }
    if direct {
        return Ok(out.empty(204));
    }
    // A link on the sign-up host can survive a trip through a separate site
    // even if that site has no tracker. Never set a parent-domain cookie.
    if signup_host && let Some(id) = &token {
        let name = if row.string("kind") == "recruit" { "recruit" } else { "referral" };
        let ttl = settings["windowDays"].as_u64().unwrap_or(90).clamp(1,365)*86_400;
        out.header("set-cookie", format!("__Host-madops-{name}={id}; Path=/; Max-Age={ttl}; Secure; SameSite=Lax"));
    }
    let url = landing_url(
        dest,
        &row.string("kind"),
        &row.string("code"),
        &campaign,
        token.as_deref(),
    );
    out.header("location", url.to_string());
    Ok(out.empty(302))
}

fn serves_link(settings: &Value, host: &str, signup_host: bool) -> bool {
    if let Some(configured) = text(settings, "linkHost").filter(|h| !h.is_empty()) {
        return configured.eq_ignore_ascii_case(host);
    }
    signup_host && text(settings, "signupUrl")
        .and_then(|value| Url::parse(value).ok())
        .is_some_and(|url| url.scheme() == "https" && js_host(&url).eq_ignore_ascii_case(host))
}

fn is_signup_host(platform: &Platform, host: &str) -> bool {
    platform.settings().is_ok_and(|settings| settings.signup_hosts.iter().any(|h| h.eq_ignore_ascii_case(host)))
}

// Only claim routes on their designated hosts. A 404 returned by a handler
// would already have displaced a customer's published file at the same path.
fn tracking_host(platform: &Platform, signup: bool) -> AsyncHostTest {
    let platform = platform.clone();
    Arc::new(move |host| {
        let platform = platform.clone();
        Box::pin(async move {
            let signup_host = is_signup_host(&platform, &host);
            if signup && signup_host {
                return true;
            }
            platform.database.system(|db| async move {
                let row = db.query_opt("SELECT data FROM partners.settings WHERE id AND coalesce(data->>'mode','local') IN ('both','local')", &[]).await?;
                Ok(row.is_some_and(|r| serves_link(&r.value("data"), &host, signup_host)))
            }).await.unwrap_or(false)
        })
    })
}

pub fn routes_for(platform: &Platform) -> axum::Router {
    let tracker = tracking_host(platform, true);
    let link = tracking_host(platform, false);
    let mut table = routes(platform).on_dynamic_host(Method::GET, "/partner.js", tracker.clone(), |_| async move {
        let mut reply = Reply::default();
        reply.header("cache-control", "public,max-age=300");
        reply.header("x-content-type-options", "nosniff");
        reply.header("cross-origin-resource-policy", "cross-origin");
        reply.body(
            200,
            Some("application/javascript; charset=utf-8"),
            include_bytes!("partner.js").to_vec(),
        )
    });
    for (method, path, host) in [
        (Method::GET, "/r/:slug", link.clone()),
        (Method::GET, "/r/:slug/", link.clone()),
        (Method::GET, "/r/:slug/qr.svg", link),
        (Method::POST, "/partner/visit", tracker),
    ] {
        let p = platform.clone();
        table = table.on_dynamic_host(method, path, host, move |req| {
            let p = p.clone();
            async move {
                serve(p, req)
                    .await
                    .unwrap_or_else(|_| Reply::default().empty(500))
            }
        });
    }
    table.done()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn approved_redirects_only() {
        let settings = json!({"siteUrl":"https://brand.example","signupUrl":"https://app.brand.example/sign-up"});
        assert!(approved("https://app.brand.example/sign-up", &settings).is_some());
        for bad in [
            "http://brand.example",
            "https://brand.example.bad/",
            "https://other@brand.example",
            "data:text/html,x",
            "/foo",
        ] {
            assert!(approved(bad, &settings).is_none());
        }
    }
    #[test]
    fn redirect_removes_conflicting_tags_and_preserves_other_parameters() {
        let dest =
            Url::parse("https://example.net/a?x=1&ref=bad&ref=evil&mp_click=oops&recruiter=x#demo")
                .unwrap();
        assert_eq!(
            landing_url(dest, "recruit", "agency", "youtube", Some("token")).as_str(),
            "https://example.net/a?x=1&recruiter=agency&sub=youtube&mp_recruit=token#demo"
        );
        assert_eq!(
            source("https://example.net/personal/path?mail=private"),
            "example.net"
        );
        assert_eq!(source("https://127.0.0.1/path"), "direct");
    }
}
