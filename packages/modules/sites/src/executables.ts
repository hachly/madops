// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash } from 'node:crypto';
import { sendLimitMayHold } from '@mados/shared';
import { NeedsPerson, type ToolContext } from '@mados/tools';
import { Parser } from 'htmlparser2';
import { LIBRARY_SCRIPTS, type BuiltFile } from './render/render.ts';
import { CHAT_LOADER } from './tools/chat-widgets.ts';
import { CONSENT_LOADER, PERSON_LOADER } from './visitors/consent.ts';

export type Executables = Map<string, readonly string[]>;

const hash = (text: string) => createHash('sha256').update(text, 'utf8').digest('base64url').slice(0, 32);
const OURS = new Set([...Object.values(LIBRARY_SCRIPTS), CONSENT_LOADER, PERSON_LOADER, CHAT_LOADER].map(hash));
const DATA_TYPES = new Set(['application/ld+json', 'application/json']);
const URL_IN_CODE = /\b(?:https?:|wss?:)?\/\/([a-z0-9-]+(?:\.[a-z0-9-]+)+)/gi;
const FRAMES = new Set(['iframe', 'frame', 'embed', 'object', 'applet', 'portal']);

function hostsIn(text: string): string[] {
  return [...new Set([...text.matchAll(URL_IN_CODE)].map((m) => (m[1] ?? '').toLowerCase()).filter(Boolean))];
}

