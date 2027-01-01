#!/usr/bin/env node
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

/// <reference types="node" />

import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { languages } from '../src/i18n/languages.ts';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../..');
const LOCALES = 'apps/web/src/locales';
const SERVER_WORDS = 'apps/server/src/texts.rs';
const SERVER_LANGUAGES = 'crates/platform/src/people/preferences.rs';
type Words = Record<string, string>;
type Form = (typeof FORMS)[number];

const MARKUP_OR_LINK = /<\/?[a-z]|https?:|www\./i;
const FORMS = ['zero', 'one', 'two', 'few', 'many'] as const;
const USAGE = `Usage: pnpm -s languages         what is missing or wrong in each language
       pnpm -s languages <lang>  its missing strings as JSON, each key with its English`;

const jsonFiles = (dir: string) => readdirSync(dir).filter((f) => f.endsWith('.json')).sort();
const placeholders = (text: string) => new Set(Array.from(text.matchAll(/\{(\w+)\}/g), (m) => m[1] ?? ''));

const spans = new Map<string, Partial<Record<Intl.LDMLPluralRule, number>>>();
function numbersOf(lang: string) {
  const known = spans.get(lang);
  if (known) return known;
  const rules = new Intl.PluralRules(lang);
  const out: Partial<Record<Intl.LDMLPluralRule, number>> = {};
  for (let n = 0; n <= 1000; n++) out[rules.select(n)] = (out[rules.select(n)] ?? 0) + 1;
  spans.set(lang, out);
  return out;
}
const formsOf = (lang: string): Form[] => FORMS.filter((f) => numbersOf(lang)[f]);

function split(key: string): { base: string; form: Form } | null {
  const at = key.lastIndexOf('.');
  const form = FORMS.find((f) => f === key.slice(at + 1));
  return form ? { base: key.slice(0, at), form } : null;
}
const counted = (en: Words, base: string): string | undefined => (en[base] !== undefined && (en[`${base}.one`] !== undefined || placeholders(en[base]).has('count')) ? en[base] : undefined);

function sourceOf(en: Words, key: string): string | undefined {
  const plural = split(key);
  return en[key] ?? (plural ? counted(en, plural.base) : undefined);
}

function wanted(en: Words, lang: string): Words {
  const out: Words = {};
  for (const [key, text] of Object.entries(en)) {
    out[key] = text;
    if (en[`${key}.one`] !== undefined) for (const form of formsOf(lang)) out[`${key}.${form}`] ??= en[`${key}.${form}`] ?? text;
  }
  return out;
}

export function textProblem(en: Words, lang: string, key: string, said: string): string | null {
  const source = sourceOf(en, key);
  const plural = split(key);
  if (source === undefined || (en[key] === undefined && plural && !numbersOf(lang)[plural.form])) return `${key} is not in English`;
  if (MARKUP_OR_LINK.test(said) && !MARKUP_OR_LINK.test(source)) return `${key} adds HTML or a link that is not in the English`;
  const need = placeholders(source);
  const have = placeholders(said);
  const many = plural ? counted(en, plural.base) : undefined;
  if (plural && many !== undefined) {
    const leavesItOut = numbersOf(lang)[plural.form] === 1 || (plural.form === 'one' && en[key] !== undefined && !need.has('count'));
    if (leavesItOut) have.delete('count');
    if (leavesItOut) need.delete('count');
    else if (placeholders(many).has('count')) need.add('count');
  }
  const list = (set: Set<string>) => [...set].sort().map((p) => `{${p}}`).join(' ') || 'none';
  return list(need) === list(have) ? null : `${key} must have the placeholders ${list(need)}, and has ${list(have)}`;
}

export function formProblems(en: Words, lang: string, words: Words): { key: string; detail: string }[] {
  const out = [];
  for (const key of Object.keys(words)) {
    const plural = split(key);
    if (!plural || counted(en, plural.base) === undefined) continue;
    const lacks = [plural.base, ...formsOf(lang).map((f) => `${plural.base}.${f}`)].filter((k) => !words[k]);
    if (lacks.length) out.push({ key, detail: `${key} needs its other plural forms too: ${lacks.join(', ')}` });
  }
  return out;
}

