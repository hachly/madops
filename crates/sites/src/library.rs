// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::Error;
use madops_base::seams::declared::sites::SiteDrawing;
use madops_base::seams::pages::{ComponentSpec, Kind, ListField, ListFieldType, PropSpec, PropType, component_set};
use tokio::sync::OnceCell;

use crate::drawing::Renderer;

pub struct Library {
    pub specs: Vec<ComponentSpec>,
    pub section_icons: Vec<String>,
    pub tones: Vec<String>,
}

impl Library {
    pub fn spec(&self, type_: &str) -> Option<&ComponentSpec> {
        self.specs.iter().find(|spec| spec.type_ == type_)
    }

    pub fn types(&self) -> Vec<String> {
        self.specs.iter().map(|spec| spec.type_.clone()).collect()
    }
}

fn p(name: &str, type_: PropType, required: bool, choices: Option<&[&str]>) -> PropSpec {
    PropSpec { name: name.to_owned(), type_, required, token: None, choices: choices.map(|c| c.iter().map(|s| (*s).to_owned()).collect()), fields: None }
}

fn o(name: &str, type_: PropType) -> PropSpec {
    p(name, type_, false, None)
}

enum Field<'a> {
    Text(&'a str),
    Url(&'a str),
    Img(&'a str),
}

fn list(name: &str, fields: &[Field<'_>]) -> PropSpec {
    let fields = fields
        .iter()
        .map(|f| match f {
            Field::Text(n) => ListField { name: (*n).to_owned(), type_: ListFieldType::Text },
            Field::Url(n) => ListField { name: (*n).to_owned(), type_: ListFieldType::Url },
            Field::Img(n) => ListField { name: (*n).to_owned(), type_: ListFieldType::Image },
        })
        .collect();
    PropSpec { name: name.to_owned(), type_: PropType::List, required: false, token: None, choices: None, fields: Some(fields) }
}

fn spec(type_: &str, title: &str, props: Vec<PropSpec>, children: bool) -> ComponentSpec {
    ComponentSpec { type_: type_.to_owned(), title: title.to_owned(), props, children, top_only: None }
}

fn sections(tones: &[String]) -> Vec<ComponentSpec> {
    use Field::{Img, Text as T, Url as U};
    use PropType::{Choice, Image, RichText, Text, Url};
    let tone_choices: Vec<&str> = tones.iter().map(String::as_str).collect();
    let tone = || p("tone", Choice, false, Some(&tone_choices));
    let buttons = || vec![o("buttonText", Text), o("buttonHref", Url)];
    let with = |mut head: Vec<PropSpec>, tail: Vec<PropSpec>| {
        head.extend(tail);
        head
    };
    vec![
        spec("header", "Header", with(vec![o("name", Text), o("logo", Image), list("links", &[T("label"), U("href")])], buttons()), false),
        spec(
            "hero",
            "Hero",
            with(
                with(vec![o("eyebrow", Text), p("headline", Text, true, None), o("subheadline", RichText)], buttons()),
                vec![o("secondaryText", Text), o("secondaryHref", Url), o("note", Text), o("image", Image), o("imageAlt", Text), p("layout", Choice, false, Some(&["split", "centered", "cover"])), tone()],
            ),
            true,
        ),
        spec("features", "Features", vec![o("eyebrow", Text), o("title", Text), o("intro", RichText), list("items", &[T("icon"), T("title"), T("text")]), p("columns", Choice, false, Some(&["2", "3", "4"])), tone()], false),
        spec(
            "feature-row",
            "Feature with picture",
            with(
                vec![o("eyebrow", Text), o("title", Text), o("text", RichText), list("bullets", &[T("text")]), o("image", Image), o("imageAlt", Text), p("side", Choice, false, Some(&["right", "left"]))],
                with(buttons(), vec![tone()]),
            ),
            false,
        ),
        spec("testimonials", "Testimonials", vec![o("eyebrow", Text), o("title", Text), o("intro", RichText), list("items", &[T("quote"), T("name"), T("role"), Img("avatar")]), tone()], false),
        spec("stats", "Figures", vec![o("eyebrow", Text), o("title", Text), o("intro", RichText), list("items", &[T("value"), T("label")]), tone()], false),
        spec("logos", "Logos", vec![o("title", Text), list("items", &[T("name"), Img("src")]), tone()], false),
        spec("steps", "Steps", with(vec![o("eyebrow", Text), o("title", Text), o("intro", RichText), list("items", &[T("title"), T("text")])], with(buttons(), vec![tone()])), false),
        spec("faq", "Questions", vec![o("eyebrow", Text), o("title", Text), o("intro", RichText), list("items", &[T("question"), T("answer")]), tone()], false),
        spec(
            "pricing",
            "Prices",
            vec![
                o("eyebrow", Text),
                o("title", Text),
                o("intro", RichText),
                list("plans", &[T("name"), T("price"), T("period"), T("description"), T("features"), T("badge"), T("buttonText"), U("buttonHref")]),
                tone(),
            ],
            false,
        ),
        spec("guarantee", "Guarantee", vec![o("title", Text), o("text", RichText), o("badge", Text), tone()], false),
        spec("cta", "Call to action", with(with(vec![o("title", Text), o("text", RichText)], buttons()), vec![o("note", Text), tone()]), true),
        spec("footer", "Footer", vec![o("name", Text), o("text", RichText), list("links", &[T("label"), U("href")]), o("note", Text)], false),
    ]
}

fn site_only() -> Vec<ComponentSpec> {
    use PropType::{Boolean, Choice, List, Number, Text, Url};
    vec![
        spec("form", "Form", vec![p("formId", Text, true, None)], false),
        spec("calendar", "Calendar", vec![p("link", Url, true, None)], false),
        spec("video", "Video", vec![p("src", Url, true, None), o("title", Text), o("autoplay", Boolean)], false),
        spec("popup", "Popup", vec![p("name", Text, true, None), p("trigger", Choice, false, Some(&["click", "load", "timer", "exit"])), o("delay", Number)], true),
        spec("menu", "Menu", vec![o("links", List), p("align", Choice, false, Some(&["left", "center", "right"]))], false),
        spec("countdown", "Countdown", vec![p("until", Text, true, None), o("message", Text)], false),
        spec("posts", "Blog posts", vec![o("category", Text), o("limit", Number)], false),
        spec("products", "Store products", vec![o("limit", Number)], false),
        spec("block", "Block", vec![p("blockId", Text, true, None)], false),
        spec(
            "webinar-register",
            "Webinar sign-up",
            vec![o("timeLabel", Text), o("firstNameLabel", Text), o("lastNameLabel", Text), o("emailLabel", Text), o("buttonText", Text), o("emptyText", Text), o("next", Url)],
            false,
        ),
        spec("webinar-confirmation", "Webinar confirmation", vec![o("joinText", Text), o("calendarText", Text), o("emailedText", Text), o("note", Text)], false),
        spec("webinar-watch", "Webinar room", vec![o("note", Text)], false),
    ]
}

static LIBRARY: OnceCell<Library> = OnceCell::const_new();

pub async fn library(renderer: &Renderer) -> Result<&'static Library, Error> {
    LIBRARY
        .get_or_try_init(|| async {
            let facts = renderer.facts().await?;
            let mut specs: Vec<ComponentSpec> = component_set(Kind::Web).to_vec();
            specs.extend(site_only());
            specs.extend(sections(&facts.tones));
            Ok::<Library, Error>(Library { specs, section_icons: facts.icons.iter().map(|(name, _)| name.clone()).collect(), tones: facts.tones.clone() })
        })
        .await
}
