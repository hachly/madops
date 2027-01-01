// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod layout;
mod marks;

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::LazyLock;

use lol_html::html_content::ContentType;
use lol_html::{RewriteStrSettings, element, rewrite_str};
use madops_base::error::Error;
use madops_base::json::{JsonObject, js_number};
use madops_base::record::merge::address_words;
use madops_base::record::{MergeSpot, fill_merge_fields};
use madops_base::seams::declared::sites::Filled;
use madops_base::seams::pages::{Component, Document, EmailOptions, Fill, Kind, PropType, RenderError, RenderedEmail, Tokens, style_safe};
use madops_base::shared::words::written_right_to_left;
use madops_base::shared::{EMAIL_LOOK as L, escape_html as esc, figures_kept, html_text::{body_end, email_text}, js};
use regex::Regex;
use serde_json::Value;

use crate::clean::{clean_email_html, clean_html};
use crate::fill::{fill_body, spot};
use layout::{Column, Image, Layout, Screen, Social};
use marks::{link, merged};

fn string(value: Option<&Value>, fallback: &str) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(n)) => n.as_f64().map(js_number).unwrap_or_else(|| fallback.to_owned()),
        _ => fallback.to_owned(),
    }
}

fn button_words(value: Option<&Value>, fallback: &str) -> String {
    Some(string(value, "")).filter(|words| !js::trim(words).is_empty()).unwrap_or_else(|| fallback.to_owned())
}

fn number(value: Option<&Value>, fallback: u32, min: u32, max: u32) -> u32 {
    value.and_then(Value::as_f64).map_or(fallback, |n| (n.round() as u32).clamp(min, max))
}

fn colour(value: Option<&Value>, fallback: &str) -> String {
    value.filter(|v| style_safe(PropType::Colour, None, v)).and_then(Value::as_str).map_or_else(|| fallback.to_owned(), |s| js::trim(s).to_ascii_lowercase())
}

fn lines(text: &str) -> String {
    esc(text).replace("\r\n", "\n").replace('\n', "<br>")
}

fn plain(html: &str) -> Result<String, Error> {
    email_text(html).map_err(|err| Error::other(err.0))
}

fn items(value: Option<&Value>) -> impl Iterator<Item = &JsonObject> {
    value.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_object)
}

fn alignment<'a>(props: &'a JsonObject, fallback: &'a str) -> &'a str {
    props.get("align").and_then(Value::as_str).filter(|a| matches!(*a, "left" | "center" | "right")).unwrap_or(fallback)
}

fn padding(props: &JsonObject, [v, h]: [u32; 2]) -> [u32; 2] {
    [number(props.get("padding"), v, 0, 200), h]
}

fn screen(props: &JsonObject, fallback: Screen) -> Screen {
    match props.get("show").and_then(Value::as_str) {
        Some("desktop") => Screen::Desktop,
        Some("phone") => Screen::Phone,
        _ => fallback,
    }
}

fn column_widths(columns: &[Filled]) -> Vec<Option<u32>> {
    let mut widths = columns
        .iter()
        .map(|col| {
            if col.type_ != "column" {
                return None;
            }
            col.props.get("width").and_then(Value::as_f64).filter(|w| (1.0..=100.0).contains(w)).map(|w| w.round() as u32)
        })
        .collect::<Vec<_>>();
    let unset = widths.iter().filter(|w| w.is_none()).count() as u32;
    if unset == 0 || unset as usize == columns.len() {
        return widths;
    }
    let left = 100_u32.saturating_sub(widths.iter().flatten().sum::<u32>());
    if left < unset {
        return vec![None; columns.len()];
    }
    let mut extra = left % unset;
    for w in &mut widths {
        if w.is_none() {
            *w = Some(left / unset + u32::from(extra > 0));
            extra = extra.saturating_sub(1);
        }
    }
    widths
}

fn raw_props<'a>(components: &'a [Component], path: &str, out: &mut HashMap<String, &'a JsonObject>) {
    for (i, c) in components.iter().enumerate() {
        let at = format!("{path}.{i}");
        if let Some(props) = &c.props {
            out.insert(at.clone(), props);
        }
        if let Some(children) = &c.children {
            raw_props(children, &format!("{at}.children"), out);
        }
    }
}