export function missingFrom(en: Words, lang: string, words: Words): Words {
  return Object.fromEntries(Object.entries(wanted(en, lang)).filter(([key]) => !words[key]));
}

export function folderProblems(root: string, registered: object, serverSource: string, serverWords: string): string[] {
  const out = [];
  const folders = readdirSync(root, { withFileTypes: true }).filter((e) => e.isDirectory()).map((e) => e.name);
  const files = jsonFiles(path.join(root, 'en'));
  const accepted = /LANGUAGES: \[&str; \d+\] = \[([^\]]*)\]/.exec(serverSource)?.[1] ?? '';
  for (const lang of folders) if (!Object.hasOwn(registered, lang)) out.push(`${lang} has a folder in ${LOCALES} but is not in apps/web/src/i18n/languages.ts`);
  for (const lang of Object.keys(registered)) {
    const own = folders.includes(lang) ? jsonFiles(path.join(root, lang)) : [];
    const lacks = files.filter((f) => !own.includes(f));
    if (lacks.length) out.push(`${lang} is in apps/web/src/i18n/languages.ts but ${LOCALES}/${lang} lacks ${lacks.join(', ')}`);
    for (const f of own.filter((name) => !files.includes(name))) out.push(`${LOCALES}/${lang}/${f} has no English file`);
    if (!accepted.includes(`"${lang}"`)) out.push(`${lang} is not in LANGUAGES in ${SERVER_LANGUAGES}, so the server refuses it as a User's language`);
    if (!serverWords.includes(`"${lang}"`)) out.push(`${lang} is not in FILES in ${SERVER_WORDS}, so the server writes to people in English`);
  }
  return out;
}

const wordsOf = (root: string, lang: string): Words => Object.assign({}, ...jsonFiles(path.join(root, lang)).map((f) => JSON.parse(readFileSync(path.join(root, lang, f), 'utf8')) as Words)) as Words;

function problems(root: string, en: Words, translated: readonly string[]): string[] {
  const out = folderProblems(root, languages, readFileSync(path.join(ROOT, SERVER_LANGUAGES), 'utf8'), readFileSync(path.join(ROOT, SERVER_WORDS), 'utf8'));
  const used = execFileSync('git', ['-C', ROOT, 'grep', '--untracked', '-hoE', '"server\\.[a-zA-Z]+\\.[A-Za-z0-9]+"', '--', 'crates/*.rs'], { encoding: 'utf8' }).split('\n').map((k) => k.slice(1, -1));
  for (const key of new Set(used)) if (key && en[key] === undefined) out.push(`${key} is used by the server but is not in ${LOCALES}/en/server.json`);
  for (const lang of translated) {
    const words = wordsOf(root, lang);
    const wrong = [...Object.entries(words).map(([key, said]) => textProblem(en, lang, key, said)).filter(Boolean), ...formProblems(en, lang, words).map((p) => p.detail)];
    out.push(...wrong.map((p) => `${lang} ${p}`));
  }
  return out;
}

function main([lang, ...rest]: string[]): number {
  if (rest.length || lang === 'en' || (lang !== undefined && !Object.hasOwn(languages, lang))) {
    console.error(USAGE);
    return 2;
  }
  const root = path.join(ROOT, LOCALES);
  const en = wordsOf(root, 'en');
  if (lang) {
    console.log(JSON.stringify(missingFrom(en, lang, wordsOf(root, lang)), null, 2));
    return 0;
  }
  const translated = Object.keys(languages).filter((l) => l !== 'en' && existsSync(path.join(root, l)));
  const wrong = problems(root, en, translated);
  for (const problem of wrong) console.log(`ERROR ${problem}`);
  for (const l of translated) {
    const missing = Object.keys(missingFrom(en, l, wordsOf(root, l))).length;
    if (missing) console.log(`WARN ${l} ${missing} strings missing. List them with pnpm -s languages ${l}`);
  }
  return wrong.length ? 1 : 0;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) process.exitCode = main(process.argv.slice(2));
