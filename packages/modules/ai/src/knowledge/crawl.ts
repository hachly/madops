// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { reachOut, type Network } from '@mados/code-runtime';
import { convert } from 'html-to-text';
import { Parser } from 'htmlparser2';
import robotsModule from 'robots-parser';

const robotsParser = robotsModule as unknown as (url: string, contents: string) => { isAllowed(url: string, ua?: string): boolean | undefined };

export const CRAWLER = 'madOpsBot';
const PAGE_BYTES = 2_000_000;

export interface CrawledPage {
  url: string;
  title: string;
  text: string;
}

export type CrawlOutcome = { ok: true; pages: CrawledPage[] } | { ok: false; reason: string; refusedByRules: boolean };

export function siteUrl(text: string): URL | null {
  let url: URL;
  try {
    url = new URL(/^[a-z]+:\/\//i.test(text) ? text : `https://${text}`);
  } catch {
    return null;
  }
  if (url.protocol !== 'https:' && url.protocol !== 'http:') return null;
  if (url.username || url.password) return null;
  url.hash = '';
  return url;
}

async function fetchText(network: Network, url: URL): Promise<{ status: number; type: string; body: string; location: string | null }> {
  const answer = await reachOut(
    { network, allowHosts: new Set([url.hostname]), blocked: [], maxResponseBytes: PAGE_BYTES, signal: AbortSignal.timeout(20_000) },
    { url: url.href, method: 'GET', headers: [['user-agent', `${CRAWLER}/1.0`], ['accept', 'text/html,text/plain;q=0.9']], body: null },
  );
  const header = (name: string) => answer.headers.find(([k]) => k.toLowerCase() === name)?.[1] ?? null;
  return { status: answer.status, type: header('content-type') ?? '', body: Buffer.from(answer.body).toString('utf8'), location: header('location') };
}

const siteBase = (home: URL) => home.hostname.replace(/^www\./, '');

export function onSite(home: URL, host: string): boolean {
  const base = siteBase(home);
  return host === base || host.endsWith(`.${base}`);
}

export function cfEmail(hex: string): string {
  const key = Number.parseInt(hex.slice(0, 2), 16);
  let out = '';
  for (let i = 2; i + 1 < hex.length; i += 2) out += String.fromCharCode(Number.parseInt(hex.slice(i, i + 2), 16) ^ key);
  return out;
}

export function revealEmails(html: string): string {
  return html
    .replace(/<(a|span)\b[^>]*\bdata-cfemail="([0-9a-f]+)"[^>]*>[\s\S]*?<\/\1>/gi, (_m, _tag: string, hex: string) => cfEmail(hex))
    .replace(/(["'])\/cdn-cgi\/l\/email-protection#([0-9a-f]+)\1/gi, (_m, q: string, hex: string) => `${q}mailto:${cfEmail(hex)}${q}`);
}

export function pageRank(url: URL): number {
  const path = `${url.hostname.split('.')[0] ?? ''}/${url.pathname}`.toLowerCase();
  if (/(^|[/.-])(help|helpcenter|support|docs?|documentation|faqs?|kb|knowledge|guides?|pricing|plans|contact|billing|getting-started|how-to|manual|articles?)([/.-]|$)/.test(path)) return 2;
  if (/(^|[/.-])(blog|news|press|posts?|stories|careers|jobs|events|webinars?|podcasts?|tags?|category|categories|author|authors|archive)([/.-]|$)/.test(path) || /\/page\/\d+/.test(path)) return 0;
  return 1;
}

export function readHtml(html: string, base: URL): { title: string; text: string; links: URL[] } {
  let title = '';
  let inTitle = false;
  const links: URL[] = [];
  const parser = new Parser({
    onopentag(name, attributes) {
      if (name === 'title') inTitle = true;
      if (name === 'a' && typeof attributes['href'] === 'string') {
        try {
          const link = new URL(attributes['href'], base);
          link.hash = '';
          links.push(link);
        } catch {
        }
      }
    },
    ontext(text) {
      if (inTitle) title += text;
    },
    onclosetag(name) {
      if (name === 'title') inTitle = false;
    },
  });
  parser.write(html);
  parser.end();
  const text = convert(html, { wordwrap: false, selectors: [{ selector: 'a', options: { ignoreHref: true } }, { selector: 'img', format: 'skip' }, { selector: 'nav', format: 'skip' }, { selector: 'title', format: 'skip' }] });
  return { title: title.trim(), text: text.replace(/\n{3,}/g, '\n\n').trim(), links };
}

export async function siteRules(network: Network, home: URL): Promise<{ allows: (url: URL) => boolean } | { failed: string }> {
  const robots = new URL('/robots.txt', home);
  try {
    const got = await fetchText(network, robots);
    if (got.status === 404 || got.status === 410) return { allows: () => true };
    if (got.status >= 400) return { failed: `the site answered ${got.status} for its rules for crawlers` };
    const rules = robotsParser(robots.href, got.body);
    return { allows: (url) => rules.isAllowed(url.href, CRAWLER) !== false };
  } catch (error) {
    return { failed: error instanceof Error ? error.message : String(error) };
  }
}

export async function crawlSite(network: Network, home: URL, limit: number, skip: ReadonlySet<string>): Promise<CrawlOutcome> {
  const rules = await siteRules(network, home);
  if ('failed' in rules) return { ok: false, reason: rules.failed, refusedByRules: false };
  if (!rules.allows(home)) return { ok: false, reason: `${home.hostname}'s rules for crawlers do not allow it to be read`, refusedByRules: true };
  const rulesOf = new Map<string, Promise<{ allows: (url: URL) => boolean } | { failed: string }>>([[home.hostname, Promise.resolve(rules)]]);
  const allowed = async (url: URL) => {
    if (!rulesOf.has(url.hostname)) rulesOf.set(url.hostname, siteRules(network, new URL('/', url)));
    const its = await rulesOf.get(url.hostname);
    return its !== undefined && 'allows' in its && its.allows(url);
  };
  const hosts = new Set([home.hostname, siteBase(home), `www.${siteBase(home)}`]);
  const pages: CrawledPage[] = [];
  const seen = new Set<string>([home.href]);
  const queue: URL[] = [home];
  let firstFailure: string | null = null;
  while (queue.length > 0 && pages.length < limit) {
    let best = 0;
    for (let i = 1; i < queue.length; i++) if (pageRank(queue[i] as URL) > pageRank(queue[best] as URL)) best = i;
    let url = queue.splice(best, 1)[0];
    if (!url) break;
    if (skip.has(url.href) || !(await allowed(url))) continue;
    let got: Awaited<ReturnType<typeof fetchText>> | null = null;
    try {
      for (let hop = 0; hop <= 5; hop++) {
        got = await fetchText(network, url);
        if (got.status < 300 || got.status >= 400 || got.location === null) break;
        const next: URL = new URL(got.location, url);
        next.hash = '';
        if (!onSite(home, next.hostname) || (next.protocol !== 'https:' && next.protocol !== 'http:') || skip.has(next.href) || !(await allowed(next))) break;
        if (seen.has(next.href) && next.href !== url.href) {
          got = null;
          break;
        }
        seen.add(next.href);
        hosts.add(next.hostname);
        url = next;
      }
    } catch (error) {
      firstFailure ??= error instanceof Error ? error.message : String(error);
      continue;
    }
    if (got === null) continue;
    if (got.status >= 400) {
      firstFailure ??= `${url.pathname} answered ${got.status}${got.status === 403 ? ' (refused)' : ''}`;
      continue;
    }
    if (got.status >= 300) continue;
    const html = /html/i.test(got.type) || /^\s*</.test(got.body);
    const read = html ? readHtml(revealEmails(got.body), url) : { title: url.pathname, text: got.body.trim(), links: [] };
    pages.push({ url: url.href, title: read.title || url.pathname, text: read.text });
    for (const link of read.links) {
      if (!hosts.has(link.hostname) || (link.protocol !== 'https:' && link.protocol !== 'http:')) continue;
      if (seen.has(link.href)) continue;
      seen.add(link.href);
      queue.push(link);
    }
  }
  if (pages.length === 0) return { ok: false, reason: firstFailure ?? `${home.hostname} has no page that could be read`, refusedByRules: false };
  return { ok: true, pages };
}
