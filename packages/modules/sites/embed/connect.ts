// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

const script = document.currentScript;
if (script instanceof HTMLScriptElement) {
  const src = new URL(script.src);
  const load = (name: string, attributes: Record<string, string> = {}) => {
    const child = document.createElement('script');
    child.src = new URL(`./${name}.js`, src).href;
    for (const [key, value] of Object.entries(attributes)) child.setAttribute(key, value);
    document.head.appendChild(child);
  };
  const key = script.dataset['siteKey'] === 'site' ? document.querySelector<HTMLMetaElement>('meta[name="ps-site"]')?.content : script.dataset['siteKey'];
  const widget = script.dataset['widgetKey'];
  if (key && script.hasAttribute('data-tracking')) {
    const globals = window as unknown as { pst?: { q: [string, unknown[]][] } & Record<string, unknown> };
    if (!globals.pst) {
      const stub: { q: [string, unknown[]][] } & Record<string, unknown> = { q: [] };
      for (const method of ['track', 'identify', 'consent']) stub[method] = (...args: unknown[]) => stub.q.push([method, args]);
      globals.pst = stub;
    }
    load('track', { 'data-site-key': key, 'data-capture': script.hasAttribute('data-capture') ? 'on' : 'off' });
  }
  if (key && script.hasAttribute('data-consent')) load('consent', { 'data-site-key': key });
  if (widget) load('chat', { 'data-widget-key': widget });
  if (script.hasAttribute('data-forms') && !document.querySelector('script[data-ps-enhance]')) load('forms', { 'data-ps-enhance': '' });
}

export {};
