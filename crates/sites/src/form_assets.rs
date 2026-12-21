// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub const FORM_CSS: &str = r####"
:root{--ps-p:var(--button-colour,var(--colour-primary,#2563eb));--ps-on-p:var(--button-text,var(--colour-button-text,#fff));--ps-bg:var(--colour-background,#fff);--ps-tx:var(--colour-text,#1f2937);
--ps-font:var(--font-body,"Inter",ui-sans-serif,system-ui,-apple-system,"Segoe UI",Roboto,sans-serif);--ps-head:var(--font-heading,var(--ps-font));
--ps-line:var(--field-border,color-mix(in srgb,var(--ps-tx) 18%,transparent));--ps-muted:color-mix(in srgb,var(--ps-tx) 66%,var(--ps-bg));
--ps-field:var(--field-background,color-mix(in srgb,var(--ps-tx) 3%,var(--ps-bg)));--ps-r:var(--field-radius,10px);--ps-br:var(--button-radius,var(--radius-button,10px));
--ps-tint:color-mix(in srgb,var(--ps-p) 9%,var(--ps-bg));--ps-ring:color-mix(in srgb,var(--ps-p) 28%,transparent)}
*,*::before,*::after{box-sizing:border-box}
html{background:var(--page-background,color-mix(in srgb,var(--ps-tx) 4%,var(--ps-bg)))}html.ps-framed{background:transparent}
body{margin:0;color:var(--ps-tx);font-family:var(--ps-font);font-size:16px;line-height:1.5;-webkit-font-smoothing:antialiased;text-rendering:optimizeLegibility}
.ps-page{min-height:100vh;display:flex;align-items:flex-start;justify-content:center;padding:clamp(16px,6vh,72px) 16px}
.ps-framed .ps-page{min-height:0;padding:4px 2px}
.ps-card{width:100%;max-width:640px;background:var(--ps-bg);border:1px solid var(--ps-line);border-radius:16px;padding:clamp(24px,5vw,44px);box-shadow:0 1px 2px rgba(16,24,40,.04),0 12px 32px -12px rgba(16,24,40,.14)}
.ps-framed .ps-card{max-width:none;background:transparent;border:0;border-radius:0;padding:0;box-shadow:none}
.ps-framed.ps-own .ps-card{background:var(--ps-bg);border:1px solid var(--ps-line);border-radius:16px;padding:clamp(20px,4vw,32px)}
.ps-title{font-family:var(--ps-head);font-size:clamp(24px,4vw,30px);line-height:1.2;font-weight:700;letter-spacing:-.01em;margin:0 0 28px}
.ps-framed .ps-title{display:none}
.ps-progress{height:4px;border-radius:4px;background:color-mix(in srgb,var(--ps-tx) 10%,transparent);margin:0 0 28px;overflow:hidden}
.ps-progress>span{display:block;height:100%;width:0;background:var(--ps-p);border-radius:inherit;transition:width .35s cubic-bezier(.2,.7,.2,1)}
form{margin:0}fieldset{border:0;margin:0;padding:0;min-width:0}
.ps-screen{display:flex;flex-direction:column;gap:22px}.ps-screen[hidden],.ps-field[hidden]{display:none}
form[data-paged] .ps-screen{animation:ps-in .32s cubic-bezier(.2,.7,.2,1)}
form[data-paged] .ps-screen .ps-label{font-family:var(--ps-head);font-size:clamp(20px,3.2vw,24px);line-height:1.3;font-weight:600;margin-bottom:16px}
@keyframes ps-in{from{opacity:0;transform:translateY(10px)}to{opacity:1;transform:none}}
.ps-label{display:block;font-size:15px;font-weight:600;line-height:1.35;margin:0 0 8px;padding:0}
.ps-req{color:var(--ps-p)}
.ps-input{display:block;width:100%;min-height:48px;padding:12px 14px;font:inherit;font-size:16px;color:inherit;background:var(--ps-field);border:1.5px solid var(--ps-line);border-radius:var(--ps-r);outline:0;transition:border-color .15s,box-shadow .15s,background .15s;-webkit-appearance:none;appearance:none}
textarea.ps-input{min-height:120px;resize:vertical}
select.ps-input{padding-inline-end:40px;background-image:linear-gradient(45deg,transparent 50%,currentColor 50%),linear-gradient(135deg,currentColor 50%,transparent 50%);background-position:calc(100% - 20px) 50%,calc(100% - 15px) 50%;background-size:5px 5px;background-repeat:no-repeat}
.ps-input::placeholder{color:var(--ps-muted);opacity:.8}
.ps-input:hover{border-color:color-mix(in srgb,var(--ps-tx) 32%,transparent)}
.ps-input:focus,.ps-input:focus-visible{border-color:var(--ps-p);box-shadow:0 0 0 4px var(--ps-ring);background:var(--ps-bg)}
.ps-address{display:grid;grid-template-columns:1fr 1fr;gap:10px}.ps-address>:first-child{grid-column:1/-1}
.ps-options{display:grid;gap:10px}
.ps-option{position:relative;display:flex;align-items:center;gap:12px;min-height:52px;padding:12px 14px;border:1.5px solid var(--ps-line);border-radius:var(--ps-r);background:var(--ps-field);cursor:pointer;transition:border-color .15s,background .15s,transform .1s}
.ps-option:hover{border-color:color-mix(in srgb,var(--ps-p) 55%,var(--ps-line))}
.ps-option:active{transform:scale(.995)}
.ps-option input{position:absolute;opacity:0;width:1px;height:1px;margin:0}
.ps-letter{flex:none;display:inline-grid;place-items:center;width:26px;height:26px;border-radius:7px;border:1.5px solid var(--ps-line);font-size:12px;font-weight:700;color:var(--ps-muted);background:var(--ps-bg)}
.ps-option-text{flex:1;font-weight:500}
.ps-option:has(input:checked){border-color:var(--ps-p);background:var(--ps-tint)}
.ps-option:has(input:checked) .ps-letter{background:var(--ps-p);border-color:var(--ps-p);color:var(--ps-on-p)}
.ps-option:has(input:focus-visible){box-shadow:0 0 0 4px var(--ps-ring)}
.ps-check{display:flex;align-items:flex-start;gap:12px}
.ps-check label{font-size:15px;line-height:1.45;cursor:pointer}
.ps-check input{flex:none;width:20px;height:20px;margin:1px 0 0;accent-color:var(--ps-p);cursor:pointer}
.ps-help{margin:8px 0 0;font-size:13px;line-height:1.5;color:var(--ps-muted)}.ps-tick .ps-help{padding-inline-start:32px}
.ps-output{display:block;font-size:22px;font-weight:700;font-variant-numeric:tabular-nums}
.ps-error{display:block;color:#d92d20;font-size:13px;font-weight:500;margin-top:6px}
.ps-invalid .ps-input,.ps-invalid .ps-option{border-color:#d92d20}
.ps-actions{display:flex;align-items:center;gap:12px;margin-top:30px}
.ps-actions button{font:inherit;font-size:16px;font-weight:600;min-height:48px;border-radius:var(--ps-br);cursor:pointer;transition:filter .15s,transform .1s,box-shadow .15s}
button[type=submit]{flex:1;padding:12px 24px;background:var(--ps-p);color:var(--ps-on-p);border:0;box-shadow:0 1px 2px rgba(16,24,40,.08)}
button[type=submit]:hover{filter:brightness(1.07)}button[type=submit]:active{transform:translateY(1px)}
button[type=submit]:disabled{opacity:.6;cursor:progress}
button:focus-visible{outline:0;box-shadow:0 0 0 4px var(--ps-ring)}
.ps-back{padding:12px 18px;background:transparent;color:inherit;border:1.5px solid var(--ps-line)}.ps-back:hover{background:var(--ps-field)}.ps-back[hidden]{display:none}
#ps-status{margin:14px 0 0;font-size:14px;color:var(--ps-muted);min-height:1em}#ps-status:empty{display:none}#ps-status a{color:var(--ps-p);font-weight:600}
.ps-done,.ps-closed{text-align:center;padding:24px 0 8px}
.ps-done::before{content:"";display:block;width:56px;height:56px;margin:0 auto 18px;border-radius:50%;background:var(--ps-tint) no-repeat center/26px;background-image:url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='%2316a34a' stroke-width='2.5' stroke-linecap='round' stroke-linejoin='round'%3E%3Cpath d='M20 6 9 17l-5-5'/%3E%3C/svg%3E");animation:ps-in .4s cubic-bezier(.2,.7,.2,1)}
.ps-done h2{font-family:var(--ps-head);font-size:24px;line-height:1.25;margin:0 0 8px}
.ps-scored::before{display:none}
.ps-score{position:relative;display:grid;place-content:center;justify-items:center;width:140px;height:140px;margin:0 auto 20px;border-radius:50%;background:conic-gradient(var(--ps-tier,var(--ps-p)) calc(var(--ps-pct,1) * 1turn),color-mix(in srgb,var(--ps-tx) 10%,transparent) 0);animation:ps-in .5s cubic-bezier(.2,.7,.2,1)}
.ps-score::before{content:"";position:absolute;inset:11px;border-radius:50%;background:var(--ps-bg)}
.ps-score strong,.ps-score span{position:relative}.ps-score strong{font-family:var(--ps-head);font-size:42px;line-height:1;font-variant-numeric:tabular-nums}.ps-score span{font-size:13px;color:var(--ps-muted);margin-top:4px}
.ps-done h2.ps-tier{display:inline-block;font-family:var(--ps-font);font-size:15px;font-weight:700;padding:5px 14px;border-radius:999px;color:var(--ps-tier,var(--ps-p));background:color-mix(in srgb,var(--ps-tier,var(--ps-p)) 14%,transparent);margin:0 0 14px}
.ps-result-button{display:inline-block;margin-top:22px;padding:13px 26px;border-radius:var(--ps-br);background:var(--ps-tier,var(--ps-p));color:var(--ps-on-p);font-weight:600;text-decoration:none}.ps-result-button:hover{filter:brightness(1.07)}.ps-done p,.ps-closed p{margin:0;font-size:17px}
.ps-cover{display:block;width:calc(100% + 2*clamp(24px,5vw,44px));max-width:none;height:clamp(140px,26vw,220px);object-fit:cover;margin:calc(-1*clamp(24px,5vw,44px)) calc(-1*clamp(24px,5vw,44px)) 28px;border-radius:15px 15px 0 0}
.ps-logo{display:block;max-height:44px;max-width:180px;width:auto;margin:0 0 20px}
.ps-title+.ps-intro{margin-top:-16px}.ps-framed .ps-title+.ps-intro{margin-top:0}.ps-intro{margin:0 0 28px;font-size:16px;line-height:1.6;color:var(--ps-muted);white-space:pre-line}
.ps-picking .ps-field,.ps-picking .ps-title,.ps-picking .ps-intro{cursor:pointer;outline:2px dashed transparent;outline-offset:6px;border-radius:6px;transition:outline-color .12s}.ps-picking .ps-field:hover,.ps-picking .ps-title:hover,.ps-picking .ps-intro:hover{outline-color:var(--ps-p)}
.ps-text{margin:0;font-size:16px;line-height:1.6}.ps-block-frame{display:block;width:100%;height:120px;border:0;background:transparent;color-scheme:normal}
html.ps-plain .ps-card{background:transparent;border:0;box-shadow:none}
@media (max-width:560px){.ps-cover{width:calc(100% + 32px);margin:-16px -16px 24px;border-radius:15px 15px 0 0}html:not(.ps-framed){background:var(--ps-bg)}.ps-page{padding:12px}.ps-card{border:0;box-shadow:none;padding:16px}.ps-actions{position:sticky;bottom:0;padding:12px 0;margin-bottom:-12px;background:var(--ps-bg)}.ps-framed .ps-actions{position:static;background:transparent}}
@media (prefers-reduced-motion:reduce){*{animation:none!important;transition:none!important}}
"####;

pub const FORM_SCRIPT: &str = r####"(function(){var f=document.querySelector('form[data-form]');if(!f)return;
if(window.parent!==window&&document.referrer){try{var to=new URL(document.referrer).origin,tall=0,tell=function(){var n=Math.ceil(document.body.getBoundingClientRect().height)+32;if(n!==tall){tall=n;window.parent.postMessage({type:'ps-height',height:n},to)}};tell();if(window.ResizeObserver)new ResizeObserver(tell).observe(document.body)}catch(e){}}
var queue=Promise.resolve(),api=f.getAttribute('data-api'),id=f.getAttribute('data-form'),kind=f.getAttribute('data-kind'),st=document.getElementById('ps-status'),D='ps-form-device:'+id,sess=null,code=null,rid=null;
var preview=f.hasAttribute('data-preview'),widget=document.getElementById('ps-visitor-check'),prompt=null,attempts={};
async function post(body){
  var h={'content-type':'application/json'};
  if(widget){
    if(!prompt){
      var opened=await fetch(api+'/sites/forms/open?'+new URLSearchParams({id:id}),{headers:sess?{'Visitor-Session':sess}:{},credentials:'omit'});
      sess=opened.headers.get('Visitor-Session')||sess;
      var reply=await opened.json();
      if(!opened.ok||!reply.data||!reply.data.turnstile||!sess)throw new Error('The visitor check could not start.');
      prompt=reply.data.turnstile;
    }
    h['Turnstile-Response']=await window.psFormProof(widget,prompt);
  }
  if(sess)h['Visitor-Session']=sess;
  var slot=body.partial?'partial':'final',snapshot=JSON.stringify(body);
  if(!attempts[slot]||attempts[slot].snapshot!==snapshot)attempts[slot]={snapshot:snapshot,key:uid()};
  body.idempotencyKey=attempts[slot].key;
  var r=await fetch(api+'/sites/forms/submit',{method:'POST',headers:h,body:JSON.stringify(body),credentials:'omit'});
  sess=r.headers.get('Visitor-Session')||sess;
  var j=await r.json();
  if(r.ok&&j.data)delete attempts[slot];
  return {ok:r.ok,j:j};
}
window.addEventListener('message',function(e){var d=e.data;if(!d||d.type!=='ps-height')return;f.querySelectorAll('iframe.ps-block-frame').forEach(function(x){if(x.contentWindow!==e.source)return;var n=Number(d.height);if(isFinite(n))x.style.height=Math.max(0,Math.min(4000,Math.ceil(n)))+'px'})});
if(preview){var picking=false;window.addEventListener('message',function(e){var d=e.data;if(e.source!==window.parent||!d||d.type!=='ps-pick-mode')return;picking=!!d.on;document.documentElement.classList.toggle('ps-picking',picking)});
document.addEventListener('click',function(e){if(!picking)return;var x=e.target&&e.target.closest&&e.target.closest('.ps-field,.ps-title,.ps-intro');if(!x)return;e.preventDefault();e.stopPropagation();var k=x.getAttribute('data-key')||(x.classList.contains('ps-title')?'heading':'intro'),l=x.querySelector('.ps-label,legend,label'),t=(l?l.textContent:x.textContent||'').trim();if(t.slice(-1)==='*')t=t.slice(0,-1).trim();t=t.slice(0,200);window.parent.postMessage({type:'ps-picked',key:k,label:t},'*')},true)}
var screens=[].slice.call(f.querySelectorAll('.ps-screen')),paged=f.hasAttribute('data-paged')&&screens.length>1,at=0,trail=[];
var btn=f.querySelector('button[type=submit]'),back=f.querySelector('.ps-back'),bar=document.querySelector('.ps-progress>span'),sendText=btn.textContent,nextText=btn.getAttribute('data-next')||'Next';
function get(k){try{return localStorage.getItem(k)}catch(e){return null}}
function put(k,v){try{localStorage.setItem(k,v)}catch(e){}}
function say(t){st.textContent=t}
function uid(){return window.crypto&&crypto.randomUUID?crypto.randomUUID():String(Date.now())+String(Math.random()).slice(2)}
function clear(){f.querySelectorAll('.ps-error').forEach(function(e){e.remove()});f.querySelectorAll('.ps-invalid').forEach(function(e){e.classList.remove('ps-invalid')})}
function boxOf(key){var b=null;f.querySelectorAll('.ps-field').forEach(function(x){if(!b&&x.getAttribute('data-key')===key)b=x});return b}
function mark(key,msg){var box=boxOf(key),el=null;if(!box)f.querySelectorAll('[name],[data-address]').forEach(function(x){if(!el&&(x.getAttribute('name')===key||x.getAttribute('data-address')===key))el=x});if(!box&&!el){say(msg);return}
if(box&&paged){var s=box.closest('.ps-screen'),i=screens.indexOf(s);if(i>=0&&i!==at){trail=trail.filter(function(t){return t<i});show(i)}}
var m=document.createElement('small');m.className='ps-error';m.setAttribute('role','alert');m.textContent=msg;if(box){box.classList.add('ps-invalid');box.appendChild(m)}else el.insertAdjacentElement('afterend',m)}
function answers(){var a={};f.querySelectorAll('[data-address]').forEach(function(fs){var o={};fs.querySelectorAll('input').forEach(function(i){var p=i.name.slice(8);if(!i.value)return;if(p==='lines')o.lines=[i.value];else o[p]=i.value});a[fs.getAttribute('data-address')]=o});
Array.prototype.forEach.call(f.elements,function(el){if(!el.name||el.name.indexOf('address.')===0||el.type==='submit'||el.name==='ps-code')return;
if(el.type==='radio'){if(el.checked)a[el.name]=el.value;return}
if(el.type==='checkbox'){if(el.hasAttribute('data-multi')){a[el.name]=a[el.name]||[];if(el.checked)a[el.name].push(el.value)}else a[el.name]=el.checked;return}
if(el.type==='number'){if(el.value==='')return;var cur=el.getAttribute('data-currency');a[el.name]=cur?{amountMicros:Math.round(Number(el.value)*1e6),currency:cur}:Number(el.value)}else if(el.value!=='')a[el.name]=el.value});return a}
function same(v,e){if(v===undefined)v=null;if(typeof v==='string'&&typeof e==='string')return v.trim().toLowerCase()===e.trim().toLowerCase();return JSON.stringify(v)===JSON.stringify(e)}
function rule(x,name){try{return JSON.parse(x.getAttribute(name))}catch(e){return null}}
function relook(){var a=answers();f.querySelectorAll('.ps-field[data-show-when]').forEach(function(x){var c=rule(x,'data-show-when');if(c)x.hidden=!same(a[c.field],c.equals)})}
function asks(s){return [].some.call(s.querySelectorAll('.ps-field'),function(x){return !x.hidden})}
function nextOf(i){var a=answers(),js=rule(screens[i],'data-jumps')||[];for(var k=0;k<js.length;k++){var j=js[k];if(!j.when||same(a[j.when.field],j.when.equals)){for(var t=i+1;t<screens.length;t++)if(screens[t].getAttribute('data-slide')===j.slide)return t}}
for(var n=i+1;n<screens.length;n++)if(asks(screens[n]))return n;return -1}
function show(i){screens.forEach(function(s,j){s.hidden=j!==i});at=i;var last=nextOf(i)===-1;btn.textContent=last?sendText:nextText;back.hidden=trail.length===0;if(bar)bar.style.width=Math.round(100*(i+1)/screens.length)+'%'}
function fine(i){var a=answers(),ok=true;screens[i].querySelectorAll('.ps-field[data-required]').forEach(function(x){if(x.hidden)return;var k=x.getAttribute('data-key'),v=a[k];if(v===undefined||v===''||v===false||(v&&v.length===0)||(typeof v==='object'&&v!==null&&!v.length&&!Object.keys(v).length)){ok=false;mark(k,'This is required.')}});
screens[i].querySelectorAll('input[type=email]').forEach(function(el){if(el.value&&el.validity&&el.validity.typeMismatch){ok=false;mark(el.name,'This must be an email address.')}});return ok}
function savedScreenKey(screen){return screen.getAttribute('data-slide')||screen.querySelector('.ps-field[data-key]')?.getAttribute('data-key')}
function save(){var savedScreen=paged&&kind==='survey'?savedScreenKey(screens[at]):null;if((kind!=='survey'&&kind!=='quiz')||!api||preview||self.origin==='null')return;var body={formId:id,answers:answers(),partial:true,pageUrl:(window.parent!==window&&document.referrer?document.referrer:location.href).slice(0,2000)};if(rid)body.responseId=rid;var dev=get(D);if(dev)body.deviceToken=dev;var saved=queue.then(async function(){if(rid)body.responseId=rid;var dv=get(D);if(dv)body.deviceToken=dv;var x=await post(body),d=x.j&&x.j.data;if(!x.ok||!d)throw new Error('The answers could not be saved.');if(d.responseId)rid=d.responseId;if(d.deviceToken)put(D,d.deviceToken);if(savedScreen&&rid)put(D+':slide',JSON.stringify([rid,savedScreen]))});
queue=saved.catch(function(){});return saved}
function go(){if(btn.disabled)return;clear();if(!fine(at))return;var n=nextOf(at);if(n===-1){send();return}
function advance(){trail.push(at);show(n);var first=screens[n].querySelector('input:not([type=hidden]),select,textarea');if(first&&first.type!=='radio'&&first.type!=='checkbox')try{first.focus({preventScroll:true})}catch(e){}}
var saved=save();if(!widget||!saved){advance();return}
btn.disabled=true;back.disabled=true;say('Saving...');
saved.then(function(){say('');advance()},function(){say('Your answers could not be saved. Check your connection and try again.')}).finally(function(){btn.disabled=false;back.disabled=false})}
var touched=false,sent=false;f.addEventListener('input',function(){touched=true;relook()});
window.addEventListener('beforeunload',function(e){if(paged&&touched&&!sent&&!preview){e.preventDefault();e.returnValue=''}});f.addEventListener('change',function(e){relook();var t=e.target;if(paged&&t.type==='radio'){var s=t.closest('.ps-screen');if(s&&[].filter.call(s.querySelectorAll('.ps-field:not(.ps-content)'),function(x){return !x.hidden}).length===1&&nextOf(at)!==-1)setTimeout(go,280)}if(paged)show(at)});
back.addEventListener('click',function(){clear();if(trail.length)show(trail.pop())});
document.addEventListener('keydown',function(e){if(!paged||e.metaKey||e.ctrlKey||e.altKey||!/^[a-z]$/i.test(e.key))return;var t=e.target;if(t&&(t.tagName==='TEXTAREA'||t.tagName==='SELECT'||(t.tagName==='INPUT'&&t.type!=='radio'&&t.type!=='checkbox')))return;var o=screens[at].querySelector('.ps-option[data-letter="'+e.key.toUpperCase()+'"] input');if(o)o.click()});
function ask(){if(code)return;code=document.createElement('div');code.className='ps-field';var l=document.createElement('label');l.className='ps-label';l.htmlFor='ps-code';l.textContent='Code';var i=document.createElement('input');i.className='ps-input';i.id='ps-code';i.name='ps-code';i.inputMode='numeric';i.autocomplete='one-time-code';i.required=true;code.appendChild(l);code.appendChild(i);f.insertBefore(code,f.querySelector('.ps-actions'))}
function send(){if(btn.disabled)return;clear();if(preview||self.origin==='null'){say('Sending is off in the preview');return}btn.disabled=true;say('Sending...');queue.then(sendNow)}
function sendNow(){var framed=window.parent!==window,body={formId:id,answers:answers(),pageUrl:(framed&&document.referrer?document.referrer:location.href).slice(0,2000)};if(rid)body.responseId=rid;
if(!framed&&document.referrer)body.referrer=document.referrer.slice(0,2000);var dev=get(D);if(dev)body.deviceToken=dev;var c=f.querySelector('[name=ps-code]');if(c&&c.value)body.phoneCode=c.value.trim();
post(body).then(function(x){btn.disabled=false;var d=x.j&&x.j.data,err=x.j&&x.j.error;
if(!x.ok||!d){if(err&&err.fields&&err.fields.length){say('Check the form');err.fields.forEach(function(p){var k=String(p.path);if(k.indexOf('answers.')===0)k=k.slice(8);mark(k.split('.')[0],p.message)})}else say(err&&err.message?err.message:'The form could not be sent. Try again in a moment.');return}
if(d.deviceToken)put(D,d.deviceToken);
if(d.status==='awaiting-code'){ask();say('Enter the code we texted you, then send again');return}
if(d.status==='awaiting-payment'){sent=true;if(!d.payUrl){say('Your answers are kept until the payment is made.');return}var a=document.createElement('a');a.href=d.payUrl;a.target='_top';a.textContent='Continue to payment';st.textContent='';st.appendChild(a);try{window.top.location.href=d.payUrl}catch(e){location.href=d.payUrl}return}
if(framed&&document.referrer){try{var who={};f.querySelectorAll('[data-person]').forEach(function(x){if(x.value)who[x.getAttribute('data-person')]=x.value});window.parent.postMessage({type:'ps-person',person:who},new URL(document.referrer).origin)}catch(e){}}
sent=true;if(d.result&&d.result.url){try{window.top.location.href=d.result.url}catch(e){location.href=d.result.url}return}
var done=document.createElement('div'),R=d.result;done.className='ps-done';done.setAttribute('role','status');
if(R&&R.colour)done.style.setProperty('--ps-tier',R.colour);
if(R&&kind==='quiz'&&typeof R.score==='number'&&R.max){var sc=document.createElement('div');sc.className='ps-score';sc.style.setProperty('--ps-pct',String(Math.max(0,Math.min(1,R.score/R.max))));var n=document.createElement('strong');n.textContent=String(R.score);var of=document.createElement('span');of.textContent='of '+R.max;sc.appendChild(n);sc.appendChild(of);done.appendChild(sc);done.classList.add('ps-scored')}
if(R&&(R.title||R.category)){var hd=document.createElement('h2');if(R.title){hd.className='ps-tier'}hd.textContent=R.title||R.category;done.appendChild(hd)}
var p=document.createElement('p');p.textContent=R&&R.message?R.message:'Thank you. Your answers were sent.';done.appendChild(p);
if(R&&R.button&&R.button.url){var to=R.button.url;if(to.charAt(0)==='/'){try{to=framed&&document.referrer?new URL(to,document.referrer).href:''}catch(e){to=''}}if(to){var go2=document.createElement('a');go2.className='ps-result-button';go2.href=to;go2.target='_top';go2.textContent=R.button.text;done.appendChild(go2)}}
if(bar)bar.style.width='100%';f.replaceWith(done);say('')})
.catch(function(){btn.disabled=false;say('The form could not be sent. Check your connection and try again.')})}
f.addEventListener('submit',function(e){e.preventDefault();if(paged&&nextOf(at)!==-1){go();return}clear();if(paged&&!fine(at))return;send()});
function restoreSurveyAnswers(saved){
  f.querySelectorAll('.ps-field[data-key]').forEach(function(field){
    var key=field.getAttribute('data-key');
    if(!Object.hasOwn(saved,key))return;
    var value=saved[key],address=field.querySelector('[data-address]');
    if(address&&value&&typeof value==='object'){
      address.querySelectorAll('input').forEach(function(input){
        var part=input.name.slice(8),item=value[part];
        input.value=part==='lines'&&Array.isArray(item)?item[0]||'':typeof item==='string'?item:'';
      });
      return;
    }
    field.querySelectorAll('input,textarea,select').forEach(function(input){
      if(input.type==='radio')input.checked=value===input.value;
      else if(input.type==='checkbox')input.checked=Array.isArray(value)?value.includes(input.value):value===true;
      else if(input.hasAttribute('data-currency')&&value&&typeof value.amountMicros==='number')input.value=String(value.amountMicros/1e6);
      else if(typeof value==='string'||typeof value==='number')input.value=String(value);
    });
  });
}
async function resumeSurvey(){
  var device=get(D);
  if(kind!=='survey'||!device||!api||preview||self.origin==='null')return;
  say('Loading your previous answers…');
  f.inert=true;
  try{
    var opened=await fetch(api+'/sites/forms/open?'+new URLSearchParams({id:id,deviceToken:device}),{credentials:'omit',cache:'no-store',signal:AbortSignal.timeout(8000)});
    if(!opened.ok)throw new Error('Survey could not be opened');
    var data=(await opened.json()).data;
    if(!data)throw new Error('Survey could not be opened');
    if(!data.open){say(data.closedMessage||'This survey is closed.');return}
    f.inert=false;
    say('');
    var resume=data.resume;
    sess=opened.headers.get('Visitor-Session')||sess;
    if(data.turnstile)prompt=data.turnstile;
    if(!resume)return;
    rid=resume.responseId;
    restoreSurveyAnswers(resume.answers);
    relook();
    if(!paged)return;
    var bookmark;
    try{bookmark=JSON.parse(get(D+':slide'))}catch(e){}
    var path=[],target=0;
    for(var index=0;index>=0;index=nextOf(index)){
      if(bookmark&&bookmark[0]===rid&&savedScreenKey(screens[index])===bookmark[1]){
        target=path.length;path.push(index);break;
      }
      if(Array.from(screens[index].querySelectorAll('.ps-field[data-key]')).some(function(field){
        var k=field.getAttribute('data-key');return !field.hidden&&Object.hasOwn(resume.answers,k)&&resume.answers[k]!==false;
      }))target=path.length;
      path.push(index);
    }
    trail=path.slice(0,target);
    show(path[target]);
  }catch(e){
    f.inert=true;
    say('Your previous answers could not be loaded. ');
    var retry=document.createElement('button');
    retry.type='button';retry.textContent='Try again';retry.addEventListener('click',resumeSurvey);
    st.appendChild(retry);
  }
}
relook();if(paged)show(0);resumeSurvey()})();"####;

pub const FORM_WIDGET: &str = r#"let loading;
function loadWidget() {
	if (window.turnstile) return Promise.resolve(window.turnstile);
	if (!loading) {
		loading = new Promise((resolve, reject) => {
			const script = document.createElement("script");
			const fail = () => {
				clearTimeout(timeout);
				script.remove();
				reject(new Error("The visitor check could not load."));
			};
			const timeout = setTimeout(fail, 2e4);
			script.onload = () => {
				clearTimeout(timeout);
				if (window.turnstile) resolve(window.turnstile);
				else fail();
			};
			script.onerror = fail;
			script.src = "https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit";
			document.head.append(script);
		}).catch((error) => {
			loading = undefined;
			throw error;
		});
	}
	return loading;
}
export async function proveVisitor(element, prompt, signal) {
	const api = await loadWidget();
	signal?.throwIfAborted();
	let widget;
	let abort;
	try {
		return await new Promise((resolve, reject) => {
			const failed = () => reject(new Error("Complete the visitor check and try again."));
			abort = failed;
			signal?.addEventListener("abort", abort, { once: true });
			widget = api.render(element, {
				sitekey: prompt.siteKey,
				action: prompt.action,
				cData: prompt.cData,
				"response-field": false,
				retry: "never",
				callback: resolve,
				"expired-callback": failed,
				"error-callback": failed,
				"timeout-callback": failed
			});
		});
	} finally {
		if (abort) signal?.removeEventListener("abort", abort);
		if (widget !== undefined) api.remove(widget);
	}
}

window.psFormProof = proveVisitor;"#;
