// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::borrow::Cow;

use madops_base::json::js_number;
use madops_base::seams::pages::{EmailDevice, EmailMode, EmailOptions};
use madops_base::shared::{EMAIL_LOOK as L, escape_html as esc, js};

const SPACE: &str = "";
const OUTLOOK: &str = "<!--[if mso | IE]>";
const END: &str = "<![endif]-->";
const HIDE: &str = "<!--[if !mso]><!-->";
const SHOW: &str = "<!--<![endif]-->";
const END_SECTION: &str = "<![endif]-->\n    \n    ";

fn expand(colour: &str) -> Cow<'_, str> {
    if let [b'#', r, g, b] = colour.as_bytes()
        && colour.is_ascii()
    {
        let (r, g, b) = (*r as char, *g as char, *b as char);
        return Cow::Owned(format!("#{r}{r}{g}{g}{b}{b}"));
    }
    Cow::Borrowed(colour)
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Screen {
    #[default]
    Both,
    Phone,
    Desktop,
}

impl Screen {
    fn classes(self, base: &str, section: bool) -> String {
        let name = match self {
            Self::Both => return base.to_owned(),
            Self::Desktop => "ps-desktop-only",
            Self::Phone => "ps-phone-only",
        };
        let gap = if base.is_empty() { "" } else { " " };
        let suffix = if section { "-section" } else { "" };
        format!("{base}{gap}{name}{suffix}")
    }
}

#[derive(Default)]
pub(super) struct Layout {
    sections: String,
    widths: Vec<String>,
    images: bool,
    visibility: bool,
    previous_phone: bool,
    rtl: bool,
}

fn styles(options: &EmailOptions, visibility: bool) -> String {
    let bg = L.dark.background;
    let text = L.dark.text;
    let muted = L.dark.muted;
    let limit = L.phone_break;
    let dark = format!(
        r#".ps-body, .ps-body > div {{ background-color: {bg} !important; }}
    .ps-section, .ps-section > table {{ background-color: {bg} !important; }}
    .ps-text div, .ps-text p, .ps-text h1, .ps-text h2, .ps-text h3, .ps-text a:not(.ps-button) {{ color: {text} !important; }}
    .ps-muted div {{ color: {muted} !important; }}"#
    );
    let mode = if options.mode == Some(EmailMode::Dark) { dark.as_str() } else { "" };
    let mobile = if options.device == Some(EmailDevice::Mobile) { format!(".ps-body {{ max-width: {}px !important; margin: 0 auto !important; }}", L.phone_width) } else { String::new() };
    let mut css = format!(
        r#":root {{ color-scheme: light dark; supported-color-schemes: light dark; }}
  @media (prefers-color-scheme: dark) {{ {dark} }}
  [data-ogsc] .ps-text div {{ color: {text} !important; }}
  @media only screen and (max-width:{limit}px) {{
    .ps-heading div {{ font-size: 22px !important; line-height: 1.3 !important; }}
    .ps-text td, td.ps-text {{ padding-left: 16px !important; padding-right: 16px !important; }}
  }}
  {mode}
  {mobile}"#
    );
    if visibility {
        css.push_str(&format!(
            r#"
  .ps-phone-only, .ps-phone-only-section {{ display: none; max-height: 0; overflow: hidden; mso-hide: all; }}
  @media only screen and (max-width:{limit}px) {{
    .ps-desktop-only, .ps-desktop-only-section {{ display: none !important; }}
    td.ps-phone-only {{ display: table-cell !important; max-height: none !important; overflow: visible !important; }}
    .ps-phone-only-section {{ display: block !important; max-height: none !important; overflow: visible !important; }}
  }}"#
        ));
    }
    css.truncate(js::trim_end(&css).len());
    css
}

