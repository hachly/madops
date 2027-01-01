// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Parser } from 'htmlparser2';
import { MAX_FILES, MAX_PROJECT_BYTES } from '../format.ts';
import { PERSON_LOADER, consentHead } from '../visitors/consent.ts';
import { unpackArchives } from './archive.ts';
import type { BuiltFile } from './render.ts';

const types: Record<string, string> = {
  html: 'text/html; charset=utf-8', htm: 'text/html; charset=utf-8', css: 'text/css; charset=utf-8',
  js: 'text/javascript; charset=utf-8', mjs: 'text/javascript; charset=utf-8', json: 'application/json',
  webmanifest: 'application/manifest+json', wasm: 'application/wasm', txt: 'text/plain; charset=utf-8',
  xml: 'application/xml', csv: 'text/csv', pdf: 'application/pdf', vtt: 'text/vtt',
  svg: 'image/svg+xml', png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif',
  webp: 'image/webp', avif: 'image/avif', ico: 'image/x-icon', bmp: 'image/bmp',
  woff2: 'font/woff2', woff: 'font/woff', ttf: 'font/ttf', otf: 'font/otf',
  mp4: 'video/mp4', webm: 'video/webm', mp3: 'audio/mpeg', wav: 'audio/wav', ogg: 'audio/ogg', m4a: 'audio/mp4',
};

