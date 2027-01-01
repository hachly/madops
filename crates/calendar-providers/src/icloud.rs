// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::error::Error;
use madops_base::identity::crypto::sha256_hex;
use madops_base::js::date_parse;
use madops_base::seams::calendar_providers::{CopyChange, OurEvent, OutsideCalendar, OutsideEvent, Pushed};
use madops_base::seams::networks::{
    Method::{self, *},
    TroubleKind,
};
use madops_base::shared::html_text::{HtmlElement, HtmlNode, parse_xml, text_content};
use madops_base::shared::js::{is_space, trim};
use madops_base::urls::url_join;
use serde_json::{Value, json};

use crate::http::{Events, auth, basic, big, refused, trouble};
use crate::{Access, Driver, Result, ical};

const ROOT: &str = "https://caldav.icloud.com/";
const NS: &str = r#"xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:cs="http://calendarserver.org/ns/""#;
pub static HOSTS: LazyLock<Vec<String>> =
    LazyLock::new(|| std::iter::once("caldav.icloud.com".into()).chain((1..=250).map(|i| format!("p{i:02}-caldav.icloud.com"))).collect());

fn named<'a>(nodes: &'a [HtmlNode], name: &str) -> Vec<&'a HtmlElement> {
    let mut stack: Vec<_> = nodes.iter().rev().collect();
    let mut found = Vec::new();
    while let Some(node) = stack.pop() {
        if let HtmlNode::Element(e) = node {
            if e.name.rsplit(':').next().is_some_and(|n| n.eq_ignore_ascii_case(name)) {
                found.push(e)
            }
            stack.extend(e.children.iter().rev());
        }
    }
    found
}

fn text(element: Option<&HtmlElement>) -> String {
    element.map(|e| trim(&text_content(&e.children)).to_owned()).unwrap_or_default()
}

fn child<'a>(e: &'a HtmlElement, name: &str) -> Option<&'a HtmlElement> {
    named(&e.children, name).into_iter().next()
}

struct Response {
    href: String,
    principal: String,
    home: String,
    addresses: Vec<String>,
    calendar: bool,
    shared: bool,
    name: String,
    tag: String,
    data: String,
}

fn responses(xml: &str) -> Vec<Response> {
    let doc = parse_xml(xml);
    named(&doc, "response")
        .into_iter()
        .map(|r| {
            let props: Vec<_> = named(&r.children, "propstat")
                .into_iter()
                .filter(|p| text(child(p, "status")).split(is_space).any(|s| s == "200"))
                .flat_map(|p| named(&p.children, "prop"))
                .collect();
            let prop = |name: &str| props.iter().find_map(|p| child(p, name));
            let calendar = prop("resourcetype").and_then(|t| child(t, "calendar")).is_some()
                && prop("supported-calendar-component-set")
                    .is_none_or(|set| named(&set.children, "comp").iter().any(|c| c.attr("name").is_some_and(|s| s.eq_ignore_ascii_case("VEVENT"))));
            Response {
                href: text(child(r, "href")),
                principal: text(prop("current-user-principal").and_then(|p| child(p, "href"))),
                home: text(prop("calendar-home-set").and_then(|p| child(p, "href"))),
                addresses: prop("calendar-user-address-set").map(|p| named(&p.children, "href").into_iter().map(|e| ical::bare_address(&text(Some(e)))).collect()).unwrap_or_default(),
                calendar,
                shared: prop("resourcetype").and_then(|t| child(t, "shared")).is_some(),
                name: text(prop("displayname")),
                tag: text(prop("getctag")),
                data: text(prop("calendar-data")),
            }
        })
        .collect()
}

fn absolute(href: &str, base: &str) -> Result<String> {
    url_join(base, href).ok_or_else(|| Error::other("Invalid URL").into())
}

fn resource(cal: &str, id: &str) -> Result<String> {
    let base = if cal.ends_with('/') { cal.into() } else { format!("{cal}/") };
    absolute(&format!("{}.ics", &sha256_hex(id)[..32]), &base)
}