fn media(widths: &[String], images: bool) -> String {
    if widths.is_empty() {
        return "\n    ".to_owned();
    }
    let rules = |prefix: &str| {
        widths
            .iter()
            .map(|width| {
                let class = width.replace('.', "-");
                format!("{prefix}.mj-column-per-{class} {{ width:{width}% !important; max-width: {width}%; }}")
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let sizes = rules("");
    let moz = rules(".moz-text-html ");
    let mut out = format!(
        r#"
    <style type="text/css">
      @media only screen and (min-width:480px) {{
        {sizes}
      }}
    </style>
    <style media="screen and (min-width:480px)">
      {moz}
    </style>
{SPACE:4}
{SPACE:4}
{SPACE:2}
{SPACE:4}"#
    );
    if images {
        out.push_str(&format!(
            r#"
    <style type="text/css">

    @media only screen and (max-width:479px) {{
      table.mj-full-width-mobile {{ width: 100% !important; }}
      td.mj-full-width-mobile {{ width: auto !important; }}
    }}
{SPACE:2}
    </style>"#
        ));
    }
    out
}

impl Layout {
    pub(super) fn of(rtl: bool) -> Self {
        Self { rtl, ..Self::default() }
    }

    pub(super) fn start(&self) -> &'static str {
        if self.rtl { "right" } else { "left" }
    }

    pub(super) fn html(self, options: &EmailOptions, bg: &str) -> String {
        let dir = if self.rtl { "rtl" } else { "auto" };
        let title = esc(js::trim(options.title.as_deref().unwrap_or("")));
        let label = if title.is_empty() { String::new() } else { format!("aria-label=\"{title}\" ") };
        let preheader = preheader(options);
        let media = media(&self.widths, self.images);
        let css = styles(options, self.visibility);
        let bg = expand(bg);
        let mut body = self.sections;
        if !body.is_empty() {
            body.push_str(END_SECTION);
        }
        format!(
            r##"<!doctype html>
<html lang="und" dir="{dir}" xmlns="http://www.w3.org/1999/xhtml" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office">
  <head>
    <title>{title}</title>
    <!--[if !mso]><!-->
    <meta http-equiv="X-UA-Compatible" content="IE=edge">
    <!--<![endif]-->
    <meta http-equiv="Content-Type" content="text/html; charset=UTF-8">
    <meta name="viewport" content="width=device-width, initial-scale=1">
    <style type="text/css">
      #outlook a {{ padding:0; }}
      body {{ margin:0;padding:0;-webkit-text-size-adjust:100%;-ms-text-size-adjust:100%; }}
      table, td {{ border-collapse:collapse;mso-table-lspace:0pt;mso-table-rspace:0pt; }}
      img {{ border:0;height:auto;line-height:100%; outline:none;text-decoration:none;-ms-interpolation-mode:bicubic; }}
      p {{ display:block;margin:13px 0; }}
    </style>
    <!--[if mso]>
    <noscript>
    <xml>
    <o:OfficeDocumentSettings>
      <o:AllowPNG/>
      <o:PixelsPerInch>96</o:PixelsPerInch>
    </o:OfficeDocumentSettings>
    </xml>
    </noscript>
    <![endif]-->
    <!--[if lte mso 11]>
    <style type="text/css">
      .mj-outlook-group-fix {{ width:100% !important; }}
    </style>
    <![endif]-->
{SPACE:4}
{SPACE:4}{media}
{SPACE:5}
    <style type="text/css">
{css}
    </style>
    <meta name="color-scheme" content="light dark"><meta name="supported-color-schemes" content="light dark">
  </head>
{SPACE:2}
      <body  class="ps-body" style="word-spacing:normal;background-color:{bg};">
{SPACE:8}{preheader}
        <div
           {label}aria-roledescription="email" role="article" lang="und" dir="{dir}" style="word-spacing:normal;background-color:{bg};"
        >
{SPACE:8}{body}
      </div>
      </body>
{SPACE:4}
</html>
{SPACE:2}"##
        )
    }

    pub(super) fn section(&mut self, columns: Vec<Column>, bg: &str, padding: u32, screen: Screen) {
        let bg = expand(bg);
        let (start, direction) = (self.start(), if self.rtl { "rtl" } else { "ltr" });
        let class = screen.classes("ps-section", true);
        let outlook = class.split(' ').map(|s| format!("{s}-outlook")).collect::<Vec<_>>().join(" ");
        let (hide, show) = if screen == Screen::Phone { (HIDE, SHOW) } else { ("", "") };
        self.visibility |= screen != Screen::Both;
        let mut inner = String::new();
        for col in columns {
            self.images |= col.images;
            self.visibility |= col.visibility;
            let width = js_number(col.percent);
            if !self.widths.contains(&width) {
                self.widths.push(width.clone());
            }
            let class = width.replace('.', "-");
            let px = col.pixels.round() as u32;
            let rows = col.rows;
            inner.push_str(&format!(
                r#"<td class="" style="vertical-align:top;width:{px}px;" >{END}{hide}
{SPACE:12}
      <div
         class="mj-column-per-{class} mj-outlook-group-fix" style="font-size:0px;text-align:{start};direction:{direction};display:inline-block;vertical-align:top;width:100%;"
      >
{SPACE:8}
      <table
         border="0" cellpadding="0" cellspacing="0" role="presentation" style="vertical-align:top;" width="100%"
      >
        <tbody>
{SPACE:10}{rows}
        </tbody>
      </table>
{SPACE:4}
      </div>
{SPACE:4}
          {show}{OUTLOOK}</td>"#
            ));
        }
        let width = L.width;
        if self.sections.is_empty() || self.previous_phone || screen == Screen::Phone {
            if !self.sections.is_empty() {
                self.sections.push_str(END_SECTION);
            }
            self.sections.push_str("\n      \n      ");
            self.sections.push_str(OUTLOOK);
        }
        self.previous_phone = screen == Screen::Phone;
        self.sections.push_str(&format!(r#"<table align="center" border="0" cellpadding="0" cellspacing="0" class="{outlook}" role="presentation" style="width:{width}px;" width="{width}" bgcolor="{bg}" ><tr><td style="line-height:0px;font-size:0px;mso-line-height-rule:exactly;">{END}{hide}
{SPACE:4}
{SPACE:6}
      <div  class="{class}" style="background:{bg};background-color:{bg};margin:0px auto;max-width:{width}px;">
{SPACE:8}
        <table
           align="center" border="0" cellpadding="0" cellspacing="0" role="presentation" style="background:{bg};background-color:{bg};width:100%;"
        >
          <tbody>
            <tr>
              <td
                 style="direction:{direction};font-size:0px;padding:{padding}px 0;text-align:center;"
              >
                {show}{OUTLOOK}<table role="presentation" border="0" cellpadding="0" cellspacing="0"><tr>{inner}</tr></table>{END}{hide}
              </td>
            </tr>
          </tbody>
        </table>
{SPACE:8}
      </div>
{SPACE:4}
{SPACE:6}
      {show}{OUTLOOK}</td></tr></table>"#));
    }
}

pub(super) struct Column {
    percent: f64,
    pixels: f64,
    rows: String,
    images: bool,
    visibility: bool,
    in_phone_section: bool,
}

impl Column {
    pub(super) fn new(width: Option<u32>, count: usize, screen: Screen) -> Self {
        let (percent, pixels) = match width {
            Some(p) => (p as f64, (p * L.width) as f64 / 100.0),
            None => (100.0 / (count as f64), L.width as f64 / (count as f64)),
        };
        Self { percent, pixels, rows: String::new(), images: false, visibility: false, in_phone_section: screen == Screen::Phone }
    }

    pub(super) fn len(&self) -> usize {
        self.rows.len()
    }

    pub(super) fn push(&mut self, screen: Screen, base: &str, align: &str, padding: Option<[u32; 2]>, content: String) {
        let align = if align.is_empty() { String::new() } else { format!("align=\"{align}\" ") };
        let class = screen.classes(base, false);
        let class = if class.is_empty() { class } else { format!("class=\"{class}\" ") };
        self.visibility |= screen != Screen::Both;
        let padding = padding.map(|[v, h]| format!("padding:{v}px {h}px;")).unwrap_or_default();
        let (hide, show) = if screen == Screen::Phone && !self.in_phone_section { (HIDE, SHOW) } else { ("", "") };
        self.rows.push_str(&format!(
            r#"{hide}
              <tr>
                <td
                   {align}{class}style="font-size:0px;{padding}word-break:break-word;"
                >
{SPACE:18}{content}
                </td>
              </tr>
{SPACE:12}{show}"#
        ));
    }

    pub(super) fn outlook(&self, screen: Screen) -> bool {
        !self.in_phone_section && screen != Screen::Phone
    }

    pub(super) fn content_width(&self, padding: [u32; 2]) -> i32 {
        self.pixels as i32 - 2 * padding[1] as i32
    }

    pub(super) fn image(&mut self, screen: Screen, align: &str, padding: [u32; 2], image: Image<'_>) {
        self.images = true;
        let width = self.content_width(padding).min(image.width as i32);
        let alt = esc(image.alt);
        let source = esc(image.src);
        let img = format!(
            r#"
      <img
         alt="{alt}" src="{source}" style="border:0;display:block;outline:none;text-decoration:none;height:auto;width:100%;font-size:13px;" width="{width}" height="auto"
      />
{SPACE:4}"#
        );
        let img = if let Some(href) = image.href {
            let href = esc(href);
            format!(
                r#"
        <a
           href="{href}" target="_blank"
        >
{SPACE:10}{img}
        </a>
{SPACE:6}"#
            )
        } else {
            img
        };
        self.push(
            screen,
            "",
            align,
            Some(padding),
            format!(
                r#"
      <table
         border="0" cellpadding="0" cellspacing="0" role="presentation" style="border-collapse:collapse;border-spacing:0px;"
      >
        <tbody>
          <tr>
            <td  style="width:{width}px;">
{SPACE:14}{img}
            </td>
          </tr>
        </tbody>
      </table>
{SPACE:4}"#
            ),
        );
    }
}

pub(super) struct Image<'a> {
    pub src: &'a str,
    pub alt: &'a str,
    pub width: u32,
    pub href: Option<&'a str>,
}

pub(super) fn preheader(options: &EmailOptions) -> String {
    let preview = options.preview.as_deref().unwrap_or("").split(js::is_space).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    if preview.is_empty() {
        return String::new();
    }
    let preview = esc(&preview);
    let pad = "&#847;&zwnj;&nbsp;".repeat(24);
    format!(
        r#"
    <div style="display:none;font-size:1px;color:#ffffff;line-height:1px;max-height:0px;max-width:0px;opacity:0;overflow:hidden;">{preview}{pad}</div>
{SPACE:2}"#
    )
}

pub(super) fn text(content: &str, font: &str, size: u32, heading: bool, align: &str, colour: &str) -> String {
    let colour = expand(colour);
    let font = esc(font);
    let height = if heading { L.heading.line_height } else { L.text.line_height };
    let weight = if heading { "font-weight:bold;" } else { "" };
    let content = js::trim(content);
    format!(
        r#"
      <div
         style="font-family:{font};font-size:{size}px;{weight}line-height:{height};text-align:{align};color:{colour};"
      >{content}</div>
{SPACE:4}"#
    )
}

pub(super) fn button(content: &str, href: Option<&str>, font: &str, colour: &str, bg: &str) -> String {
    let colour = expand(colour);
    let bg = expand(bg);
    let font = esc(font);
    let (tag, link, target) = if let Some(href) = href { ("a", format!("href=\"{}\" ", esc(href)), " target=\"_blank\"") } else { ("p", String::new(), "") };
    let size = L.button.size;
    let radius = L.button.radius;
    let [v, h] = L.button.inner_padding;
    let content = js::trim(content);
    format!(
        r#"
      <table
         border="0" cellpadding="0" cellspacing="0" role="presentation" style="border-collapse:separate;line-height:100%;"
      >
        <tbody>
          <tr>
            <td
               align="center" bgcolor="{bg}" role="presentation" style="border:none;border-radius:{radius}px;cursor:auto;mso-padding-alt:{v}px {h}px;background:{bg};" valign="middle"
            >
              <{tag}
                 {link}style="display:inline-block;background:{bg};color:{colour};font-family:{font};font-size:{size}px;font-weight:bold;line-height:120%;margin:0;text-decoration:none;text-transform:none;padding:{v}px {h}px;mso-padding-alt:0px;border-radius:{radius}px;"{target}
              >
                {content}
              </{tag}>
            </td>
          </tr>
        </tbody>
      </table>
{SPACE:4}"#
    )
}

pub(super) fn divider(colour: &str, width: i32, outlook: bool) -> String {
    let colour = expand(colour);
    let border = L.divider_width;
    let style = format!("border-top:solid {border}px {colour};font-size:1px;margin:0px auto;width:");
    let table = if outlook {
        format!(
            r#"{OUTLOOK}<table align="center" border="0" cellpadding="0" cellspacing="0" style="{style}{width}px;" role="presentation" width="{width}px" ><tr><td style="height:0;line-height:0;"> &nbsp;
</td></tr></table>{END}"#
        )
    } else {
        String::new()
    };
    format!(
        r#"
      <p
         style="{style}100%;"
      >
      </p>
{SPACE:6}
      {table}
{SPACE:4}
{SPACE:4}"#
    )
}

pub(super) fn spacer(height: u32) -> String {
    format!(
        r#"
      <div
         style="height:{height}px;line-height:{height}px;"
      >&#8202;</div>
{SPACE:4}"#
    )
}

pub(super) struct Social {
    pub network: String,
    pub href: String,
    pub label: String,
}

fn icon(name: &str) -> (&'static str, &'static str) {
    match name {
        "facebook" => ("facebook", "#3b5998"),
        "twitter" => ("twitter", "#55acee"),
        "x" => ("twitter-x", "#000000"),
        "google" => ("google-plus", "#dc4e41"),
        "pinterest" => ("pinterest", "#bd081c"),
        "linkedin" => ("linkedin", "#0077b5"),
        "tumblr" => ("tumblr", "#344356"),
        "xing" => ("xing", "#296366"),
        "github" => ("github", "#000000"),
        "instagram" => ("instagram", "#3f729b"),
        "snapchat" => ("snapchat", "#FFFA54"),
        "youtube" => ("youtube", "#EB3323"),
        "vimeo" => ("vimeo", "#53B4E7"),
        "medium" => ("medium", "#000000"),
        "soundcloud" => ("soundcloud", "#EF7F31"),
        "dribbble" => ("dribbble", "#D95988"),
        _ => ("web", "#4BADE9"),
    }
}

pub(super) fn social(items: &[Social], font: &str, outlook: bool) -> String {
    let font = esc(font);
    let mut out = "\n      \n     ".to_owned();
    if outlook {
        out.push_str(r#"<!--[if mso | IE]><table align="center" border="0" cellpadding="0" cellspacing="0" role="presentation" ><tr><td><![endif]-->"#);
    }
    for (i, item) in items.iter().enumerate() {
        if i != 0 && outlook {
            out.push_str("<!--[if mso | IE]></td><td><![endif]-->");
        }
        let (name, bg) = icon(&item.network);
        let href = esc(&item.href);
        let label = esc(js::trim(&item.label));
        let text = if label.is_empty() {
            String::new()
        } else {
            format!(
                r#"
          <td  style="vertical-align:middle;padding:4px 4px 4px 0;text-align:left;">
            <a
                 href="{href}" style="color:#333333;font-size:13px;font-family:{font};line-height:22px;text-decoration:none;" target="_blank">
              {label}
            </a>
          </td>
{SPACE:10}"#
            )
        };
        out.push_str(&format!(
            r#"
              <table
                 align="center" border="0" cellpadding="0" cellspacing="0" role="presentation" style="float:none;display:inline-table;"
              >
                <tbody>
{SPACE:18}
      <tr
{SPACE:8}
      >
{SPACE:8}
        <td  style="padding:4px;vertical-align:middle;">
          <table
             border="0" cellpadding="0" cellspacing="0" role="presentation" style="background:{bg};border-radius:3px;width:24px;"
          >
            <tbody>
              <tr>
                <td  style="font-size:0;height:24px;vertical-align:middle;width:24px;">
                  <a  href="{href}" target="_blank">
                    <img
                       alt="" src="https://www.mailjet.com/images/theme/v1/icons/ico-social/{name}.png" style="border:0;border-radius:3px;display:block;" width="24"
                    />
                  </a>
                </td>
              </tr>
            </tbody>
          </table>
        </td>
{SPACE:7}
{SPACE:8}{text}
{SPACE:6}
      </tr>
{SPACE:4}
                </tbody>
              </table>
{SPACE:12}"#
        ));
    }
    if outlook {
        out.push_str("<!--[if mso | IE]></td></tr></table><![endif]-->");
    }
    out.push_str("\n    \n    ");
    out
}
