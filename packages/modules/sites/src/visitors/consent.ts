// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

const attr = (text: string) => text.replace(/&/g, '&amp;').replace(/"/g, '&quot;').replace(/</g, '&lt;');

export const CONSENT_LOADER =
  "(function(){var d=document,m=d.querySelector('meta[name=\"ps-site\"]'),k=m?m.getAttribute('content'):'',S='ps-consent:'+k;function t(){try{return localStorage.getItem(S)}catch(e){return null}}function run(p){d.querySelectorAll('template[data-ps-purpose]').forEach(function(x){if(p.indexOf(x.getAttribute('data-ps-purpose'))<0)return;var f=x.content;f.querySelectorAll('script').forEach(function(o){var n=d.createElement('script');for(var i=0;i<o.attributes.length;i++)n.setAttribute(o.attributes[i].name,o.attributes[i].value);n.text=o.text;o.replaceWith(n)});x.replaceWith(f)})}window.psConsent={siteKey:k,token:t,apply:run,open:function(){var p=window.psConsent;if(p.show)p.show();else p.wanted=true}};var u=m&&m.getAttribute('data-src');if(u){var s=d.createElement('script');s.async=true;s.src=u;s.setAttribute('data-site-key',k);d.head.appendChild(s)}})();";

export const PERSON_LOADER =
  "(function(){var K='ps-person';function get(){try{return JSON.parse(sessionStorage.getItem(K)||'null')}catch(e){return null}}window.addEventListener('message',function(e){var d=e.data;if(!d||typeof d!=='object')return;var from=null;document.querySelectorAll('iframe').forEach(function(f){if(f.contentWindow===e.source)from=f});if(!from)return;if(d.type==='ps-person'&&from.classList.contains('ps-form')&&d.person&&typeof d.person==='object'){try{sessionStorage.setItem(K,JSON.stringify(d.person))}catch(x){}}if(d.type==='ps-height'&&typeof d.height==='number'&&d.height>0){from.style.minHeight='0';from.style.height=Math.min(20000,Math.ceil(d.height))+'px'}if(d.type==='ps-ready'&&from.classList.contains('ps-calendar')){var p=get();if(p)try{e.source.postMessage({type:'ps-prefill',person:p},new URL(from.src).origin)}catch(x){}}})})();";

export function consentHead(siteKey: string, bannerSrc: string): string {
  return `<meta name="ps-site" content="${attr(siteKey)}" data-src="${attr(bannerSrc)}"><script>${CONSENT_LOADER}</script><script>${PERSON_LOADER}</script>`;
}
