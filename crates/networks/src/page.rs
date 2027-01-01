// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::front::{Answer, start::url_host};
use madops_base::identity::crypto::random_b64url;
use madops_base::json::stringify;
use madops_base::seams::networks::{SignInRecipient, escape_html as esc};
use madops_base::shared::product_name;
use serde_json::{Value, json};

use crate::sign_in::{failed, private_reply};

const NOT_FINISHED: &str = "Not connected yet. Paste the address below into the sign-in box in the app to finish.";

pub fn script_value(value: &Value) -> String {
    stringify(value).replace('<', "\\u003c")
}

pub struct Script {
    pub body: &'static str,
    pub script: String,
    pub hosts: &'static str,
}

pub struct Page<'a> {
    status: u16,
    kind: &'a str,
    message: &'a str,
    pub heading: Option<&'a str>,
    pub origin: Option<&'a str>,
    pub result: Option<Value>,
    pub recipient: Option<SignInRecipient>,
    pub fields: Vec<(&'a str, String)>,
    pub address: Option<String>,
    pub run: Option<Script>,
    pub closes: bool,
}

impl<'a> Page<'a> {
    pub fn new(status: u16, kind: &'a str, message: &'a str) -> Self {
        Self {
            status,
            kind,
            message,
            heading: None,
            origin: None,
            result: None,
            recipient: None,
            fields: vec![],
            address: None,
            run: None,
            closes: false,
        }
    }

