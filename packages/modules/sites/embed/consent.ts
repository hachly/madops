// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { apiOf, ownScript, store, stored, visitorCaller } from './api.ts';

type Purpose = 'necessary' | 'preferences' | 'analytics' | 'marketing';
interface Banner {
  show: boolean;
  wording: string;
  scripts: { name: string; purpose: Purpose | null; loads: 'now' | 'after-consent' | 'never' }[];
  optOutLink: boolean;
  choice: Record<string, boolean> | null;
}
interface Loader {
  apply?: (purposes: string[]) => void;
  open?: () => void;
  show?: () => void;
  wanted?: boolean;
}

const OPTIONAL: readonly Purpose[] = ['preferences', 'analytics', 'marketing'];
const WORDS: Record<Purpose, string> = { necessary: 'Necessary', preferences: 'Preferences', analytics: 'Analytics', marketing: 'Marketing' };

async function start(): Promise<void> {
  const script = ownScript('data-site-key');
  if (script === null) return;
  const { key, base } = script;
  const loader = ((window as unknown as { psConsent?: Loader }).psConsent ??= {});
  const api = await apiOf(base, key);
  if (api === null) return;
  const call = visitorCaller(api, `ps-consent-session:${key}`);
  const outside = key.startsWith('trk_');
  const TOKEN = outside ? `ps-track-choice:${key}` : `ps-consent:${key}`;
  const url = location.href.slice(0, 2000);
  const read = await call<Banner>('sites.visitor.banner', { url, siteKey: key, visitorToken: stored(TOKEN) ?? (outside ? stored(`ps-track:${key}`) ?? undefined : undefined) }, { read: true });
  if (!read.ok) return;
  const banner = read.data;
  const applied = new Set<string>();
  const apply = (purposes: readonly string[]) => {
    const fresh = purposes.filter((p) => !applied.has(p));
    for (const p of fresh) applied.add(p);
    if (fresh.length > 0) loader.apply?.(fresh);
  };
  apply([...new Set(banner.scripts.filter((s) => s.loads === 'now').map((s) => s.purpose ?? 'necessary'))]);

  let open: HTMLElement | null = null;
  const show = (choice: Record<string, boolean> | null) => {
    open?.remove();
    const box = document.createElement('div');
    box.setAttribute('role', 'dialog');
    box.setAttribute('aria-label', 'Cookie settings');
    box.className = 'ps-consent';
    box.style.cssText = 'position:fixed;left:16px;right:16px;bottom:16px;z-index:2147483000;max-width:560px;margin:0 auto;padding:16px;background:#fff;color:#111;border:1px solid #ddd;border-radius:12px;box-shadow:0 8px 24px rgba(0,0,0,.15);font:14px/1.45 system-ui,sans-serif';
    const text = document.createElement('p');
    text.style.margin = '0 0 12px';
    text.textContent = banner.wording;
    box.appendChild(text);
    const boxes = new Map<Purpose, HTMLInputElement>();
    for (const purpose of OPTIONAL) {
      const label = document.createElement('label');
      label.style.cssText = 'display:inline-flex;align-items:center;gap:6px;margin:0 16px 8px 0';
      const input = document.createElement('input');
      input.type = 'checkbox';
      input.checked = choice?.[purpose] === true;
      label.append(input, WORDS[purpose]);
      box.appendChild(label);
      boxes.set(purpose, input);
    }
    const row = document.createElement('div');
    row.style.cssText = 'display:flex;flex-wrap:wrap;gap:8px;margin-top:8px';
    const button = (words: string, primary: boolean, choices: () => Partial<Record<Purpose, boolean>>) => {
      const b = document.createElement('button');
      b.type = 'button';
      b.textContent = words;
      b.style.cssText = `padding:8px 14px;border-radius:999px;border:1px solid #111;cursor:pointer;font:inherit;${primary ? 'background:#111;color:#fff' : 'background:#fff;color:#111'}`;
      b.onclick = () => void choose(choices());
      row.appendChild(b);
    };
    button('Accept all', true, () => ({ preferences: true, analytics: true, marketing: true }));
    button('Reject all', false, () => ({ preferences: false, analytics: false, marketing: false }));
    button('Save choices', false, () => Object.fromEntries(OPTIONAL.map((p) => [p, boxes.get(p)?.checked === true])));
    box.appendChild(row);
    document.body.appendChild(box);
    open = box;
  };
  const choose = async (choices: Partial<Record<Purpose, boolean>>) => {
    const kept = await call<{ visitorToken: string }>('sites.visitor.consent', { url, siteKey: key, choices, banner: true, visitorToken: stored(TOKEN) ?? (outside ? stored(`ps-track:${key}`) ?? undefined : undefined) });
    if (!kept.ok) return;
    store(TOKEN, kept.data.visitorToken);
    if (choices.analytics !== true) store(`ps-track:${key}`, null);
    banner.choice = { necessary: true, ...choices };
    apply(['necessary', ...OPTIONAL.filter((p) => choices[p] === true)]);
    open?.remove();
    open = null;
  };

  loader.show = () => show(banner.choice);
  if (outside && banner.optOutLink) {
    const link = document.createElement('button');
    link.type = 'button';
    link.className = 'ps-consent-link';
    link.textContent = 'Cookie settings';
    link.onclick = () => show(banner.choice);
    (document.querySelector('footer') ?? document.body).append(link);
  }
  if (!banner.optOutLink) document.querySelectorAll('.ps-consent-link').forEach((link) => link.remove());
  if (banner.choice !== null) apply(['necessary', ...OPTIONAL.filter((p) => banner.choice?.[p] === true)]);
  if (banner.show || loader.wanted === true) {
    const first = () => show(banner.choice);
    if (document.body) first();
    else document.addEventListener('DOMContentLoaded', first);
  }
}

void start();