impl Driver {
    async fn dav(&self, method: Method, url: &str, header: &str, depth: &str, body: String, what: &str) -> Result<Vec<Response>> {
        let mut call = big(auth(method, url, header));
        call.headers.push(("depth".into(), depth.into()));
        call.headers.push(("content-type".into(), "application/xml; charset=utf-8".into()));
        call.bytes = Some(format!(r#"<?xml version="1.0" encoding="utf-8"?>{body}"#).into_bytes());
        let answer = self.send(call).await?;
        if answer.status != 207 {
            return Err(trouble(&answer, what, None));
        }
        Ok(responses(&answer.text()))
    }

    async fn principal(&self, header: &str) -> Result<String> {
        let props = format!("<d:propfind {NS}><d:prop><d:current-user-principal/></d:prop></d:propfind>");
        let found = self.dav(Propfind, ROOT, header, "0", props, "iCloud principal").await?;
        let principal =
            found.first().map(|r| r.principal.as_str()).filter(|s| !s.is_empty()).ok_or_else(|| refused("iCloud named no account for this Apple ID"))?;
        absolute(principal, ROOT)
    }

    async fn addresses(&self, header: &str) -> Result<Vec<String>> {
        let props = format!("<d:propfind {NS}><d:prop><c:calendar-user-address-set/></d:prop></d:propfind>");
        let found = self.dav(Propfind, &self.principal(header).await?, header, "0", props, "iCloud addresses").await?;
        Ok(found.into_iter().flat_map(|r| r.addresses).collect())
    }

    pub async fn icloud_login(&self, apple_id: &str, password: &str) -> Result<(String, String)> {
        let header = basic(trim(apple_id), trim(password));
        let url = self.principal(&header).await?;
        let props = format!("<d:propfind {NS}><d:prop><c:calendar-home-set/></d:prop></d:propfind>");
        let found = self.dav(Propfind, &url, &header, "0", props, "iCloud calendar home").await?;
        let home = found.first().map(|r| r.home.as_str()).filter(|s| !s.is_empty()).ok_or_else(|| refused("iCloud named no calendars for this Apple ID"))?;
        let home = absolute(home, &url)?;
        Ok((url, home))
    }

    pub fn icloud_access(&self, sealed: &str) -> Result<Access> {
        let login: Value = serde_json::from_str(sealed).map_err(|e| Error::other(e.to_string()))?;
        let header = basic(trim(login["appleId"].as_str().unwrap_or_default()), trim(login["password"].as_str().unwrap_or_default()));
        if let Some(home) = login["home"].as_str() {
            self.homes.lock().unwrap().insert(header.clone(), home.into());
        }
        Ok(Access { header, until: i64::MAX, rotated: None })
    }

    async fn collections(&self, header: &str) -> Result<Vec<(OutsideCalendar, String)>> {
        let home = self.homes.lock().unwrap().get(header).cloned().ok_or_else(|| refused("iCloud sign-in has no calendar home"))?;
        let props =
            format!("<d:propfind {NS}><d:prop><d:resourcetype/><d:displayname/><cs:getctag/><c:supported-calendar-component-set/></d:prop></d:propfind>");
        let found = self.dav(Propfind, &home, header, "1", props, "iCloud calendars").await?;
        let mut out = Vec::new();
        for r in found.into_iter().filter(|r| r.calendar) {
            let id = absolute(&r.href, &home)?;
            let name = if r.name.is_empty() { "Calendar".into() } else { r.name };
            out.push((OutsideCalendar { id, name, own: !r.shared }, r.tag));
        }
        out.sort_by_key(|(calendar, _)| !calendar.own);
        out.truncate(100);
        Ok(out)
    }

    pub async fn icloud_calendars(&self, header: &str) -> Result<Vec<OutsideCalendar>> {
        Ok(self.collections(header).await?.into_iter().map(|(calendar, _)| calendar).collect())
    }

    pub async fn icloud_tags(&self, header: &str) -> Result<Value> {
        let mut tags = json!({});
        for (cal, tag) in self.collections(header).await? {
            tags[cal.id] = Value::String(tag)
        }
        Ok(tags)
    }

    pub async fn icloud_read(&self, header: &str, ids: &[String], from: &str, to: &str) -> Result<Vec<OutsideEvent>> {
        let from = date_parse(from).ok_or_else(|| Error::other("Invalid time value"))?;
        let to = date_parse(to).ok_or_else(|| Error::other("Invalid time value"))?;
        let range = format!(r#"start="{}" end="{}""#, ical::utc(from), ical::utc(to));
        let mut out = Events::default();
        let mut person = None;
        for cal in ids {
            let body = format!(
                r#"<c:calendar-query {NS}><d:prop><c:calendar-data><c:expand {range}/></c:calendar-data></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"><c:time-range {range}/></c:comp-filter></c:comp-filter></c:filter></c:calendar-query>"#
            );
            let found = match self.dav(Report, cal, header, "1", body, "iCloud events").await {
                Err(e) if e.kind() == Some(TroubleKind::Gone) => continue,
                found => found?,
            };
            for mut r in found {
                if ical::declined(&r.data) {
                    if person.is_none() {
                        person = Some(self.addresses(header).await?);
                    }
                    r.data = ical::without_declined(&r.data, person.as_deref().unwrap_or_default());
                }
                for event in ical::events(&r.data, from, to) {
                    let href = absolute(&r.href, cal)?;
                    let (start, end) = event.times();
                    if event.ours {
                        if event.moved {
                            out.add(&href, cal, start, end, None, Some(CopyChange::Moved))
                        }
                    } else if !event.free {
                        out.add(&format!("{href}#{}", event.instance), cal, start, end, event.summary.as_deref(), None);
                    }
                }
            }
        }
        Ok(out.all())
    }

    pub async fn icloud_push(&self, header: &str, cal: &str, event: &OurEvent) -> Result<Pushed> {
        let url = resource(cal, &event.our_id)?;
        let mut call = auth(Put, &url, header);
        call.headers.push(("content-type".into(), "text/calendar; charset=utf-8".into()));
        call.bytes = Some(ical::vevent(event, self.p.now())?.into_bytes());
        self.api(call, "iCloud event", &[]).await?;
        Ok(Pushed { event_id: url })
    }

    pub async fn icloud_remove(&self, header: &str, cal: &str, our_id: &str) -> Result<()> {
        self.api(auth(Delete, resource(cal, our_id)?, header), "iCloud event delete", &[404]).await?;
        Ok(())
    }
}
