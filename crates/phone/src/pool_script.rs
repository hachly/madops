// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::json::stringify;
use madops_base::seams::declared::platform::PublicScript;
use serde_json::json;

use crate::tools::menus::POOL_TOKEN;

pub struct PoolScript;

pub const POOL_SCRIPT: PoolScript = PoolScript;

impl PublicScript for PoolScript {
    fn path(&self) -> &str {
        "phone/pools"
    }

    fn token_kind(&self) -> &str {
        POOL_TOKEN
    }

    fn source(&self, api_origin: &str, pool_id: &str) -> String {
        let api = stringify(&json!(api_origin));
        let pool = stringify(&json!(pool_id));
        format!(
            r#"(function(){{var api={api},pool={pool},v;
try{{v=localStorage.getItem('ps-pool-visitor');if(!v){{v=(crypto.randomUUID?crypto.randomUUID():Date.now()+'-'+Math.random().toString(36).slice(2));localStorage.setItem('ps-pool-visitor',v);}}}}catch(e){{}}
var q=new URLSearchParams(location.search),src=q.get('utm_source')||q.get('gclid')&&'google-ads'||q.get('fbclid')&&'facebook-ads'||(document.referrer?new URL(document.referrer).hostname:'');
var body={{poolId:pool,page:location.href.slice(0,2000)}};if(src)body.source=src.slice(0,500);if(v)body.visitor=v;
fetch(api+'/number-pools/show',{{method:'POST',headers:{{'content-type':'application/json'}},body:JSON.stringify(body)}}).then(function(r){{return r.ok?r.json():null;}}).then(function(a){{
var n=a&&a.data&&a.data.number;if(!n)return;var swap=function(){{var marked=document.querySelectorAll('[data-pool-number]');
if(marked.length){{marked.forEach(function(e){{e.textContent=n;if(e.tagName==='A')e.setAttribute('href','tel:'+n);}});return;}}
document.querySelectorAll('a[href^="tel:"]').forEach(function(e){{if(/\d/.test(e.textContent||''))e.textContent=n;e.setAttribute('href','tel:'+n);}});}};
document.readyState==='loading'?document.addEventListener('DOMContentLoaded',swap):swap();}}).catch(function(){{}});}})();
"#
        )
    }
}