function hostOf(address: string): string[] {
  const trimmed = address.trim();
  if (!/^(?:[a-z][a-z0-9+.-]*:)?\/\//i.test(trimmed)) return [];
  try {
    return [new URL(trimmed, 'https://site.invalid/').hostname.toLowerCase()];
  } catch {
    return [];
  }
}

function readHtml(file: string, text: string, out: Map<string, string[]>, ignoreFrame: (src: string) => boolean): void {
  let script: { attribs: Record<string, string> } | null = null;
  let inline = '';
  const add = (key: string, hosts: readonly string[]) => {
    const known = out.get(key);
    out.set(key, known ? [...new Set([...known, ...hosts])] : [...hosts]);
  };
  const parser = new Parser(
    {
      onopentag(name, attribs) {
        const tag = name.toLowerCase();
        for (const [attr, value] of Object.entries(attribs)) {
          const a = attr.toLowerCase();
          if (a.startsWith('on')) add(`handler:${a}:${hash(value)}`, hostsIn(value));
          if (/^\s*(javascript|vbscript):/i.test(value) || (/^\s*data:text\/html/i.test(value) && a !== 'content')) add(`js-url:${a}:${hash(value)}`, hostsIn(value));
        }
        if (tag === 'script') {
          script = { attribs };
          inline = '';
          const src = attribs['src'];
          if (src !== undefined) add(`script-src:${src.trim()}`, hostOf(src));
        }
        if (FRAMES.has(tag)) {
          const src = attribs['src'] ?? attribs['data'] ?? attribs['code'] ?? '';
          if (src !== '' && !ignoreFrame(src)) add(`frame:${src.trim()}`, hostOf(src));
          if (attribs['srcdoc'] !== undefined) add(`frame-doc:${hash(attribs['srcdoc'])}`, hostsIn(attribs['srcdoc']));
        }
        if (tag === 'base' && attribs['href'] !== undefined) add(`base:${attribs['href'].trim()}`, hostOf(attribs['href']));
        if (tag === 'form' && attribs['action'] !== undefined && hostOf(attribs['action']).length > 0) add(`form:${attribs['action'].trim()}`, hostOf(attribs['action']));
        if ((tag === 'button' || tag === 'input') && attribs['formaction'] !== undefined && hostOf(attribs['formaction']).length > 0) add(`form:${attribs['formaction'].trim()}`, hostOf(attribs['formaction']));
        if (tag === 'meta' && /refresh/i.test(attribs['http-equiv'] ?? '') && /url\s*=\s*(javascript|data):/i.test(attribs['content'] ?? '')) add(`js-url:meta:${hash(attribs['content'] ?? '')}`, []);
        if (tag === 'link' && /\b(modulepreload|import|serviceworker)\b/i.test(attribs['rel'] ?? '') && attribs['href'] !== undefined) add(`script-src:${attribs['href'].trim()}`, hostOf(attribs['href']));
      },
      ontext(data) {
        if (script !== null) inline += data;
      },
      onclosetag(name) {
        if (name.toLowerCase() !== 'script' || script === null) return;
        const type = (script.attribs['type'] ?? '').trim().toLowerCase();
        const code = inline;
        script = null;
        if (code.trim() === '' || DATA_TYPES.has(type)) return;
        if (type === 'importmap') {
          add(`importmap:${hash(code)}`, hostsIn(code));
          return;
        }
        const key = hash(code);
        if (OURS.has(key)) return;
        add(`script:${key}`, hostsIn(code));
      },
    },
    { decodeEntities: true, lowerCaseTags: true, lowerCaseAttributeNames: true, xmlMode: file.endsWith('.svg') },
  );
  parser.write(text);
  parser.end();
}

export function executablesOf(files: Readonly<Record<string, BuiltFile>>, ignoreFrame: (src: string) => boolean = () => false): Executables {
  const out = new Map<string, string[]>();
  for (const [path, file] of Object.entries(files)) {
    if (path === '_site.json') continue;
    const type = file.contentType.toLowerCase();
    const text = file.base64 === true ? Buffer.from(file.body, 'base64').toString('utf8') : file.body;
    if (type.includes('javascript') || type.includes('wasm') || /\.(m?js|cjs)$/i.test(path)) out.set(`file:${path}:${hash(type.includes('wasm') ? file.body : text)}`, hostsIn(text));
    else if (type.startsWith('text/html') || type.includes('svg') || type.includes('xml') || /\.(html?|svg|xhtml)$/i.test(path)) readHtml(path, text, out, ignoreFrame);
  }
  return out;
}

export function addedCode(next: Executables, live: Executables): { keys: string[]; hosts: string[] } {
  const keys = [...next.keys()].filter((key) => !live.has(key));
  return { keys, hosts: [...new Set(keys.flatMap((key) => next.get(key) ?? []))] };
}

export function mayHoldCode(context: ToolContext): boolean {
  return context.approved !== true && sendLimitMayHold(context.tenant, context.grantId);
}

export function buildOutside<T>(context: ToolContext, work: () => Promise<T>): Promise<T> {
  return mayHoldCode(context) ? work() : context.outside(work, { again: 'reads' });
}

export async function holdNewCode(context: ToolContext, formBase: string, changes: readonly { next: Readonly<Record<string, BuiltFile>>; live: Readonly<Record<string, BuiltFile>> | null }[]): Promise<void> {
  if (!mayHoldCode(context)) return;
  const ours = (src: string) => src.trim().startsWith(formBase);
  const keys: string[] = [];
  const hosts = new Set<string>();
  for (const change of changes) {
    const added = addedCode(executablesOf(change.next, ours), executablesOf(change.live ?? {}, ours));
    for (const key of added.keys) keys.push(key);
    for (const host of added.hosts) hosts.add(host);
  }
  if (keys.length === 0) return;
  const named = [...hosts].slice(0, 50);
  const checked = await context.tools.call('send-limits.check', { to: [...named, "any address code in visitors' browsers sends to"] });
  if (checked.ok && (checked.data as { holds: boolean }).holds) {
    const where = named.length > 0 ? ` It names ${named.join(', ')}.` : '';
    throw new NeedsPerson(
      'send-outside-limit',
      `The Send limit is on, and this puts code live that runs in visitors' browsers (${keys.length} new script${keys.length === 1 ? '' : 's'}, handler${keys.length === 1 ? '' : 's'} or frame${keys.length === 1 ? '' : 's'}), which can send what they type, and their cookies, anywhere.${where} A person approves putting it live.`,
    );
  }
}