function pathProblem(path: string): string | null {
  const parts = path.split('/');
  if (!path || path.length > 300 || path.normalize('NFC') !== path || /[\\:%?#\p{Cc}]/u.test(path) || parts.some((p) => !p || p !== p.trim() || p.endsWith('.'))) return 'needs a canonical relative path without traversal';
  if (parts.some((p) => p.startsWith('.') || /^(?:node_modules|__macosx|id_rsa|id_ed25519|credentials|secrets?|service[-_]?account|package(?:-lock)?)(?:\.|$)/i.test(p))) return 'is hidden or may contain private data';
  if (/^(?:_site\.json|_ps)(?:\/|$)/i.test(path)) return 'is reserved for madOps';
  if (/\.(?:exe|msi|dll|dmg|pkg|deb|rpm|bat|cmd|vbs|ps1|sh|app|apk|jar|scr|com|bin|iso|zip|pem|key|p12)(?:\.|$)/i.test(path)) return 'is an executable, installer, archive or private file';
  return null;
}

function program(bytes: Buffer): boolean {
  const magic = bytes.subarray(0, 8).toString('hex');
  return /^(?:4d5a|7f454c46|feedfa(?:ce|cf)|(?:ce|cf)faedfe|cafebabe|d0cf11e0a1b11ae1|504b0304|78617221|edabeedb|213c617263683e0a|2321)/.test(magic) ||
    (bytes.length >= 512 && bytes.toString('ascii', bytes.length - 512, bytes.length - 508) === 'koly');
}

export interface UploadSource {
  html?: string | undefined;
  zipBase64?: string | undefined;
  files?: { path: string; content?: string | undefined; contentBase64?: string | undefined }[] | undefined;
  analytics?: boolean | undefined;
}

function decode(value: string): Buffer | null {
  if (value.length > Math.ceil(MAX_PROJECT_BYTES / 3) * 4) return null;
  const bytes = Buffer.from(value, 'base64');
  return bytes.toString('base64') === value ? bytes : null;
}

export function isolatedHosting(origin: string, preview: string, env: NodeJS.ProcessEnv = process.env): boolean {
  if (env['NODE_ENV'] !== 'production') return true;
  const live = new URL(origin);
  const apps = [env['MADOS_NEUTRAL_DOMAIN'], env['MADOS_APP_HOSTS'], env['MADOS_SIGNUP_HOSTS']].flatMap((hosts) => (hosts ?? '').split(',')).filter(Boolean);
  const suffix = (host: string) => host.trim().toLowerCase().replace(/\.$/, '').split('.').slice(-2).join('.');
  return live.protocol === 'https:' && apps.length > 0 && preview.toLowerCase().replace(/\.$/, '') !== live.hostname.replace(/\.$/, '') &&
    [live.hostname, preview].every((host) => host.includes('.') && !apps.some((app) => suffix(host) === suffix(app)));
}

export function staticFiles(input: UploadSource, key: string, origin: string, preview: string) {
  const problems: string[] = [];
  const files: Record<string, BuiltFile> = {};
  const accepted: string[] = [];
  let size = 0;
  const result = () => ({ problems: problems.slice(0, 50), files: problems.length ? {} : files, accepted, size });
  if (!isolatedHosting(origin, preview)) {
    problems.push('Set up separate HTTPS hosting and preview domains outside the app domain before accepting uploads.');
    return result();
  }
  let entries: { path: string; bytes: Buffer }[] = [];
  if ([input.html, input.zipBase64, input.files].filter((v) => v !== undefined).length !== 1) {
    problems.push('Choose one HTML file, a folder or a ZIP.');
    return result();
  }
  if (input.zipBase64 !== undefined) {
    const bytes = decode(input.zipBase64);
    if (!bytes || bytes.length > MAX_PROJECT_BYTES || bytes.toString('hex', 0, 4) !== '504b0304') {
      problems.push('Choose a valid ZIP of up to 20 MB.');
      return result();
    }
    const unpacked = unpackArchives([{ path: 'Site.zip', bytes }], { check: pathProblem, limit: MAX_PROJECT_BYTES, count: MAX_FILES });
    if (unpacked.problems.length) {
      for (const problem of unpacked.problems) problems.push(problem);
      return result();
    }
    entries = unpacked.files;
  } else if (input.html !== undefined) entries.push({ path: 'index.html', bytes: Buffer.from(input.html) });
  else for (const file of input.files ?? []) {
    const bytes = file.contentBase64 !== undefined && file.content === undefined ? decode(file.contentBase64) : file.content !== undefined && file.contentBase64 === undefined ? Buffer.from(file.content) : null;
    if (!bytes) problems.push(`${file.path} needs text or valid base64.`);
    else entries.push({ path: file.path, bytes });
  }
  if (entries.length > MAX_FILES) problems.push(`A Site can have up to ${MAX_FILES} files.`);
  const folder = entries[0]?.path.split('/')[0];
  const strip = folder && entries.every((e) => e.path.startsWith(`${folder}/`)) && entries.some((e) => e.path === `${folder}/index.html`) ? folder.length + 1 : 0;
  const seen = new Set<string>();
  for (const entry of entries) {
    const path = entry.path.slice(strip);
    const problem = pathProblem(entry.path) ?? pathProblem(path);
    const ext = /\.([a-z0-9]+)$/i.exec(path)?.[1]?.toLowerCase() ?? '';
    const contentType = Object.hasOwn(types, ext) ? types[ext] : undefined;
    let bytes = entry.bytes;
    if (problem) problems.push(`${entry.path} ${problem}.`);
    else if (seen.has(path.toLowerCase())) problems.push(`${path} appears twice.`);
    else if (!contentType) problems.push(`${path} has an unsupported file type.`);
    else if (program(bytes)) problems.push(`${path} looks like an executable or installer.`);
    else {
      if (contentType.startsWith('text/html')) {
        const html = bytes.toString('utf8');
        const loader = input.analytics ? consentHead(key, `${origin}/_ps/consent.js`) : /<iframe\b/i.test(html) ? `<script>${PERSON_LOADER}</script>` : '';
        const head = /<head(?:\s[^>]*)?>/i;
        if (loader) bytes = Buffer.from(head.test(html) ? html.replace(head, (s) => s + loader) : loader + html);
      }
      size += bytes.length;
      if (size > MAX_PROJECT_BYTES) {
        problems.push('The expanded Site exceeds 20 MB.');
        break;
      }
      files[path] = { contentType, body: bytes.toString('base64'), base64: true };
      accepted.push(path);
    }
    seen.add(path.toLowerCase());
  }
  if (!files['index.html'] && !problems.length) problems.push('Include index.html at the top of the folder or ZIP.');
  files['_site.json'] = { contentType: 'application/json', body: JSON.stringify({ static: true, pages: [], redirects: [], size }) };
  return result();
}

export function reviewSignals(files: Record<string, BuiltFile>, host: string): string[] {
  const signals = new Set<string>();
  for (const file of Object.values(files)) {
    if (!file.contentType.startsWith('text/html')) continue;
    let base = new URL(`https://${host}/`);
    new Parser({
      onopentag(tag, attrs) {
        if (tag === 'input') {
          const auto = attrs['autocomplete'] ?? '';
          if (attrs['type']?.toLowerCase() === 'password' || /(?:new|current)-password/i.test(auto)) signals.add('Password field');
          if (/\bcc-(?:number|csc|exp|name)/i.test(auto) || /(?:card[ _-]?(?:num|no|exp|cvc)|cc[ _-]?num|cvv|cvc)/i.test([attrs['name'], attrs['id'], attrs['placeholder']].join(' '))) signals.add('Card field');
        }
        const action = tag === 'form' ? attrs['action'] : attrs['formaction'];
        try {
          if (tag === 'base' && attrs['href']) base = new URL(attrs['href'], base);
          if (action && new URL(action, base).host !== host) signals.add('Form submits to another host');
        } catch { return; }
      },
    }).end(file.base64 ? Buffer.from(file.body, 'base64').toString('utf8') : file.body);
  }
  return [...signals].sort();
}