#[derive(Clone, Copy)]
struct Look<'a> {
    bg: &'a str,
    pad: u32,
    screen: Screen,
}

struct Email<'a> {
    raw: HashMap<String, &'a JsonObject>,
    tokens: &'a Tokens,
    fill: &'a dyn Fill,
    layout: Layout,
    text: Vec<String>,
    code: Option<&'a str>,
}

impl Email<'_> {
    fn fill(&self, text: &str) -> String {
        fill_merge_fields(text, &|field, at| self.fill.value(field, &spot(at)), MergeSpot::default())
    }

    fn body_font(&self) -> &str {
        self.tokens.font_body.as_deref().unwrap_or(L.fallback.font)
    }

    fn text_colour(&self) -> &str {
        self.tokens.colour_text.as_deref().unwrap_or(L.fallback.text)
    }

    fn button(&self, props: &JsonObject, href: Option<&str>, content: &str, ink: &str) -> String {
        let bg = colour(props.get("background"), self.tokens.colour_primary.as_deref().unwrap_or(L.fallback.primary));
        layout::button(content, href, self.body_font(), ink, &bg)
    }

    fn paragraph(&mut self, text: String) {
        self.text.push(text);
        self.text.push(String::new());
    }

    fn content(&mut self, c: &Filled, col: &mut Column) -> Result<(), Error> {
        let drawn = col.len();
        let written = self.text.len();
        self.block(c, col)?;
        if col.len() == drawn {
            self.text.truncate(written);
        }
        Ok(())
    }

    fn block(&mut self, c: &Filled, col: &mut Column) -> Result<(), Error> {
        let p = &c.props;
        let raw = self.raw.get(&c.path).copied();
        let original = |name: &str| raw.and_then(|props| props.get(name)).and_then(Value::as_str);
        let href = || link(&string(p.get("href"), ""), original("href").is_some_and(merged));
        let text = |fallback: &str| string(p.get("text"), fallback);
        let align = |fallback: &'static str| alignment(p, fallback);
        let start = self.layout.start();
        let show = screen(p, Screen::Both);
        let text_pad = padding(p, L.padding.text);
        let text_colour = colour(p.get("colour"), self.text_colour());
        match c.type_.as_str() {
            "heading" => {
                let level = number(p.get("level"), 1, 1, 3);
                let size = L.heading.sizes[level as usize - 1];
                let words = text("");
                let inner = format!(r#"<h{level} style="margin:0;font-size:{size}px;font-weight:bold;line-height:{}">{}</h{level}>"#, L.heading.line_height, lines(&words));
                self.paragraph(words);
                let font = string(p.get("font"), self.tokens.font_heading.as_deref().unwrap_or(L.fallback.font));
                let align = align(start);
                col.push(show, "ps-text ps-heading", align, Some(text_pad), layout::text(&inner, &font, size, true, align, &text_colour));
            }
            "text" | "footer" => {
                let words = text("");
                let footer = c.type_ == "footer";
                if footer && words.is_empty() {
                    return Ok(());
                }
                let html = if p.get("marks") == Some(&Value::Bool(true)) {
                    let html = marks::html(original("text").unwrap_or(&words), self.fill);
                    self.paragraph(plain(&html)?);
                    html
                } else {
                    let html = lines(&words);
                    self.paragraph(words);
                    html
                };
                let font = string(p.get("font"), self.body_font());
                let (class, size, colour, align) =
                    if footer { ("ps-text ps-muted", L.footer.size, L.footer.colour, align("center")) } else { ("ps-text", L.text.size, text_colour.as_str(), align(start)) };
                col.push(show, class, align, Some(text_pad), layout::text(&html, &font, size, false, align, colour));
            }
            "button" => {
                let href = href();
                let words = button_words(p.get("text"), &href.as_deref().map(address_words).unwrap_or_default());
                self.paragraph(href.as_ref().map_or_else(|| words.clone(), |url| format!("{words}: {url}")));
                col.push(show, "ps-button-cell", align(start), Some(padding(p, L.padding.button)), self.button(p, href.as_deref(), &esc(&words), &colour(p.get("colour"), L.button.colour)));
            }
            "image" | "logo" | "video-link" => {
                let logo = c.type_ == "logo";
                let video = c.type_ == "video-link";
                let src = link(&string(p.get("src"), ""), false).or_else(|| if logo { self.tokens.logo.as_deref().and_then(|url| link(url, false)) } else { None });
                let href = href();
                let alt = string(
                    p.get("alt"),
                    if logo {
                        "Logo"
                    } else if video {
                        "Play the video"
                    } else {
                        ""
                    },
                );
                let label = button_words(p.get("label"), "Play the video");
                if video {
                    self.paragraph(href.as_ref().map_or_else(|| format!("[{alt}]"), |url| format!("{label}: {url}")));
                } else if logo || !alt.is_empty() || href.is_some() {
                    let words = if !alt.is_empty() || logo { format!("[{alt}]") } else { String::new() };
                    self.paragraph([words.as_str(), href.as_deref().unwrap_or("")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" "));
                }
                if let Some(src) = src.as_deref().filter(|src| web(src)) {
                    let width = number(p.get("width"), if logo { L.logo_width } else { L.width }, 1, L.width);
                    col.image(show, if logo { align("center") } else { "center" }, padding(p, L.padding.image), Image { src, alt: &alt, width, href: href.as_deref() });
                }
                if video && href.is_some() {
                    col.push(show, "ps-button-cell", "center", Some(L.padding.button), self.button(p, href.as_deref(), &format!("&#9654;&nbsp;{}", esc(&label)), L.button.colour));
                }
            }
            "divider" => {
                self.paragraph("---".into());
                let pad = padding(p, L.padding.divider);
                let colour = colour(p.get("colour"), self.tokens.colour_accent.as_deref().unwrap_or(L.fallback.accent));
                col.push(show, "", "center", Some(pad), layout::divider(&colour, col.content_width(pad), col.outlook(show)));
            }
            "spacer" => {
                col.push(show, "", "", None, layout::spacer(number(p.get("height"), L.spacer.height, 0, L.spacer.most)));
            }
            "social" => {
                let links = items(p.get("links"))
                    .filter_map(|item| {
                        let href = link(&string(item.get("url").filter(|v| !v.is_null()).or_else(|| item.get("href")), ""), false)?;
                        let network = string(item.get("network"), "").to_lowercase();
                        let label = string(item.get("label"), if network.is_empty() { "Link" } else { &network });
                        Some(Social { href, network, label })
                    })
                    .collect::<Vec<_>>();
                if !links.is_empty() {
                    self.paragraph(links.iter().map(|entry| format!("{}: {}", entry.label, entry.href)).collect::<Vec<_>>().join("\n"));
                    let pad = if p.get("padding").is_some_and(Value::is_number) { text_pad } else { [10, 25] };
                    col.push(show, "", "center", Some(pad), layout::social(&links, self.body_font(), col.outlook(show)));
                }
            }
            "products" => {
                for item in items(p.get("items")) {
                    self.product(p, item, show, col);
                }
            }
            "review" => {
                let words = text("How did we do? Tell us in a review.");
                let button = button_words(p.get("button"), "Leave a review");
                let href = href();
                self.text.push(words.clone());
                self.paragraph(href.as_ref().map_or_else(String::new, |url| format!("{button}: {url}")));
                let align = align("center");
                let mut content = if p.get("stars") == Some(&Value::Bool(false)) {
                    String::new()
                } else {
                    format!(r#"<span style="font-size:{}px;letter-spacing:4px;color:{}">&#9733;&#9733;&#9733;&#9733;&#9733;</span><br>"#, L.review.star_size, L.review.star)
                };
                content.push_str(&lines(&words));
                col.push(show, "ps-text", align, Some(text_pad), layout::text(&content, self.body_font(), L.text.size, false, align, &text_colour));
                if href.is_some() {
                    col.push(show, "ps-button-cell", align, Some(L.padding.button), self.button(p, href.as_deref(), &esc(&button), L.button.colour));
                }
            }
            "faq" => {
                let mut words = Vec::new();
                let mut content = String::new();
                for item in items(p.get("items")) {
                    let question = self.fill(&string(item.get("question"), ""));
                    let answer = self.fill(&string(item.get("answer"), ""));
                    if question.is_empty() && answer.is_empty() {
                        continue;
                    }
                    let gap = if words.is_empty() { 0 } else { L.faq_gap };
                    words.push(format!("{question}\n{answer}"));
                    content.push_str(&format!(r#"<p style="margin:{gap}px 0 0 0;font-size:{}px"><strong>{}</strong><br>{}</p>"#, L.text.size, lines(&question), lines(&answer)));
                }
                if !words.is_empty() {
                    self.paragraph(words.join("\n\n"));
                    col.push(show, "ps-text", start, Some(text_pad), layout::text(&content, self.body_font(), L.text.size, false, start, &text_colour));
                }
            }
            "html" => {
                let clean = self.code.map_or_else(|| clean_html(&string(p.get("html"), "")), str::to_owned);
                let text = plain(&clean)?;
                if !text.is_empty() {
                    self.paragraph(text);
                }
                col.push(show, "ps-text ps-html", start, Some(text_pad), layout::text(&clean, self.body_font(), L.text.size, false, start, self.text_colour()));
            }
            _ => {
                for child in &c.children {
                    self.content(child, col)?;
                }
            }
        }
        Ok(())
    }

    fn product(&mut self, p: &JsonObject, item: &JsonObject, show: Screen, col: &mut Column) {
        let field = |key: &str| self.fill(&string(item.get(key), ""));
        let name = field("name");
        let words = field("description");
        let price = field("price");
        let href = item.get("href").and_then(Value::as_str).and_then(|raw| link(&self.fill(raw), merged(raw)));
        let src = link(&string(item.get("src"), ""), false);
        let button = button_words(p.get("button"), "Buy now");
        let buy = href.as_deref().map(|url| format!("{button}: {url}")).unwrap_or_default();
        self.paragraph([&name, &words, &price, &buy].into_iter().filter(|s| !s.is_empty()).map(String::as_str).collect::<Vec<_>>().join("\n"));
        if let Some(src) = src.as_deref().filter(|src| web(src)) {
            let alt = if name.is_empty() { "Product" } else { &name };
            col.image(show, "center", L.padding.image, Image { src, alt, width: L.width, href: href.as_deref() });
        }
        let mut parts = Vec::new();
        if !name.is_empty() {
            parts.push(format!(r#"<strong style="font-size:{}px">{}</strong>"#, L.product.name, esc(&name)));
        }
        if !words.is_empty() {
            parts.push(lines(&words));
        }
        if !price.is_empty() {
            parts.push(format!(r#"<span style="font-size:{}px;font-weight:bold">{}</span>"#, L.product.price, esc(&price)));
        }
        if !parts.is_empty() {
            let align = alignment(p, "center");
            let colour = colour(p.get("colour"), self.text_colour());
            col.push(show, "ps-text", align, Some(L.padding.text), layout::text(&parts.join("<br>"), self.body_font(), L.text.size, false, align, &colour));
        }
        if href.is_some() {
            col.push(show, "ps-button-cell", "center", Some(L.padding.button), self.button(p, href.as_deref(), &esc(&button), L.button.colour));
        }
    }

    fn products(&mut self, c: &Filled, look: Look<'_>) {
        let p = &c.props;
        let items = items(p.get("items")).collect::<Vec<_>>();
        let n = js::number(&string(p.get("columns"), "2"));
        let per_row = if n == 0.0 || n.is_nan() { 2.0 } else { n.clamp(1.0, 3.0) };
        let width = (100.0 / per_row).floor() as u32;
        let screen = screen(p, look.screen);
        let mut at = 0.0;
        while at < (items.len() as f64) {
            let row = &items[at as usize..((at + per_row) as usize).min(items.len())];
            let mut cols = Vec::new();
            for item in row {
                let mut col = Column::new(Some(width), row.len(), screen);
                self.product(p, item, Screen::Both, &mut col);
                cols.push(col);
            }
            self.layout.section(cols, look.bg, look.pad, screen);
            at += per_row;
        }
    }

    fn columns(&mut self, c: &Filled, look: Look<'_>) -> Result<(), Error> {
        let children = &c.children;
        let mut cols = Vec::new();
        for (column, width) in children.iter().zip(column_widths(children)) {
            let mut col = Column::new(width, children.len(), look.screen);
            if column.type_ == "column" {
                for child in &column.children {
                    self.content(child, &mut col)?;
                }
            } else {
                self.content(column, &mut col)?;
            }
            cols.push(col);
        }
        self.layout.section(cols, look.bg, look.pad, look.screen);
        Ok(())
    }

    fn sections(&mut self, body: &[Filled], look: Look<'_>) -> Result<(), Error> {
        let mut run = None;
        for component in body {
            let kind = component.type_.as_str();
            if !matches!(kind, "columns" | "column" | "section" | "products") {
                let col = run.get_or_insert_with(|| Column::new(None, 1, look.screen));
                self.content(component, col)?;
                continue;
            }
            if let Some(col) = run.take() {
                self.layout.section(vec![col], look.bg, look.pad, look.screen);
            }
            match kind {
                "columns" => self.columns(component, look)?,
                "products" => self.products(component, look),
                "section" => {
                    let p = &component.props;
                    let bg = colour(p.get("background"), look.bg);
                    let pad = number(p.get("padding"), look.pad, 0, 200);
                    let screen = screen(p, look.screen);
                    self.sections(&component.children, Look { bg: &bg, pad, screen })?;
                }
                _ => self.sections(&component.children, look)?,
            }
        }
        if let Some(col) = run {
            self.layout.section(vec![col], look.bg, look.pad, look.screen);
        }
        Ok(())
    }
}

fn web(src: &str) -> bool {
    src.split_once(':').is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
}

fn code(body: &[Filled]) -> Option<String> {
    let [only] = body else { return None };
    if only.type_ != "html" || only.props.get("code") != Some(&Value::Bool(true)) {
        return None;
    }
    let html = clean_email_html(&string(only.props.get("html"), ""));
    let (before, after) = html.split_at(body_end(&html).unwrap_or(html.len()));
    Some(format!("{before}<!--<![endif]-->{after}"))
}

fn whole(html: &str, preheader: &str) -> Option<String> {
    let found = Cell::new(false);
    let settings = RewriteStrSettings::new().with_enable_esi_tags(false).append_element_content_handler(element!("body", |el| {
        if !found.replace(true) && !preheader.is_empty() {
            el.prepend(preheader, ContentType::Html);
        }
        Ok(())
    }));
    rewrite_str(html, settings).ok().filter(|_| found.get())
}

pub(crate) fn render(document: &Document, options: &EmailOptions) -> Result<RenderedEmail, RenderError> {
    static BREAKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").unwrap());
    let base = options.base.as_deref().unwrap_or("document");
    let mut warnings = Vec::new();
    let body = fill_body(Kind::Email, &document.body, &options.tokens, options.fill.as_ref(), base, &mut warnings)?;
    let code = code(&body);
    if let Some(html) = code.as_deref().and_then(|html| whole(html, &layout::preheader(options))) {
        return Ok(RenderedEmail { text: plain(&html)?, html, warnings });
    }
    let mut raw = HashMap::new();
    raw_props(&document.body, &format!("{base}.body"), &mut raw);
    let bg = options.tokens.colour_background.as_deref().unwrap_or(L.fallback.background);
    let drawn = |rtl: bool| {
        let mut email = Email { raw: raw.clone(), tokens: &options.tokens, fill: options.fill.as_ref(), layout: Layout::of(rtl), text: Vec::new(), code: code.as_deref() };
        email.sections(&body, Look { bg, pad: L.section_padding, screen: Screen::Both })?;
        let text = js::trim(&BREAKS.replace_all(&email.text.join("\n"), "\n\n")).to_owned();
        Ok::<_, Error>((email.layout, text))
    };
    let (mut layout, text) = drawn(false)?;
    let rtl = written_right_to_left(&text);
    if rtl {
        layout = drawn(true)?.0;
    }
    let html = figures_kept(rtl, layout.html(options, bg));
    Ok(RenderedEmail { html, text, warnings })
}
