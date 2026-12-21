// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { existsSync, readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';

const MIGRATION_CHECKS = ['tests/test/invariants/tables.test.ts', 'packages/platform/db/test/definer-guard.test.ts'];
import { packageOf, tryGit } from './lib.mjs';

export const BROAD = 40;
const DIFF_U0 = ['diff', '-U0', '--no-renames', '--no-color', '--no-ext-diff', '--src-prefix=a/', '--dst-prefix=b/'];
const KNOWN_GAPS = 'tests/known-gaps.json';
const KNOWN_GAPS_TEST = 'tests/test/invariants/known-gaps.test.ts';
const WEB_READS_TEST = 'tests/test/web-reads.test.ts';
const DEPLOY_TEST = 'tools/agent/test/deploy.test.ts';
const REGISTRY_FIELDS = new Set(['principals', 'settles', 'stands', 'nestedIn', 'visitor', 'includes', 'runsAs', 'operatorOwn', 'performs', 'undo']);
const UNDO_TARGET = /\bRecordUndoTarget\b/;
const CONSTANT = /(?<![\w$])[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)*(?![\w$])/g;
const KIND_NAMED = /\[\s*([A-Z][A-Z0-9_]*)(?:\.kind)?\s*\]\s*:|recordKind:\s*([A-Z][A-Z0-9_]*)|undoTarget\(\s*([A-Z][A-Z0-9_]*)/g;
/** @param {string} span */
const kindsNamed = (span) => {
  const named = [...span.matchAll(KIND_NAMED)].map((m) => m[1] ?? m[2] ?? m[3] ?? '').filter(Boolean);
  return named.length ? named : (span.match(CONSTANT) ?? []).filter((c) => c.length >= 3);
};
const WALKS_REGISTRY = /\bregistry\.tools\b|\bcatalog\(\)/;

export const COMMON = 25;

const SOURCE = /\.(ts|tsx|mts|mjs)$/;
const TEST = /\.test\.(ts|tsx|mts)$/;
const SKIP_DIRS = new Set(['node_modules', '.check', '.turbo', 'dist', 'build', 'coverage', '.verify', '.tools', '.out']);
const TOOL_NAME = /\bname:\s*(?:['"]([a-z][a-z0-9-]*(?:\.[a-z0-9-]+)+)['"]|([A-Z][A-Z0-9]*(?:_[A-Z0-9]+)*)(?![\w$.]))/g;
const TOOL_SHAPE = /^[a-z][a-z0-9-]*(?:\.[a-z0-9-]+)+$/;
const FILE_NAME = /^[a-z0-9-]+\.(?:png|jpe?g|gif|svg|webp|avif|heic|bmp|ico|tiff?|wav|mp3|mp4|m4a|aac|flac|ogg|oga|opus|webm|mov|avi|mkv|pdf|txt|csv|tsv|json|ndjson|ya?ml|toml|html?|css|tsx?|m?js|cjs|map|wasm|zip|gz|tgz|tar|7z|rar|ics|vcf|xml|md|rtf|od[tsp]|docx?|xlsx?|pptx?|woff2?|ttf|otf|eot)$/;
const DECL = /^(?:export\s+)?(?:default\s+)?(?:declare\s+)?(?:async\s+)?(?:abstract\s+)?(?:function\*?|const|let|var|class|interface|type|enum)\s+([A-Za-z_$][\w$]*)/;
const PLANNED = /^test\/(invariants\/shard-\d+|acceptance\/part-\d+)\.test\.ts$/;

/**
 * @typedef {object} Edge
 * @property {string} from
 * @property {string} to
 * @property {boolean} reexport
 * @property {Map<string, string> | 'all'} names
 * @property {string} [alias]
 */

/**
 * @typedef {object} Plan
 * @property {string[]} changed
 * @property {string[]} tools
 * @property {string[]} tables
 * @property {{ direct: string[], dependents: string[], callers: string[], samples: string[] }} features
 * @property {string[]} run
 * @property {Record<string, string[]>} tests
 * @property {number} shards
 * @property {number} parts
 * @property {string[]} notes
 * @property {Record<string, string>} why
 */

/** @param {string} name */
const escape = (name) => name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
/** @param {string} name */
const mentions = (name) => new RegExp(`(?<![\\w$])${escape(name)}(?![\\w$])`);

/**
 * @param {string} root
 * @param {string} dir
 * @returns {string[]}
 */
function walk(root, dir) {
  const abs = path.join(root, dir);
  if (!existsSync(abs)) return [];
  /** @type {string[]} */
  const out = [];
  for (const entry of readdirSync(abs, { withFileTypes: true })) {
    const rel = `${dir}/${entry.name}`;
    if (entry.isDirectory()) {
      if (!SKIP_DIRS.has(entry.name)) for (const item of walk(root, rel)) out.push(item);
    } else if (SOURCE.test(entry.name) && !entry.name.endsWith('.d.ts') && !entry.name.endsWith('.d.mts')) out.push(rel);
  }
  return out;
}

/**
 * @param {string} root
 * @param {string[]} list
 */
function withoutIgnored(root, list) {
  const out = tryGit(root, ['ls-files', '-z', '--others', '--ignored', '--exclude-standard', '--directory']);
  if (out === null) return list;
  const entries = out.split('\0').filter(Boolean);
  const ignored = new Set(entries.filter((e) => !e.endsWith('/')));
  const dirs = entries.filter((e) => e.endsWith('/'));
  return list.filter((f) => !ignored.has(f) && !dirs.some((d) => f.startsWith(d)));
}

/**
 * @param {Set<string>} files
 * @param {Map<string, import('./lib.mjs').WorkspacePackage>} byName
 * @param {string} from
 * @param {string} spec
 */
function resolve(files, byName, from, spec) {
  /** @param {string} base */
  const pick = (base) => {
    const stem = base.replace(/\.(m|c)?js$/, '');
    for (const c of [base, `${stem}.ts`, `${stem}.tsx`, `${stem}.mts`, `${stem}.mjs`, `${base}/index.ts`, `${base}/index.mjs`]) if (files.has(c)) return c;
    return undefined;
  };
  if (spec.startsWith('.')) return pick(path.posix.normalize(path.posix.join(path.posix.dirname(from), spec)));
  const m = /^(@mados\/[^/]+)(\/.*)?$/.exec(spec);
  const pkg = m?.[1] ? byName.get(m[1]) : undefined;
  if (!pkg) return undefined;
  const sub = m?.[2] ? `.${m[2]}` : '.';
  const exportsField = pkg.manifest['exports'];
  /** @type {unknown} */
  let target = typeof exportsField === 'string' && sub === '.' ? exportsField : exportsField?.[sub];
  if (target && typeof target === 'object') {
    const t = /** @type {Record<string, unknown>} */ (target);
    target = t['import'] ?? t['default'] ?? t['types'];
  }
  if (typeof target !== 'string') target = sub === '.' ? (pkg.manifest['main'] ?? './src/index.ts') : `.${m?.[2] ?? ''}`;
  return pick(path.posix.normalize(path.posix.join(pkg.dir, /** @type {string} */ (target))));
}

/**
 * @param {string} file
 * @param {string} text
 * @param {(spec: string) => string | undefined} to
 * @returns {Edge[]}
 */
function edgesOf(file, text, to) {
  /** @type {Edge[]} */
  const edges = [];
  const re = /\b(import|export)\s+(?:type\s+)?([^;'"`]*?)\s*from\s*['"]([^'"]+)['"]|\bimport\s*['"]([^'"]+)['"]/g;
  for (const m of text.matchAll(re)) {
    const target = to(m[3] ?? m[4] ?? '');
    if (!target) continue;
    if (m[4]) {
      edges.push({ from: file, to: target, reexport: false, names: new Map() });
      continue;
    }
    const reexport = m[1] === 'export';
    const clause = (m[2] ?? '').trim();
    /** @type {Map<string, string> | 'all'} */
    let names = new Map();
    /** @type {string | undefined} */
    let alias;
    const star = /\*\s*(?:as\s+([A-Za-z_$][\w$]*))?/.exec(clause);
    if (star) {
      names = 'all';
      alias = star[1];
    }
    const braces = /\{([^}]*)\}/.exec(clause);
    if (braces && names !== 'all') {
      for (const part of (braces[1] ?? '').split(',')) {
        const p = part.trim().replace(/^type\s+/, '');
        if (!p) continue;
        const [imported = '', local = imported] = p.split(/\s+as\s+/).map((s) => s.trim());
        names.set(imported, local);
      }
    }
    const def = /^([A-Za-z_$][\w$]*)\s*(,|$)/.exec(clause);
    if (def?.[1] && !reexport && names !== 'all') names.set('default', def[1]);
    edges.push({ from: file, to: target, reexport, names, ...(alias ? { alias } : {}) });
  }
  return edges;
}

/** @param {string} text */
function declarationsOf(text) {
  const lines = text.split('\n');
  /** @type {{ name: string, start: number, end: number, type: boolean }[]} */
  const decls = [];
  /** @type {Map<string, string>} */
  const exported = new Map();
  for (const [i, line] of lines.entries()) {
    const m = DECL.exec(line);
    const name = m?.[1] ?? (/^export\s+default\b/.test(line) ? 'default' : undefined);
    if (name) {
      const last = decls.at(-1);
      if (last) last.end = i;
      decls.push({ name, start: i + 1, end: lines.length, type: /^(?:export\s+)?(?:declare\s+)?(?:interface|type)\s/.test(line) });
      if (/^export\s+default\b/.test(line)) exported.set(name, 'default');
      else if (/^export\b/.test(line)) exported.set(name, name);
    }
    const list = /^export\s+(?:type\s+)?\{([^}]*)\}\s*;?\s*$/.exec(line);
    if (list) {
      for (const part of (list[1] ?? '').split(',')) {
        const [local = '', as = local] = part.trim().replace(/^type\s+/, '').split(/\s+as\s+/).map((s) => s.trim());
        if (local) exported.set(local, as);
      }
    }
  }
  return { lines, decls, exported };
}

/**
 * @param {string} text
 * @param {(name: string) => string | undefined} [constant]
 * @returns {{ tool: string, start: number, end: number, tables: string[], line: number, at: number }[]}
 */
export function toolDefinitions(text, constant = () => undefined) {
  const lineAt = (/** @type {number} */ offset) => text.slice(0, offset).split('\n').length;
  const named = [...text.matchAll(TOOL_NAME)].map((m) => ({ index: m.index ?? 0, tool: m[1] ?? constant(m[2] ?? '') ?? '' })).filter((m) => TOOL_SHAPE.test(m.tool));
  const found = named.filter((m, i) => !FILE_NAME.test(m.tool) && /\btitle\s*:/.test(text.slice(m.index, named[i + 1]?.index)));
  const total = text.split('\n').length;
  return found.map((m, i) => {
    const next = found[i + 1];
    const body = text.slice(m.index, next?.index ?? Math.min(text.length, m.index + 8000));
    const tables = [...(/\btables:\s*\[([^\]]*)\]/.exec(body)?.[1] ?? '').matchAll(/['"]([\w.]+)['"]/g)].map((t) => t[1] ?? '');
    const line = lineAt(m.index);
    const start = Math.max(1, line - 4);
    const end = next ? Math.max(start, lineAt(next.index) - 5) : Math.min(total, line + 200);
    return { tool: m.tool, start, end, tables, line, at: m.index };
  });
}

/** @param {string} text */
export function bracketsOf(text) {
  /** @type {Map<number, number>} */
  const pairs = new Map();
  /** @type {Map<number, number>} */
  const skips = new Map();
  /** @type {[number, string][]} */
  const stack = [];
  const n = text.length;
  let prev = '';
  let i = 0;
  /**
   * @param {number} from
   * @param {number} j
   */
  const template = (from, j) => {
    while (j < n) {
      const ch = text[j];
      if (ch === '\\') j += 2;
      else if (ch === '`') {
        skips.set(from, j + 1);
        return j + 1;
      } else if (ch === '$' && text[j + 1] === '{') {
        skips.set(from, j + 1);
        stack.push([j + 1, '$']);
        return j + 2;
      } else j += 1;
    }
    skips.set(from, n);
    return n;
  };
  while (i < n) {
    const c = text[i] ?? '';
    if (c === '/' && text[i + 1] === '/') {
      const e = text.indexOf('\n', i);
      const end = e < 0 ? n : e;
      skips.set(i, end);
      i = end;
      continue;
    }
    if (c === '/' && text[i + 1] === '*') {
      const e = text.indexOf('*/', i + 2);
      const end = e < 0 ? n : e + 2;
      skips.set(i, end);
      i = end;
      continue;
    }
    if (c === "'" || c === '"') {
      let j = i + 1;
      while (j < n && text[j] !== c && text[j] !== '\n') j += text[j] === '\\' ? 2 : 1;
      skips.set(i, j + 1);
      i = j + 1;
      prev = 'a';
      continue;
    }
    if (c === '`') {
      i = template(i, i + 1);
      prev = 'a';
      continue;
    }
    if (c === '/' && (prev === '' || '(,=:[!&|?{};+-*%<>~^'.includes(prev) || /\b(?:return|typeof|case|yield|await|in|of|else|do|void|delete|new)\s*$/.test(text.slice(Math.max(0, i - 12), i)))) {
      let j = i + 1;
      let inClass = false;
      while (j < n && text[j] !== '\n') {
        const ch = text[j];
        if (ch === '\\') {
          j += 2;
          continue;
        }
        if (ch === '[') inClass = true;
        else if (ch === ']') inClass = false;
        else if (ch === '/' && !inClass) break;
        j += 1;
      }
      if (text[j] === '/') {
        j += 1;
        while (j < n && /[a-z]/i.test(text[j] ?? '')) j += 1;
        skips.set(i, j);
        i = j;
        prev = 'a';
        continue;
      }
    }
    if (c === '(' || c === '[' || c === '{') {
      stack.push([i, c]);
      prev = c;
      i += 1;
      continue;
    }
    if (c === ')' || c === ']' || c === '}') {
      const top = stack.pop();
      if (top) pairs.set(top[0], i);
      if (top?.[1] === '$') {
        i = template(i + 1, i + 1);
        prev = 'a';
        continue;
      }
      prev = c;
      i += 1;
      continue;
    }
    if (c !== ' ' && c !== '\t' && c !== '\n' && c !== '\r') prev = c;
    i += 1;
  }
  return { pairs, skips };
}

/**
 * @param {string} text
 * @param {Map<number, number>} pairs
 * @param {number} at
 * @param {string} [kinds]
 */
function around(text, pairs, at, kinds = '([{') {
  for (let k = at - 1; k >= 0; k--) if (kinds.includes(text[k] ?? ' ') && (pairs.get(k) ?? -1) > at) return k;
  return undefined;
}

/**
 * @param {string} text
 * @param {{ pairs: Map<number, number>, skips: Map<number, number> }} code
 * @param {number} open
 * @returns {[number, number][]}
 */
function partsOf(text, code, open) {
  const close = code.pairs.get(open) ?? open;
  /** @type {[number, number][]} */
  const parts = [];
  let from = open + 1;
  for (let i = open + 1; i < close; ) {
    const skip = code.skips.get(i);
    if (skip !== undefined) {
      i = skip;
      continue;
    }
    const pair = '([{'.includes(text[i] ?? ' ') ? code.pairs.get(i) : undefined;
    if (pair !== undefined) {
      i = pair + 1;
      continue;
    }
    if (text[i] === ',') {
      parts.push([from, i]);
      from = i + 1;
    }
    i += 1;
  }
  if (text.slice(from, close).trim()) parts.push([from, close]);
  return parts;
}

/** @param {string} text */
const withoutComments = (text) => text.replace(/\/\*[\s\S]*?\*\/|\/\/[^\n]*/g, '');

/** @param {string} part */
function keyOf(part) {
  const t = part.replace(/^(?:\s|\/\/[^\n]*\n|\/\*[\s\S]*?\*\/)*/, '');
  const spread = /^\.\.\.\s*([A-Za-z_$][\w$]*)\s*$/.exec(t);
  if (spread) return `...${spread[1]}`;
  return /^(?:(?:async|get|set)\s+)?\*?\s*['"]?([A-Za-z_$][\w$]*)['"]?\s*(?:[:(,]|$)/.exec(t)?.[1];
}

/** @param {string} sql */
export function migrationNames(sql) {
  const text = sql.replace(/--[^\n]*/g, '');
  const ident = String.raw`((?:"?[A-Za-z_][\w]*"?\.)?"?[A-Za-z_][\w]*"?)`;
  const patterns = [
    String.raw`\bcreate\s+(?:unlogged\s+)?table\s+(?:if\s+not\s+exists\s+)?${ident}`,
    String.raw`\balter\s+table\s+(?:if\s+exists\s+)?(?:only\s+)?${ident}`,
    String.raw`\bdrop\s+table\s+(?:if\s+exists\s+)?${ident}`,
    String.raw`\bcreate\s+(?:unique\s+)?index\s+(?:concurrently\s+)?(?:if\s+not\s+exists\s+)?(?:[\w"]+\s+)?on\s+(?:only\s+)?${ident}`,
    String.raw`\bcreate\s+policy\s+[\w"]+\s+on\s+${ident}`,
    String.raw`\bcreate\s+(?:or\s+replace\s+)?(?:constraint\s+)?trigger\s+[\w"]+\s+(?:before|after|instead\s+of)\s+[\w\s,]+?\s+on\s+${ident}`,
    String.raw`\binsert\s+into\s+${ident}`,
    String.raw`\bupdate\s+${ident}\s+set\b`,
    String.raw`\bdelete\s+from\s+${ident}`,
    String.raw`\brename\s+to\s+${ident}`,
  ];
  /** @type {Set<string>} */
  const tables = new Set();
  for (const p of patterns) {
    for (const m of text.matchAll(new RegExp(p, 'gi'))) {
      const name = (m[1] ?? '').replace(/"/g, '').replace(/^(public|mados)\./, '');
      if (name && !/^(if|only|set|select|values)$/i.test(name)) tables.add(name);
    }
  }
  /** @type {Set<string>} */
  const functions = new Set();
  for (const m of text.matchAll(new RegExp(String.raw`\bcreate\s+(?:or\s+replace\s+)?function\s+${ident}\s*\(`, 'gi'))) {
    functions.add((m[1] ?? '').replace(/"/g, '').replace(/^(public|mados)\./, ''));
  }
  return { tables: [...tables].sort(), functions: [...functions].sort() };
}

/**
 * @param {string} root
 * @param {string} mergeBase
 * @param {string[]} files
 * @returns {Map<string, { line: number, field: string }[]>}
 */
function changedFields(root, mergeBase, files) {
  /** @type {Map<string, { line: number, field: string }[]>} */
  const out = new Map();
  const diff = files.length ? (tryGit(root, [...DIFF_U0, mergeBase, '--', ...files]) ?? '') : '';
  let current = '';
  let at = 0;
  for (const line of diff.split('\n')) {
    const file = /^\+\+\+ b\/(.*)$/.exec(line)?.[1];
    if (file) {
      current = file;
      continue;
    }
    if (line.startsWith('---')) continue;
    const hunk = /^@@ -\d+(?:,\d+)? \+(\d+)/.exec(line);
    if (hunk) {
      at = Number(hunk[1]);
      continue;
    }
    const field = /^[+-]\s*([A-Za-z_$][\w$]*)\??\s*:/.exec(line)?.[1];
    if (field && current) out.set(current, [...(out.get(current) ?? []), { line: at, field }]);
    if (line.startsWith('+')) at += 1;
  }
  return out;
}

/**
 * @param {string} root
 * @param {string} mergeBase
 * @param {string[]} files
 * @returns {Map<string, Set<number> | 'all'>}
 */
function changedLines(root, mergeBase, files) {
  /** @type {Map<string, Set<number> | 'all'>} */
  const out = new Map();
  const diff = files.length ? (tryGit(root, [...DIFF_U0, mergeBase, '--', ...files]) ?? '') : '';
  let current = '';
  for (const line of diff.split('\n')) {
    const file = /^\+\+\+ b\/(.*)$/.exec(line)?.[1];
    if (file) {
      current = file;
      if (!out.has(current)) out.set(current, new Set());
      continue;
    }
    if (line.startsWith('new file mode') && current === '') continue;
    const hunk = /^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@/.exec(line);
    const set = out.get(current);
    if (hunk && set instanceof Set) {
      const start = Number(hunk[1]);
      const count = hunk[2] === undefined ? 1 : Number(hunk[2]);
      for (let i = 0; i < Math.max(count, 1); i++) set.add(start + i);
    }
  }
  for (const f of files) {
    const known = tryGit(root, ['cat-file', '-e', `${mergeBase}:${f}`]) !== null;
    if (!known) out.set(f, 'all');
    else if (!out.has(f)) out.set(f, new Set());
  }
  return out;
}

/**
 * @param {{ root: string, base: string, changed: string[], packages: import('./lib.mjs').WorkspacePackage[] }} input
 * @returns {Plan}
 */
export function planImpacted({ root, base, changed, packages }) {
  const mergeBase = tryGit(root, ['merge-base', 'HEAD', base]) ?? base;
  /** @type {string[]} */
  const notes = [];
  /** @type {Record<string, string>} */
  const why = {};
  /**
   * @param {string} key
   * @param {string} reason
   */
  const because = (key, reason) => {
    if (!(key in why)) why[key] = reason;
  };

  const sources = withoutIgnored(root, packages.flatMap((p) => walk(root, p.dir)));
  const files = new Set(sources);
  const byName = new Map(packages.map((p) => [p.name, p]));
  /** @type {Map<string, string>} */
  const texts = new Map();
  /** @param {string} f */
  const text = (f) => {
    let t = texts.get(f);
    if (t === undefined) {
      t = existsSync(path.join(root, f)) ? readFileSync(path.join(root, f), 'utf8') : '';
      texts.set(f, t);
    }
    return t;
  };
  /** @type {Map<string, ReturnType<typeof declarationsOf>>} */
  const parsed = new Map();
  /** @param {string} f */
  const parsedOf = (f) => {
    let p = parsed.get(f);
    if (p === undefined) {
      p = declarationsOf(text(f));
      parsed.set(f, p);
    }
    return p;
  };
  /** @type {Map<string, Edge[]>} */
  const importers = new Map();
  /** @type {Map<string, Edge[]>} */
  const outgoing = new Map();
  for (const f of sources) {
    const edges = edgesOf(f, text(f), (spec) => resolve(files, byName, f, spec));
    outgoing.set(f, edges);
    for (const e of edges) importers.set(e.to, [...(importers.get(e.to) ?? []), e]);
  }
  /**
   * @param {string} file
   * @param {string} name
   * @param {number} [depth]
   * @returns {[string, string] | undefined}
   */
  const declaring = (file, name, depth = 0) => {
    if (depth > 8 || !files.has(file)) return undefined;
    const { decls, exported } = parsedOf(file);
    for (const [local, as] of exported) {
      if (as !== name) continue;
      if (decls.some((d) => d.name === local)) return [file, local];
      const via = importedFrom(file, local, depth + 1);
      if (via) return via;
    }
    for (const e of outgoing.get(file) ?? []) {
      if (!e.reexport) continue;
      if (e.names === 'all') {
        const found = declaring(e.to, name, depth + 1);
        if (found) return found;
      } else for (const [imported, as] of e.names) if (as === name) return declaring(e.to, imported, depth + 1);
    }
    return undefined;
  };
  /**
   * @param {string} file
   * @param {string} local
   * @param {number} [depth]
   * @returns {[string, string] | undefined}
   */
  const importedFrom = (file, local, depth = 0) => {
    for (const e of outgoing.get(file) ?? []) {
      if (e.reexport || e.names === 'all') continue;
      for (const [imported, as] of e.names) if (as === local && imported !== 'default') return declaring(e.to, imported, depth);
    }
    return undefined;
  };
  /**
   * @param {string} file
   * @param {string} name
   * @param {number} [depth]
   * @returns {string | undefined}
   */
  const constantIn = (file, name, depth = 0) => {
    const own = new RegExp(`(?:^|\\n)[ \\t]*(?:export\\s+)?const\\s+${escape(name)}\\s*(?::[^=\\n]*)?=\\s*['"]([^'"\\n]+)['"]`).exec(text(file));
    if (own) return own[1];
    const from = depth < 4 ? importedFrom(file, name) : undefined;
    return from ? constantIn(from[0], from[1], depth + 1) : undefined;
  };
  /** @type {Map<string, ReturnType<typeof toolDefinitions>>} */
  const definitions = new Map();
  /** @type {Map<string, Set<string>>} */
  const tablesOf = new Map();
  /** @type {Map<string, string>} */
  const homeOf = new Map();
  for (const f of sources) {
    if (TEST.test(f) || !/\/(src|lib)\//.test(`/${f}`)) continue;
    const defs = toolDefinitions(text(f), (name) => constantIn(f, name));
    if (!defs.length) continue;
    definitions.set(f, defs);
    for (const d of defs) {
      tablesOf.set(d.tool, new Set([...(tablesOf.get(d.tool) ?? []), ...d.tables]));
      if (!homeOf.has(d.tool)) homeOf.set(d.tool, packageOf(packages, f)?.dir ?? '');
    }
  }

  /** @type {Map<string, ReturnType<typeof bracketsOf>>} */
  const codes = new Map();
  /** @param {string} f */
  const codeOf = (f) => {
    let c = codes.get(f);
    if (c === undefined) {
      c = bracketsOf(text(f));
      codes.set(f, c);
    }
    return c;
  };
  /** @type {Map<string, number[]>} */
  const lineStarts = new Map();
  /** @param {string} f */
  const startsOf = (f) => {
    let starts = lineStarts.get(f);
    if (starts === undefined) {
      starts = [0];
      const t = text(f);
      for (let i = t.indexOf('\n'); i >= 0; i = t.indexOf('\n', i + 1)) starts.push(i + 1);
      lineStarts.set(f, starts);
    }
    return starts;
  };
  /**
   * @param {string} f
   * @param {number} offset
   */
  const lineOf = (f, offset) => {
    const starts = startsOf(f);
    let [lo, hi] = [0, starts.length - 1];
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if ((starts[mid] ?? 0) <= offset) lo = mid;
      else hi = mid - 1;
    }
    return lo + 1;
  };
  /** @type {Map<string, ReturnType<typeof toolDefinitions>>} */
  const spans = new Map();
  /** @param {string} f */
  const spansOf = (f) => {
    let s = spans.get(f);
    if (s !== undefined) return s;
    const defs = definitions.get(f) ?? [];
    if (defs.length) {
      const t = text(f);
      const { lines } = parsedOf(f);
      const code = codeOf(f);
      s = defs.flatMap((d) => {
        const open = around(t, code.pairs, d.at, '{');
        const close = open === undefined ? undefined : code.pairs.get(open);
        if (open === undefined || close === undefined) return [d];
        if (!/\btitle\s*:/.test(t.slice(d.at, close))) return [];
        let start = lineOf(f, open);
        while (start > 1 && /^\s*(?:\/\/|\/\*|\*)/.test(lines[start - 2] ?? '')) start -= 1;
        return [{ ...d, start, end: lineOf(f, close) }];
      });
    } else s = defs;
    spans.set(f, s);
    return s;
  };
  /** @type {Map<string, { name: string, start: number, end: number, tools: string[], outside: string }[]>} */
  const factories = new Map();
  /** @param {string} f */
  const factoriesOf = (f) => {
    let out = factories.get(f);
    if (out !== undefined) return out;
    out = [];
    const defs = spansOf(f);
    if (defs.length) {
      const { lines, decls } = parsedOf(f);
      for (const d of decls) {
        const own = defs.filter((x) => x.line >= d.start && x.line <= d.end);
        if (!own.length) continue;
        const from = startsOf(f)[d.start - 1] ?? 0;
        const paren = (lines[d.start - 1] ?? '').indexOf('(');
        const close = paren < 0 ? undefined : codeOf(f).pairs.get(from + paren);
        const signature = close === undefined ? d.start : lineOf(f, close);
        const outside = lines
          .slice(d.start - 1, d.end)
          .map((l, i) => (d.start + i <= signature || own.some((x) => d.start + i >= x.start && d.start + i <= x.end) ? '' : l))
          .join('\n');
        out.push({ name: d.name, start: d.start, end: d.end, tools: own.map((x) => x.tool), outside });
      }
    }
    factories.set(f, out);
    return out;
  };
  /**
   * @param {string} f
   * @param {Set<string>} names
   * @param {Set<string>} values
   */
  const toolsMentioning = (f, names, values) => {
    /** @type {Set<string>} */
    const out = new Set();
    if (!names.size || !definitions.has(f)) return out;
    const lines = parsedOf(f).lines;
    const res = [...names].map(mentions);
    for (const d of spansOf(f)) {
      const span = lines.slice(d.start - 1, d.end).join('\n');
      if (res.some((r) => r.test(span))) out.add(d.tool);
    }
    if (!values.size) return out;
    const valueRes = [...values].map((n) => /** @type {[string, RegExp]} */ ([n, mentions(n)]));
    for (const fac of factoriesOf(f)) if (valueRes.some(([n, r]) => n !== fac.name && r.test(fac.outside))) for (const t of fac.tools) out.add(t);
    return out;
  };

  /** @type {Map<string, string[] | null>} */
  const registrarCache = new Map();
  /**
   * @param {string} file
   * @param {string} name
   */
  const registrar = (file, name) => {
    const key = `${file}#${name}`;
    let stores = registrarCache.get(key);
    if (stores !== undefined) return stores;
    stores = null;
    const { lines, decls } = parsedOf(file);
    const d = decls.find((x) => x.name === name);
    const span = d ? withoutComments(lines.slice(d.start - 1, d.end).join('\n')) : '';
    const first = d ? (lines[d.start - 1] ?? '') : '';
    const paren = first.indexOf('(');
    if (d && paren >= 0 && /^(?:export\s+)?(?:function\b|const\s+[\w$]+\s*=\s*\()/.test(first) && !/\breturn\s+[^\s;]/.test(span)) {
      const t = text(file);
      const open = (startsOf(file)[d.start - 1] ?? 0) + paren;
      const params = partsOf(t, codeOf(file), open)
        .map(([a, b]) => /^\s*(?:\.\.\.)?([A-Za-z_$][\w$]*)/.exec(t.slice(a, b))?.[1] ?? '')
        .filter(Boolean);
      const given = params.map((p) => escape(p)).join('|');
      const found = given
        ? decls
            .filter((x) => x.name !== name && /^(?:export\s+)?(?:const|let|var)\s/.test(lines[x.start - 1] ?? ''))
            .filter((x) => new RegExp(`(?<![\\w$.])${escape(x.name)}\\s*(?:\\.\\s*(?:set|push|add|unshift)\\s*\\([^)]*(?<![\\w$.])(?:${given})(?![\\w$])|\\[[^\\]]+\\]\\s*=(?!=)\\s*(?:${given})(?![\\w$]))`).test(span))
            .map((x) => x.name)
        : [];
      if (found.length) stores = found;
    }
    registrarCache.set(key, stores);
    return stores;
  };
  /**
   * @param {string} file
   * @param {string} name
   * @returns {string[] | null}
   */
  const objectKeys = (file, name) => {
    const own = parsedOf(file).decls.find((d) => d.name === name);
    const [where, local] = own ? [file, name] : (importedFrom(file, name) ?? ['', '']);
    if (!where) return null;
    const d = parsedOf(where).decls.find((x) => x.name === local);
    if (!d) return null;
    const t = text(where);
    const from = startsOf(where)[d.start - 1] ?? 0;
    const head = /^[^\n]*?[^=!<>]=(?![=>])\s*\{/.exec(t.slice(from));
    if (!head) return null;
    const open = from + head[0].length - 1;
    return partsOf(t, codeOf(where), open).map(([a, b]) => keyOf(t.slice(a, b)) ?? '').filter((k) => k && !k.startsWith('...'));
  };
  /** @type {Map<string, { file: string, name: string, stores: string[] } | null>} */
  const resolvedRegistrars = new Map();
  /** @type {Map<string, Map<string, { file: string, name: string, stores: string[] }>>} */
  const registrarsIn = new Map();
  /** @param {string} file */
  const registrarsOf = (file) => {
    let out = registrarsIn.get(file);
    if (out !== undefined) return out;
    out = new Map();
    for (const e of outgoing.get(file) ?? []) {
      if (e.reexport || e.names === 'all') continue;
      for (const [imported, local] of e.names) {
        if (imported === 'default') continue;
        const key = `${e.to}#${imported}`;
        let r = resolvedRegistrars.get(key);
        if (r === undefined) {
          const decl = declaring(e.to, imported);
          const stores = decl ? registrar(decl[0], decl[1]) : null;
          r = decl && stores ? { file: decl[0], name: decl[1], stores } : null;
          resolvedRegistrars.set(key, r);
        }
        if (r) out.set(local, r);
      }
    }
    registrarsIn.set(file, out);
    return out;
  };
  /**
   * @param {string} file
   * @param {Set<string>} names
   */
  const registrations = (file, names) => {
    /** @type {{ file: string, name: string, stores: string[], keys: string[] | null }[]} */
    const out = [];
    const regs = registrarsOf(file);
    if (!regs.size || !names.size) return out;
    const t = text(file);
    const code = codeOf(file);
    const defs = spansOf(file);
    for (const n of names) {
      for (const m of t.matchAll(new RegExp(`(?<![\\w$.])${escape(n)}(?![\\w$])`, 'g'))) {
        const at = m.index ?? 0;
        if (/\/\/|^\s*\*/.test(t.slice(t.lastIndexOf('\n', at) + 1, at))) continue;
        /** @type {string | undefined} */
        let key;
        let bare = true;
        for (let pos = at, level = 0; level < 10; level++) {
          const open = around(t, code.pairs, pos);
          if (open === undefined) break;
          const ch = t[open];
          pos = open;
          if (ch === '[') {
            bare = false;
            continue;
          }
          if (ch === '{') {
            if (!/(?:[(,[:=?]|\breturn)$/.test(t.slice(Math.max(0, open - 12), open).replace(/\s+$/, ''))) continue;
            const part = partsOf(t, code, open).find(([a, b]) => a <= at && at < b);
            const k = part ? keyOf(t.slice(part[0], part[1])) : undefined;
            if (!k) break;
            key = k;
            bare = false;
            continue;
          }
          const callee = /([A-Za-z_$][\w$]*)\s*$/.exec(t.slice(Math.max(0, open - 80), open))?.[1];
          const reg = callee ? regs.get(callee) : undefined;
          if (!reg) {
            if (bare) break;
            continue;
          }
          const line = lineOf(file, at);
          if (defs.some((d) => line >= d.start && line <= d.end)) break;
          if (bare) {
            const arg = partsOf(t, code, open).find(([a, b]) => a <= at && at < b);
            if (arg && t.slice(arg[0], arg[1]).trim() === n && constantIn(file, n) === undefined) out.push({ ...reg, keys: objectKeys(file, n) });
          } else if (key?.startsWith('...')) out.push({ ...reg, keys: objectKeys(file, key.slice(3)) });
          else if (key) out.push({ ...reg, keys: [key] });
          break;
        }
      }
    }
    return out;
  };
  /**
   * @param {{ file: string, name: string, stores: string[], keys: string[] | null }} reg
   * @returns {{ file: string, names: Set<string>, tools: Set<string> }[]}
   */
  const readersOf = (reg) => {
    const { lines, decls, exported } = parsedOf(reg.file);
    const codeIn = (/** @type {string[]} */ ls, /** @type {{ start: number, end: number }} */ d) => withoutComments(ls.slice(d.start - 1, d.end).join('\n'));
    const storeRes = reg.stores.map(mentions);
    const values = decls.filter((d) => !d.type && d.name !== reg.name && !reg.stores.includes(d.name));
    const accessors = values.filter((d) => storeRes.some((r) => r.test(codeIn(lines, d)))).map((d) => d.name);
    if (reg.keys === null) return [{ file: reg.file, names: new Set(accessors), tools: new Set() }];
    if (!reg.keys.length) return [];
    const reads = new RegExp(`\\??\\.(?:${reg.keys.map(escape).join('|')})(?![\\w$])`);
    const reach = [...reg.stores, ...accessors].map(mentions);
    const own = values.filter((d) => reads.test(codeIn(lines, d)) && reach.some((r) => r.test(codeIn(lines, d)))).map((d) => d.name);
    /** @type {{ file: string, names: Set<string>, tools: Set<string> }[]} */
    const out = own.length ? [{ file: reg.file, names: new Set(own), tools: new Set() }] : [];
    /** @type {[string, string][]} */
    const walkFrom = accessors.flatMap((a) => (exported.has(a) ? [[reg.file, /** @type {string} */ (exported.get(a))]] : []));
    const visited = new Set();
    while (walkFrom.length) {
      const [file, name] = /** @type {[string, string]} */ (walkFrom.pop());
      if (visited.has(`${file}#${name}`)) continue;
      visited.add(`${file}#${name}`);
      for (const e of importers.get(file) ?? []) {
        if (e.reexport) {
          const as = e.names === 'all' ? name : e.names.get(name);
          if (as) walkFrom.push([e.from, as]);
          continue;
        }
        const local = e.names === 'all' ? undefined : e.names.get(name);
        if (!local || isTestFile(e.from)) continue;
        const p = parsedOf(e.from);
        const uses = mentions(local);
        const hit = (/** @type {{ start: number, end: number }} */ d) => {
          const c = codeIn(p.lines, d);
          return uses.test(c) && reads.test(c);
        };
        const holding = new Set(factoriesOf(e.from).map((f) => f.name));
        const names = p.decls.filter((d) => !d.type && !holding.has(d.name) && hit(d)).map((d) => d.name);
        const tools = spansOf(e.from).filter(hit).map((d) => d.tool);
        if (names.length || tools.length) out.push({ file: e.from, names: new Set(names), tools: new Set(tools) });
      }
    }
    return out;
  };

  const isTestFile = (/** @type {string} */ f) => TEST.test(f) && !/(^|\/)scale\//.test(f) && !f.startsWith('acceptance/') && !PLANNED.test(f.replace(/^tests\//, ''));

  /** @type {Set<string>} */
  const tools = new Set();
  /** @type {Set<string>} */
  const sampled = new Set();
  /** @type {Set<string>} */
  const tests = new Set();

  /**
   * @param {string} seed
   * @param {Set<string>} start
   * @param {Set<string>} startValues
   * @param {boolean} changed
   */
  const follow = (seed, start, startValues, changed) => {
    /** @type {Set<string>} */
    const reachedTools = new Set();
    /** @type {Set<string>} */
    const kindTools = new Set();
    /** @type {Set<string>} */
    const reachedTests = new Set();
    /** @type {Map<string, Set<string>>} */
    const seen = new Map();
    /** @type {{ file: string, local: Set<string>, exported: Set<string>, value: Set<string> }[]} */
    const queue = [{ file: seed, local: start, exported: new Set(), value: startValues }];
    while (queue.length) {
      const { file, local, exported: passing, value } = /** @type {(typeof queue)[number]} */ (queue.shift());
      const done = seen.get(file) ?? new Set();
      const freshLocal = [...local].filter((n) => !done.has(`l:${n}`));
      const freshPassing = [...passing].filter((n) => !done.has(`e:${n}`));
      const freshValue = [...value].filter((n) => !done.has(`v:${n}`));
      if (!freshLocal.length && !freshPassing.length && !freshValue.length && file !== seed) continue;
      for (const n of freshLocal) done.add(`l:${n}`);
      for (const n of freshPassing) done.add(`e:${n}`);
      for (const n of freshValue) done.add(`v:${n}`);
      seen.set(file, done);
      if (isTestFile(file)) {
        reachedTests.add(file);
        continue;
      }
      const { lines: body, decls, exported } = parsedOf(file);
      const typeNames = new Set(decls.filter((d) => d.type).map((d) => d.name));
      const valueLocal = new Set(freshValue.filter((n) => local.has(n) && !typeNames.has(n)));
      const changedLocal = new Set([...freshLocal, ...valueLocal]);
      for (const [set, types] of /** @type {[Set<string>, boolean][]} */ ([
        [changedLocal, true],
        [valueLocal, false],
      ])) {
        for (let grew = set.size > 0; grew; ) {
          grew = false;
          const res = [...set].map(mentions);
          for (const d of decls) {
            if (set.has(d.name) || (d.type && !types)) continue;
            const span = body.slice(d.start - 1, d.end).join('\n');
            if (res.some((r) => r.test(span))) {
              set.add(d.name);
              changedLocal.add(d.name);
              grew = true;
            }
          }
        }
      }
      for (const t of toolsMentioning(file, changedLocal, valueLocal)) reachedTools.add(t);
      for (const reg of registrations(file, valueLocal)) {
        for (const r of readersOf(reg)) {
          for (const t of r.tools) reachedTools.add(t);
          if (r.names.size) queue.push({ file: r.file, local: r.names, exported: new Set(), value: r.names });
        }
      }
      const spanOf = (/** @type {string[]} */ lines, /** @type {{ start: number, end: number }} */ d) => lines.slice(d.start - 1, d.end).join('\n');
      const constants = new Set(decls.filter((d) => changedLocal.has(d.name) && UNDO_TARGET.test(spanOf(body, d))).flatMap((d) => kindsNamed(spanOf(body, d))));
      if (file === seed && changed) {
        const was = tryGit(root, ['show', `${mergeBase}:${file}`]);
        if (was) {
          const old = declarationsOf(was);
          const names = new Set(decls.map((d) => d.name));
          for (const d of old.decls) if (!names.has(d.name) && UNDO_TARGET.test(spanOf(old.lines, d))) for (const k of kindsNamed(spanOf(old.lines, d))) constants.add(k);
        }
      }
      if (constants.size) {
        const home = packageOf(packages, file)?.dir;
        const own = sources.filter((f) => !isTestFile(f) && packageOf(packages, f)?.dir === home);
        const kinds = new Set(constants);
        for (let grew = true; grew; ) {
          grew = false;
          const named = [...kinds].map(mentions);
          for (const f of own) {
            const parsed = parsedOf(f);
            for (const d of parsed.decls) {
              if (kinds.has(d.name) || UNDO_TARGET.test(spanOf(parsed.lines, d))) continue;
              if (named.some((r) => r.test(spanOf(parsed.lines, d)))) {
                kinds.add(d.name);
                grew = true;
              }
            }
          }
        }
        const named = [...kinds].map(mentions);
        for (const f of own) {
          const lines = parsedOf(f).lines;
          for (const def of definitions.get(f) ?? []) if (named.some((r) => r.test(spanOf(lines, def)))) kindTools.add(def.tool);
        }
      }
      const out = new Set(freshPassing);
      const outValue = new Set(freshValue.filter((n) => passing.has(n)));
      for (const n of changedLocal) {
        const as = exported.get(n);
        if (as) out.add(as);
        if (as && valueLocal.has(n)) outValue.add(as);
      }
      if (!out.size && !outValue.size) continue;
      for (const n of outValue) out.add(n);
      for (const e of importers.get(file) ?? []) {
        /** @type {Set<string>} */
        const l = new Set();
        /** @type {Set<string>} */
        const x = new Set();
        /** @type {Set<string>} */
        const v = new Set();
        if (e.names === 'all') {
          if (e.reexport) for (const n of out) x.add(n);
          else if (e.alias) l.add(e.alias);
          if (e.reexport) for (const n of outValue) v.add(n);
          else if (e.alias && outValue.size) v.add(e.alias);
        } else {
          for (const [imported, as] of e.names) {
            if (out.has(imported)) (e.reexport ? x : l).add(as);
            if (outValue.has(imported)) v.add(as);
          }
        }
        if (l.size || x.size || v.size) queue.push({ file: e.from, local: l, exported: x, value: v });
      }
    }
    return { reachedTools, kindTools, reachedTests };
  };

  /**
   * @param {string} file
   * @param {string} token
   */
  const valueIn = (file, token) => {
    const t = token.trim();
    const quoted = /^(['"`])([^'"`\n$]+)\1$/.exec(t);
    if (quoted) return quoted[2];
    return /^[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)*$/.test(t) ? constantIn(file, t) : undefined;
  };
  /**
   * @param {string} file
   * @param {number} open
   * @param {string} key
   */
  const keyValue = (file, open, key) => {
    const t = text(file);
    const part = partsOf(t, codeOf(file), open).find(([a, b]) => keyOf(t.slice(a, b)) === key);
    return part ? t.slice(part[0], part[1]).replace(/^(?:\s|\/\/[^\n]*\n|\/\*[\s\S]*?\*\/)*['"]?[A-Za-z_$][\w$]*['"]?\s*:/, '') : undefined;
  };
  /**
   * @param {string} file
   * @param {number} at
   * @param {RegExp} re
   */
  const underKey = (file, at, re) => {
    const t = text(file);
    const { pairs } = codeOf(file);
    for (let pos = at, level = 0; level < 6; level++) {
      const open = around(t, pairs, pos);
      if (open === undefined) return false;
      if (re.test(t.slice(Math.max(0, open - 40), open))) return true;
      pos = open;
    }
    return false;
  };
  /** @type {Map<string, Set<string>> | undefined} */
  let handedTo;
  /** @param {string} tool */
  const handed = (tool) => {
    if (handedTo === undefined) {
      /** @type {Map<string, Set<string>>} */
      const out = new Map();
      handedTo = out;
      const add = (/** @type {string} */ t, /** @type {string | undefined} */ e) => {
        if (e) out.set(t, new Set([...(out.get(t) ?? []), e]));
      };
      for (const f of definitions.keys()) {
        const t = text(f);
        for (const d of spansOf(f)) {
          const open = around(t, codeOf(f).pairs, d.at, '{');
          const list = open === undefined ? undefined : keyValue(f, open, 'onEvents');
          for (const part of /^\s*\[([^\]]*)\]\s*$/.exec(list ?? '')?.[1]?.split(',') ?? []) add(d.tool, valueIn(f, part));
        }
      }
      for (const f of sources) {
        if (isTestFile(f) || !/\btool:/.test(text(f))) continue;
        const t = text(f);
        for (const m of t.matchAll(/\btool:/g)) {
          const open = around(t, codeOf(f).pairs, m.index ?? 0, '{');
          if (open === undefined) continue;
          const [name, type] = [keyValue(f, open, 'tool'), keyValue(f, open, 'type')];
          const t2 = name === undefined ? undefined : valueIn(f, name);
          if (t2 && type !== undefined && TOOL_SHAPE.test(t2)) add(t2, valueIn(f, type));
        }
      }
    }
    return handedTo.get(tool) ?? new Set();
  };
  /** @type {Map<string, Set<string>>} */
  const raisedBy = new Map();
  /** @param {string} event */
  const raisers = (event) => {
    let out = raisedBy.get(event);
    if (out !== undefined) return out;
    out = new Set();
    /** @type {Set<string>} */
    const holding = new Set();
    const declares = new RegExp(`\\bconst\\s+([A-Z][A-Z0-9_]*)\\s*(?::[^=\\n]*)?=\\s*['"]${escape(event)}['"]`, 'g');
    for (const f of sources) if (!isTestFile(f) && text(f).includes(event)) for (const m of text(f).matchAll(declares)) holding.add(m[1] ?? '');
    const given = new RegExp(`(?<![\\w$])type:\\s*(?:(['"\`])${escape(event)}\\1${holding.size ? `|(${[...holding].map(escape).join('|')})(?![\\w$.])` : ''})`, 'g');
    for (const f of sources) {
      const t = text(f);
      if (isTestFile(f) || !(t.includes(event) || [...holding].some((n) => t.includes(n)))) continue;
      const defs = spansOf(f);
      const facs = factoriesOf(f);
      const { decls } = parsedOf(f);
      /** @type {Set<string>} */
      const start = new Set();
      for (const m of t.matchAll(given)) {
        const at = m.index ?? 0;
        if (/\/\/|^\s*\*/.test(t.slice(t.lastIndexOf('\n', at) + 1, at))) continue;
        if (m[2] && constantIn(f, m[2]) !== event) continue;
        if (underKey(f, at, /\bexamples\s*:\s*$/)) continue;
        const line = lineOf(f, at);
        const def = defs.find((d) => line >= d.start && line <= d.end);
        const fac = facs.find((x) => line >= x.start && line <= x.end);
        const decl = decls.find((d) => !d.type && line >= d.start && line <= d.end);
        if (def) out.add(def.tool);
        else if (fac) for (const tool of fac.tools) out.add(tool);
        else if (decl) start.add(decl.name);
      }
      if (start.size) for (const tool of follow(f, start, start, false).reachedTools) out.add(tool);
    }
    raisedBy.set(event, out);
    return out;
  };

  const changedSources = changed.filter((f) => files.has(f) && existsSync(path.join(root, f)));
  const lines = changedLines(root, mergeBase, changedSources);
  const fieldLines = changedFields(root, mergeBase, changedSources);
  /** @type {Map<string, Set<string>>} */
  const fieldsSet = new Map();
  for (const seed of changedSources) {
    if (isTestFile(seed)) {
      tests.add(seed);
      because(seed, 'changed');
      continue;
    }
    /** @type {Set<string>} */
    const directTests = new Set((importers.get(seed) ?? []).map((e) => e.from).filter((f) => isTestFile(f)));
    const changedHere = lines.get(seed) ?? new Set();
    const { decls } = parsedOf(seed);
    const defs = spansOf(seed);
    const inDef = (/** @type {number} */ n) => defs.some((d) => n >= d.start && n <= d.end);
    /** @type {Set<string>} */
    const local = new Set();
    /** @type {Set<string>} */
    const seedValues = new Set();
    for (const d of decls) {
      const hit = changedHere === 'all' || [...changedHere].some((n) => n >= d.start && n <= d.end && !inDef(n));
      if (hit) local.add(d.name);
      if (hit && !d.type) seedValues.add(d.name);
    }
    for (const { line, field } of fieldLines.get(seed) ?? []) {
      if (!REGISTRY_FIELDS.has(field)) continue;
      for (const d of defs) if (line >= d.start && line <= d.end) fieldsSet.set(field, new Set([...(fieldsSet.get(field) ?? []), d.tool]));
    }
    const { reachedTools, kindTools, reachedTests } = follow(seed, local, new Set(seedValues), true);
    for (const d of defs) if (changedHere === 'all' || [...changedHere].some((n) => n >= d.start && n <= d.end)) reachedTools.add(d.tool);
    for (const fac of factoriesOf(seed)) {
      if (changedHere === 'all' || [...changedHere].some((n) => n >= fac.start && n <= fac.end && !inDef(n))) for (const t of fac.tools) reachedTools.add(t);
    }
    if (!reachedTools.size && !kindTools.size && seedValues.size) for (const d of spansOf(seed)) reachedTools.add(d.tool);
    const seedPkg = packageOf(packages, seed);
    if (reachedTools.size > BROAD) {
      const kept = onePerModule(reachedTools, homeOf);
      notes.push(`${seed} reaches ${reachedTools.size} tools; the plan takes one per module (${kept.length}), and the full suite runs the rest`);
      for (const t of kept) {
        tools.add(t);
        sampled.add(t);
        because(t, `one per module of the ${reachedTools.size} tools ${seed} reaches`);
      }
    } else {
      for (const t of reachedTools) {
        tools.add(t);
        because(t, t && definitions.get(seed)?.some((d) => d.tool === t) ? `defined in ${seed}` : `uses what ${seed} changed`);
      }
    }
    const kindKept = kindTools.size > BROAD ? onePerModule(kindTools, homeOf) : [...kindTools];
    if (kindTools.size > BROAD) notes.push(`${seed} changes undo targets whose line kinds ${kindTools.size} tools log; the plan takes one per module (${kindKept.length}), and the full suite runs the rest`);
    for (const t of kindKept) {
      tools.add(t);
      if (kindTools.size > BROAD) sampled.add(t);
      else sampled.delete(t);
      because(t, `logs the line kind of an undo target ${seed} changes`);
    }
    let keptTests = [...reachedTests];
    if (keptTests.length > COMMON) {
      const own = seedPkg?.short ?? '';
      keptTests = keptTests.filter((t) => directTests.has(t) || (seedPkg && t.startsWith(`${seedPkg.dir}/`) && seedPkg.dir !== 'tests') || (own && path.basename(t).includes(own)));
      notes.push(`${seed} reaches ${reachedTests.size} test files; the plan keeps the ${keptTests.length} that import it, are of its own package or are named after it, and the full suite runs the rest`);
    }
    for (const t of keptTests) {
      tests.add(t);
      because(t, `uses what ${seed} changed`);
    }
    const named = new RegExp(`['"\`/]${escape(path.posix.basename(seed))}['"\`]`);
    const naming = importers.has(seed) ? [] : [...files].filter((f) => isTestFile(f) && named.test(text(f)));
    if (naming.length <= COMMON) {
      for (const t of naming) {
        tests.add(t);
        because(t, `names ${seed}`);
      }
    }
  }

  /** @type {Set<string>} */
  const tables = new Set();
  /** @type {Set<string>} */
  const functions = new Set();
  for (const f of changed.filter((c) => /(^|\/)migrations\/.*\.sql$/.test(c) && existsSync(path.join(root, c)))) {
    const names = migrationNames(readFileSync(path.join(root, f), 'utf8'));
    for (const t of names.tables) tables.add(t);
    for (const fn of names.functions) functions.add(fn);
    for (const check of MIGRATION_CHECKS) {
      if (!existsSync(path.join(root, check))) continue;
      tests.add(check);
      because(check, `${f} changed`);
    }
  }
  if (tables.size) {
    const byTable = [...tablesOf].filter(([, ts]) => [...ts].some((t) => tables.has(t) || tables.has(t.replace(/^[a-z_]+\./, '')))).map(([tool]) => tool);
    const kept = byTable.length > BROAD ? onePerModule(new Set(byTable), homeOf) : byTable;
    if (byTable.length > BROAD) notes.push(`the changed migrations' tables are declared by ${byTable.length} tools; the plan takes one per module (${kept.length}), and the full suite runs the rest`);
    for (const t of kept) {
      tools.add(t);
      if (byTable.length > BROAD) sampled.add(t);
      because(t, `declares a table a changed migration names (${[...(tablesOf.get(t) ?? [])].filter((x) => tables.has(x)).join(', ')})`);
    }
  }

  for (const f of changed) {
    const m = /^tests\/src\/modules\/([\w-]+)\.ts$/.exec(f);
    if (!m) continue;
    const home = `packages/modules/${m[1]}`;
    const own = [...homeOf].filter(([, dir]) => dir === home).map(([t]) => t);
    const kept = own.length > BROAD ? onePerModule(new Set(own), homeOf, BROAD) : own;
    for (const t of kept) {
      tools.add(t);
      because(t, `its module's harness file ${f} changed`);
    }
  }

  if (changed.includes(KNOWN_GAPS)) {
    /**
     * @param {string | null} raw
     * @returns {{ tool: string }[]}
     */
    const gapsIn = (raw) => {
      try {
        return /** @type {{ gaps?: { tool: string }[] }} */ (JSON.parse(raw ?? '{}')).gaps ?? [];
      } catch {
        return [];
      }
    };
    const now = gapsIn(existsSync(path.join(root, KNOWN_GAPS)) ? readFileSync(path.join(root, KNOWN_GAPS), 'utf8') : null);
    const was = gapsIn(tryGit(root, ['show', `${mergeBase}:${KNOWN_GAPS}`]));
    const keys = (/** @type {{ tool: string }[]} */ gaps) => new Set(gaps.map((g) => JSON.stringify(g)));
    const [nowKeys, wasKeys] = [keys(now), keys(was)];
    const moved = new Set([...now.filter((g) => !wasKeys.has(JSON.stringify(g))), ...was.filter((g) => !nowKeys.has(JSON.stringify(g)))].map((g) => g.tool));
    for (const t of [...moved].sort()) {
      if (!homeOf.has(t)) continue;
      tools.add(t);
      sampled.delete(t);
      because(t, `its entry in ${KNOWN_GAPS} changed`);
    }
    if (existsSync(path.join(root, KNOWN_GAPS_TEST))) {
      tests.add(KNOWN_GAPS_TEST);
      because(KNOWN_GAPS_TEST, `${KNOWN_GAPS} changed`);
    }
  }

  const lists = readLists(root, (rel) => (existsSync(path.join(root, rel)) ? readFileSync(path.join(root, rel), 'utf8') : null));
  const before = readLists(root, (rel) => tryGit(root, ['show', `${mergeBase}:${rel}`]));
  const featuresById = new Map(lists.map((f) => [f.id, f]));
  const oldById = new Map(before.map((f) => [f.id, f]));
  /** @type {Set<string>} */
  const direct = new Set();
  /**
   * @param {string} id
   * @param {string} reason
   */
  const take = (id, reason) => {
    if (!featuresById.has(id)) return;
    direct.add(id);
    because(id, reason);
  };
  if (changed.some((f) => /^features\/[^/]+\.json$/.test(f))) {
    for (const f of lists) {
      const old = oldById.get(f.id);
      if (!old || JSON.stringify(old) !== JSON.stringify(f)) take(f.id, old ? 'its feature list entry changed' : 'a new feature');
    }
  }
  const changedBindings = new Set(changed.filter((f) => f.startsWith('acceptance/') && SOURCE.test(f)));
  if (changedBindings.size) {
    for (const f of lists) {
      for (const step of f.acceptance ?? []) {
        for (const link of [step.test ?? []].flat()) {
          const file = String(link).split('#')[0] ?? '';
          if (changedBindings.has(file)) take(f.id, `its binding ${file} changed`);
        }
      }
    }
  }
  const index = readIndex(root);
  const contracts = changed.filter((f) => /^acceptance\/contracts\/[^/]+\.ts$/.test(f));
  for (const [tool, entry] of Object.entries(index)) {
    if ((entry.contracts ?? []).some((c) => contracts.includes(c))) for (const id of entry.features ?? []) take(id, `a contract of ${tool} changed`);
  }
  /** @type {Set<string>} */
  const samples = new Set();
  /**
   * @param {string} id
   * @param {string} tool
   */
  const uses = (id, tool) => {
    if (!sampled.has(tool)) take(id, `uses ${tool}`);
    else if (featuresById.has(id) && !direct.has(id)) {
      samples.add(id);
      because(id, `uses ${tool}, a sampled tool`);
    }
  };
  for (const tool of tools) {
    for (const id of index[tool]?.features ?? []) uses(id, tool);
  }
  for (const f of lists) for (const t of f.tools ?? []) if (tools.has(t)) uses(f.id, t);
  for (const id of direct) samples.delete(id);
  /** @type {Set<string>} */
  const callers = new Set();
  const calls = bindingCalls(root, lists, new Set([...Object.keys(index), ...homeOf.keys()]));
  for (const tool of [...tools].filter((t) => !sampled.has(t)).sort()) {
    const by = [...(calls.get(tool) ?? [])].filter((id) => featuresById.has(id) && !direct.has(id));
    if (by.length > COMMON) {
      notes.push(`the bindings of ${by.length} more features call ${tool}; the plan keeps those that list it, and the full suite runs the rest`);
      continue;
    }
    for (const id of by) {
      callers.add(id);
      because(id, `its binding calls ${tool}`);
    }
  }
  if (changed.includes('acceptance/seed.json')) notes.push('acceptance/seed.json changed: every feature runs on the seed, and the full suite runs them all');

  const prereqs = (/** @type {Feature} */ f) => [...new Set([...(f.dependsOn ?? []), ...(f.acceptance ?? []).flatMap((s) => s.needs ?? [])])];
  /** @type {Set<string>} */
  const dependents = new Set();
  for (const f of lists) {
    if (direct.has(f.id)) continue;
    const on = prereqs(f).find((id) => direct.has(id));
    if (on) {
      dependents.add(f.id);
      because(f.id, `depends on or needs ${on}`);
    }
  }
  const run = new Set([...direct, ...dependents, ...callers, ...samples]);

  const testFiles = sources.filter(isTestFile);
  const judged = (/** @type {string} */ f) => {
    const own = [text(f)];
    for (const e of edgesOf(f, text(f), (spec) => resolve(files, byName, f, spec))) {
      if (path.posix.dirname(e.to) !== path.posix.dirname(f) || isTestFile(e.to)) continue;
      const users = (importers.get(e.to) ?? []).filter((i) => isTestFile(i.from)).length;
      if (users <= 3) own.push(text(e.to));
    }
    return own.join('\n');
  };
  /** @type {Map<string, string>} */
  const judgedText = new Map();
  const judgedOf = (/** @type {string} */ f) => {
    let t = judgedText.get(f);
    if (t === undefined) {
      t = judged(f);
      judgedText.set(f, t);
    }
    return t;
  };
  /**
   * @param {string} label
   * @param {RegExp} re
   * @param {string} home
   */
  const naming = (label, re, home) => {
    const hits = testFiles.filter((f) => re.test(judgedOf(f)));
    let kept = hits;
    if (hits.length > COMMON) {
      kept = hits.filter((f) => home && path.basename(f).includes(home));
      notes.push(`${hits.length} test files name ${label}; the plan keeps the ${kept.length} named after ${home || 'it'}, and the full suite runs the rest`);
    }
    for (const f of kept) {
      tests.add(f);
      because(f, `names ${label}`);
    }
  };
  for (const tool of [...tools].filter((t) => !sampled.has(t)).sort()) {
    const home = index[tool]?.module ?? tool.split('.')[0] ?? '';
    naming(tool, new RegExp(`['"\`]${escape(tool)}['"\`]`), home);
  }
  for (const tool of [...tools].filter((t) => !sampled.has(t)).sort()) {
    const home = index[tool]?.module ?? tool.split('.')[0] ?? '';
    for (const event of [...handed(tool)].sort()) {
      naming(`${event}, the event ${tool} is handed`, new RegExp(`['"\`]${escape(event)}['"\`]`), home);
      const by = [...raisers(event)].filter((r) => r !== tool).sort();
      if (!by.length || !home) continue;
      if (by.length > BROAD) {
        notes.push(`${by.length} tools raise ${event}, the event ${tool} is handed; the plan takes no test file for them, and the full suite runs them`);
        continue;
      }
      const res = by.map((r) => /** @type {[string, RegExp]} */ ([r, new RegExp(`['"\`]${escape(r)}['"\`]`)]));
      const hits = testFiles.flatMap((f) => {
        if (!path.basename(f).includes(home)) return [];
        const raiser = res.find(([, re]) => re.test(judgedOf(f)))?.[0];
        return raiser ? [/** @type {[string, string]} */ ([f, raiser])] : [];
      });
      for (const [f, raiser] of hits) {
        tests.add(f);
        because(f, `names ${raiser}, which raises ${event}, the event ${tool} is handed`);
      }
    }
  }
  for (const table of [...tables].sort()) {
    naming(`table ${table}`, new RegExp(`\\b(?:from|into|update|join|table)\\s+${escape(table)}\\b`, 'i'), table.split(/[._]/)[0] ?? '');
  }
  for (const [field, changedBy] of [...fieldsSet].sort(([a], [b]) => a.localeCompare(b))) {
    const reads = new RegExp(`\\.${field}\\b`);
    for (const f of testFiles) {
      const t = judgedOf(f);
      if (!WALKS_REGISTRY.test(t) || !reads.test(t)) continue;
      tests.add(f);
      because(f, `walks the registry and reads ${field}, which ${[...changedBy].sort().join(', ')} changed`);
    }
  }
  for (const fn of [...functions].sort()) {
    const bare = fn.replace(/^[a-z_]+\./, '');
    if (bare.length >= 6) naming(`function ${fn}`, mentions(bare), '');
  }

  const catalogueChanged = changed.some((file) => /^(crates|apps\/server)\//.test(file) || ['Cargo.lock', 'Cargo.toml', 'apps/web/src/api/reads.generated.ts', 'apps/web/src/api/tools.generated.ts', 'tests/src/web-reads.ts'].includes(file));
  if ((tools.size > 0 || catalogueChanged) && testFiles.includes(WEB_READS_TEST)) {
    tests.add(WEB_READS_TEST);
    because(WEB_READS_TEST, "checks the web app's generated lists of read and undoable tools against the registry");
  }
  const routesChanged = changed.some(
    (file) => file === 'tests/src/app-routes.ts' || (file.startsWith('apps/web/src/') && /\.tsx?$/.test(file) && existsSync(path.join(root, file)) && /\bcreate(Root)?Route\(/.test(readFileSync(path.join(root, file), 'utf8'))),
  );
  if (routesChanged && testFiles.includes(WEB_READS_TEST)) {
    tests.add(WEB_READS_TEST);
    because(WEB_READS_TEST, "checks the server's list of the web app's pages against its route tree (a route changed)");
  }

  if (changed.some((file) => file.startsWith('infra/deploy/')) && files.has(DEPLOY_TEST)) {
    tests.add(DEPLOY_TEST);
    because(DEPLOY_TEST, 'exercises infra/deploy with local stand-ins for the cloud services');
  }

  /** @type {Record<string, string[]>} */
  const byPackage = {};
  for (const f of [...tests].sort()) {
    const pkg = packageOf(packages, f);
    if (!pkg) continue;
    (byPackage[pkg.dir] ??= []).push(f.slice(pkg.dir.length + 1));
  }
  const count = (/** @type {string} */ dir, /** @type {RegExp} */ re) => (existsSync(path.join(root, dir)) ? readdirSync(path.join(root, dir)).filter((n) => re.test(n)).length : 0);
  const shards = tools.size ? Math.min(tools.size, count('tests/test/invariants', /^shard-\d+\.test\.ts$/)) : 0;
  const parts = run.size ? Math.min(run.size, count('tests/test/acceptance', /^part-\d+\.test\.ts$/)) : 0;
  return {
    changed,
    tools: [...tools].sort(),
    tables: [...tables].sort(),
    features: { direct: [...direct].sort(), dependents: [...dependents].sort(), callers: [...callers].filter((id) => !dependents.has(id)).sort(), samples: [...samples].filter((id) => !dependents.has(id) && !callers.has(id)).sort() },
    run: [...run].sort(),
    tests: byPackage,
    shards,
    parts,
    notes,
    why,
  };
}

/**
 * @param {Set<string>} tools
 * @param {Map<string, string>} homeOf
 * @param {number} [max]
 */
function onePerModule(tools, homeOf, max = Infinity) {
  /** @type {Map<string, string>} */
  const first = new Map();
  for (const t of [...tools].sort()) {
    const home = homeOf.get(t) ?? '';
    if (!first.has(home)) first.set(home, t);
  }
  return [...first.values()].slice(0, max);
}

/**
 * @typedef {{ id: string, tools?: string[], dependsOn?: string[], acceptance?: { id: string, needs?: string[], test?: string | string[] }[] }} Feature
 */

/**
 * @param {string} root
 * @param {(rel: string) => string | null} read
 * @returns {Feature[]}
 */
function readLists(root, read) {
  const dir = path.join(root, 'features');
  if (!existsSync(dir)) return [];
  return readdirSync(dir)
    .filter((n) => n.endsWith('.json'))
    .sort()
    .flatMap((n) => {
      const t = read(`features/${n}`);
      if (t === null) return [];
      try {
        return /** @type {{ features?: Feature[] }} */ (JSON.parse(t)).features ?? [];
      } catch {
        return [];
      }
    });
}

/**
 * @param {string} root
 * @param {Feature[]} lists
 * @param {Set<string>} known
 * @returns {Map<string, Set<string>>}
 */
function bindingCalls(root, lists, known) {
  /** @type {Map<string, Set<string>>} */
  const constants = new Map();
  const contracts = path.join(root, 'acceptance', 'contracts');
  for (const name of existsSync(contracts) ? readdirSync(contracts).filter((n) => n.endsWith('.ts')) : []) {
    const text = readFileSync(path.join(contracts, name), 'utf8');
    for (const m of text.matchAll(/export const ([A-Z][A-Za-z0-9]*) = contract\(\{\s*name:\s*['"]([^'"]+)['"]/g)) {
      constants.set(m[1] ?? '', new Set([...(constants.get(m[1] ?? '') ?? []), m[2] ?? '']));
    }
  }
  const files = new Set(lists.flatMap((f) => (f.acceptance ?? []).flatMap((s) => [s.test ?? []].flat().map((l) => String(l).split('#')[0] ?? ''))));
  /** @type {Map<string, Set<string>>} */
  const out = new Map();
  for (const file of files) {
    const abs = path.join(root, file);
    if (!file || !existsSync(abs)) continue;
    const text = readFileSync(abs, 'utf8');
    const keys = [...text.matchAll(/^\s*['"]([a-z][\w-]*(?:\.[\w-]+)+)\.([\w-]+)['"]\s*:\s*async\b/gm)];
    for (const [i, k] of keys.entries()) {
      const body = text.slice(k.index, keys[i + 1]?.index ?? text.length);
      /** @type {Set<string>} */
      const named = new Set();
      for (const m of body.matchAll(/['"`]([a-z][a-z0-9-]*(?:\.[a-z0-9-]+)+)['"`]/g)) if (known.has(m[1] ?? '')) named.add(m[1] ?? '');
      for (const m of body.matchAll(/\.([A-Z][A-Za-z0-9]*)\b/g)) for (const t of constants.get(m[1] ?? '') ?? []) named.add(t);
      for (const t of named) out.set(t, new Set([...(out.get(t) ?? []), k[1] ?? '']));
    }
  }
  return out;
}

/**
 * @param {string} root
 * @returns {Record<string, { module?: string, features?: string[], contracts?: string[] }>}
 */
function readIndex(root) {
  try {
    return JSON.parse(readFileSync(path.join(root, 'acceptance', 'contracts', 'index.json'), 'utf8')).tools ?? {};
  } catch {
    return {};
  }
}

export const BROAD_FILES = Number(process.env['MADOS_IMPACTED_BROAD_FILES'] ?? 1000);

/**
 * @param {Plan} plan
 * @param {{ features: number, shards: number }} totals
 */
export function broadReason(plan, totals) {
  if (plan.changed.length > BROAD_FILES) return `${plan.changed.length} changed files, over ${BROAD_FILES}`;
  if (totals.features > 0 && plan.run.length * 2 >= totals.features) return `the plan runs ${plan.run.length} of ${totals.features} features`;
  if (totals.shards > 0 && plan.shards * 2 >= totals.shards) return `the plan runs ${plan.shards} of ${totals.shards} invariant shards`;
  return '';
}

/** @param {Plan} plan */
export function describePlan(plan) {
  const n = (/** @type {number} */ k, /** @type {string} */ one, /** @type {string} */ many = `${one}s`) => `${k} ${k === 1 ? one : many}`;
  const files = Object.values(plan.tests).flat().length;
  const list = (/** @type {string[]} */ xs, max = 12) => (xs.length ? `: ${xs.slice(0, max).join(', ')}${xs.length > max ? `, and ${xs.length - max} more` : ''}` : '');
  return [
    `IMPACTED ${n(plan.changed.length, 'changed file')}: ${n(plan.tools.length, 'tool')}, ${n(plan.tables.length, 'table')}, ${n(plan.run.length, 'feature')} (${plan.features.direct.length} changed or using a changed tool, ${plan.features.dependents.length} dependent, ${plan.features.callers.length} whose bindings call one${plan.features.samples.length ? `, ${plan.features.samples.length} listing a sampled one` : ''}), ${n(plan.shards, 'invariant shard')}, ${n(plan.parts, 'acceptance part')}, ${n(files, 'other test file')}`,
    ...(plan.tools.length ? [`  tools${list(plan.tools)}`] : []),
    ...(plan.tables.length ? [`  tables${list(plan.tables)}`] : []),
    ...(plan.features.direct.length ? [`  features${list(plan.features.direct)}`] : []),
    ...(files ? [`  test files${list(Object.entries(plan.tests).flatMap(([dir, fs]) => fs.map((f) => `${dir}/${f}`)), 20)}`] : []),
    ...plan.notes.map((note) => `NOTE ${note}`),
  ];
}