    pub fn render(self) -> Answer {
        let labels = json!({"code":"Sign-in code","state":"State","wabaId":"WhatsApp Business Account","phoneNumberId":"Phone number id"});
        let target = self.origin.map(|v| script_value(&json!(v)));
        let has_code = self.result.as_ref().is_some_and(|r| r.get("code").is_some());
        let mut shown = String::new();
        if target.is_none()
            && has_code
            && let Some(result) = self.result.as_ref().and_then(Value::as_object)
        {
            for (key, value) in result {
                if key != "network" && key != "channel" {
                    shown.push_str(&format!(
                        "<p>{}:</p><pre>{}</pre>",
                        esc(labels[key].as_str().unwrap_or(key)),
                        esc(value.as_str().unwrap_or(""))
                    ));
                }
            }
        }
        let nonce = random_b64url(16);
        let lost = target.is_some() && has_code && self.run.is_none();
        let mut script = String::new();
        let mut csp = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; frame-ancestors 'none'".to_owned();
        if let Some(run) = &self.run {
            let show_copy = format!(
                "var o=document.getElementById('copy');if(o){{o.textContent='';Object.keys(d).forEach(function(k){{if(k==='type'||k==='network'||k==='channel')return;var p=document.createElement('p');p.textContent=({}[k]||k)+':';var v=document.createElement('pre');v.textContent=String(d[k]);o.appendChild(p);o.appendChild(v);}});}}",
                script_value(&labels)
            );
            let hand = target
                .map(|t| format!("try{{if(window.opener){{window.opener.postMessage(d,{t});window.close();return;}}}}catch(e){{}}"))
                .unwrap_or_default();
            script = format!(
                "<script nonce=\"{nonce}\">function done(r){{var d=Object.assign({{type:{}}},r);{hand}{show_copy}}}\n{}</script>",
                script_value(&json!(self.kind)),
                run.script
            );
            let hosts = run.hosts;
            csp = format!(
                "default-src 'none'; script-src 'nonce-{nonce}' {hosts}; connect-src {hosts}; frame-src {hosts}; img-src {hosts} data:; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
            );
        } else if let (Some(t), Some(Value::Object(result))) = (target, self.result) {
            let mut data = json!({"type":self.kind});
            if let Some(o) = data.as_object_mut() {
                o.extend(result);
            }
            let show = if lost {
                let address = self
                    .address
                    .map(|s| script_value(&json!(s)))
                    .unwrap_or_else(|| "location.href.replace(/#.*$/,'')".to_owned());
                format!(
                    "var s=document.getElementById('said'),l=document.getElementById('lost'),a=document.getElementById('lost-address');if(s)s.hidden=true;if(a)a.textContent={address};if(l)l.hidden=false;"
                )
            } else {
                String::new()
            };
            script = format!(
                "<script nonce=\"{nonce}\">(function(){{try{{if(window.opener){{window.opener.postMessage({},{t});window.close();return;}}}}catch(e){{}}{show}}})();</script>",
                script_value(&data)
            );
        }
        if !self.fields.is_empty() {
            script.push_str(&format!("<script nonce=\"{nonce}\">{ONCE}</script>"));
        }
        if self.closes {
            script.push_str(&format!("<script nonce=\"{nonce}\">window.close()</script>"));
        }
        let lost_block = if lost {
            format!(r#"<div id="lost" hidden><p>{}</p><pre id="lost-address"></pre></div>"#, esc(NOT_FINISHED))
        } else {
            String::new()
        };
        let said = format!(r#"<p id="said">{}</p>"#, esc(self.message));
        let (title, style, content) = if let Some(heading) = self.heading {
            if self.run.is_none() {
                csp.push_str("; img-src data:");
            }
            let heading = esc(heading);
            let host = match self.origin {
                None => "Shown on this page, to copy".to_owned(),
                Some(origin) if origin.is_empty() && self.recipient.is_none() => String::new(),
                Some(origin) => match url_host(origin) {
                    Some(host) => host,
                    None => return failed(),
                },
            };
            let product = esc(&self.recipient.as_ref().map(|r| r.product.clone()).unwrap_or_else(|| product_name(None)));
            let named = if let Some(who) = self.recipient {
                format!(
                    "<dl><dt>Sub-account</dt><dd>{}</dd><dt>Account</dt><dd>{}</dd><dt>Started by</dt><dd>{}</dd><dt>Goes back to</dt><dd>{}</dd></dl>",
                    esc(&who.sub_account),
                    esc(&who.account),
                    esc(who.user.as_deref().unwrap_or("Not named")),
                    esc(&host)
                )
            } else if !heading.is_empty() && self.origin.is_some_and(|o| !o.is_empty()) {
                format!("<dl><dt>Goes back to</dt><dd>{}</dd></dl>", esc(&host))
            } else {
                String::new()
            };
            let fields: String = self
                .fields
                .iter()
                .map(|(n, v)| format!(r#"<input type="hidden" name="{}" value="{}">"#, esc(n), esc(v)))
                .collect();
            let form = if fields.is_empty() {
                String::new()
            } else {
                format!(
                    r#"<form method="get">{fields}<button name="answer" value="connect">Connect</button><button class="second" name="answer" value="cancel">Cancel</button></form>"#
                )
            };
            let body = self.run.as_ref().map(|r| r.body).unwrap_or(&shown);
            let content = format!(
                r#"<main><header><img src="{MARK}" alt="" width="32" height="32">{product}</header><section><h1>{heading}</h1>{said}{lost_block}{named}{form}{body}<div id="copy"></div></section></main>"#
            );
            (format!("{heading} · {product}"), STYLES, content)
        } else {
            let body = self.run.map(|r| r.body.to_owned()).unwrap_or_else(|| format!("{lost_block}{shown}"));
            (
                "Sign-in".into(),
                "body{font-family:system-ui,sans-serif;max-width:40rem;margin:3rem auto;padding:0 1rem}",
                format!(r#"{said}{body}<div id="copy"></div>"#),
            )
        };
        let html = format!(
            r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>{title}</title><style>{style}</style></head><body><!--email_off-->{content}<!--/email_off-->{script}</body></html>"#
        );
        let mut reply = private_reply();
        reply.header("content-security-policy", csp);
        reply.body(self.status, Some("text/html; charset=utf-8"), html.into_bytes())
    }
}

const ONCE: &str = "(function(){var f=document.querySelector('form'),b=f.querySelectorAll('button');function set(on,p){b.forEach(function(x){x.disabled=on;x.setAttribute('aria-busy',on&&x===p);});}f.addEventListener('submit',function(e){setTimeout(function(){set(true,e.submitter);},0);setTimeout(function(){set(false);},30000);});addEventListener('pageshow',function(){set(false);});})();";
const MARK: &str = "data:image/png;base64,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";
const STYLES: &str = r#"
  :root { color-scheme: light; font: 100%/1.55 Inter, system-ui, sans-serif; color: #192330; background: #f3f5f8; }
  * { box-sizing: border-box; }
  body { margin: 0; padding: clamp(2rem, 10vh, 7rem) 1rem; }
  main { max-width: 30rem; margin: auto; }
  header { display: flex; align-items: center; gap: .5rem; margin: 0 0 1.25rem .25rem; font-weight: 720; font-size: 1.25rem; letter-spacing: -.04em; }
  header img { width: 2rem; height: 2rem; border-radius: .45rem; }
  section { padding: clamp(1.3rem, 6vw, 2.25rem); border-radius: 1.25rem; border: 1px solid #d9dfe7; background: white; box-shadow: 0 6px 20px #2336500a; }
  h1 { font-size: clamp(1.65rem, 5vw, 2rem); line-height: 1.15; letter-spacing: -.045em; margin: 0 0 1rem; }
  p { margin: 0 0 1.1rem; }
  dl { margin: 1.4rem 0; padding-block: .9rem; border-block: 1px solid #e2e6ec; }
  dt { font-size: .85rem; color: #526173; }
  dd { margin: .15rem 0 0; font-weight: 600; overflow-wrap: anywhere; }
  button { display: block; width: 100%; border: 0; border-radius: .6rem; padding: .85rem 1rem; background: #233449; color: white; font: inherit; font-weight: 650; cursor: pointer; }
  button:hover:not(:disabled) { background: #17263a; }
  button + button { margin-top: .6rem; }
  button.second { background: white; color: #233449; box-shadow: inset 0 0 0 1px #c9d2dd; }
  button.second:hover { background: #f3f5f8; }
  button:focus-visible { outline: 3px solid #5377ba; outline-offset: 3px; }
  button:disabled { background: #e1e6ed; color: #485463; cursor: wait; }
  button[aria-busy=true] { display: flex; align-items: center; justify-content: center; gap: .5rem; }
  button[aria-busy=true]::before { content: ""; width: 1em; height: 1em; border: 2px solid; border-inline-end-color: transparent; border-radius: 50%; animation: turn 1s linear infinite; }
  @keyframes turn { to { transform: rotate(1turn); } }
  @media (prefers-reduced-motion: reduce) { button[aria-busy=true]::before { animation: none; } }
  #said, #status { color: #526173; font-size: .9rem; margin: .65rem 0 0; }
  #said:empty, #status:empty { display: none; }
  pre { white-space: pre-wrap; overflow-wrap: anywhere; }
"#;
