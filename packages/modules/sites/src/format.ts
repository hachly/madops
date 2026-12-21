// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { lookProblem } from './render/look.ts';
import { MAX_COMPONENTS, MAX_DEPTH, propProblem, styleSafe, type PropSpec } from '@mados/pages';
import * as z from 'zod';
import { readComponent, type ComponentInfo } from './components.ts';
import { librarySpec, libraryTypes } from './library.ts';
import { MAX_LLMS, MAX_ROBOTS, robotsProblems } from './seo-files.ts';

export interface Problem {
  path: string;
  message: string;
}

export type Files = Record<string, string>;

export const PROJECT_TYPES = ['website', 'funnel', 'store', 'webinar', 'blog', 'form', 'survey', 'quiz'] as const;
export type ProjectType = (typeof PROJECT_TYPES)[number];

export const SITE_TYPES = ['website', 'funnel', 'store'] as const;

export const isSite = (type: string): boolean => (SITE_TYPES as readonly string[]).includes(type);

export const MAX_FILES = 500;
export const MAX_PROJECT_BYTES = 20_000_000;
export const MAX_PAGE_BYTES = 2_000_000;
export const MAX_ASSET_BYTES = 5_000_000;
export const MAX_CODE_BYTES = 256 * 1024;
export const MAX_PAGES = 200;

export const SITE_FILE = 'site.json';
export const STYLE_FILE = 'styles.json';

const UUID = '[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}';
const PAGE_FILE = new RegExp(`^pages/(${UUID})\\.json$`);
const CONTENT_FILE = new RegExp(`^content/([a-z]{2})/(${UUID})\\.json$`);
export function contentFileOf(path: string): { language: string; pageId: string } | null {
  const [, language, pageId] = CONTENT_FILE.exec(path) ?? [];
  return language && pageId ? { language, pageId } : null;
}
const COMPONENT_FILE = /^components\/([A-Z][A-Za-z0-9]{0,63})\.(jsx|tsx)$/;
const ASSET_FILE = /^assets\/(?:[A-Za-z0-9][A-Za-z0-9._-]{0,99}\/){0,8}[A-Za-z0-9][A-Za-z0-9._-]{0,99}$/;

export const SITE_PATH = /^\/(?:[a-z0-9][a-z0-9._~-]*(?:\/[a-z0-9][a-z0-9._~-]*)*)?$/;

export type FileKind = 'site' | 'style' | 'page' | 'component' | 'content' | 'asset';

export function fileKind(path: string): FileKind | null {
  if (path === SITE_FILE) return 'site';
  if (path === STYLE_FILE) return 'style';
  if (PAGE_FILE.test(path)) return 'page';
  if (COMPONENT_FILE.test(path)) return 'component';
  if (CONTENT_FILE.test(path)) return 'content';
  if (ASSET_FILE.test(path) && !path.split('/').some((part) => part === '..' || part === '.')) return 'asset';
  return null;
}

export const pagePath = (id: string) => `pages/${id}.json`;
export const pageIdOf = (path: string) => PAGE_FILE.exec(path)?.[1] ?? null;
export const componentPath = (name: string, files: Files) => (Object.hasOwn(files, `components/${name}.tsx`) ? `components/${name}.tsx` : `components/${name}.jsx`);
export const contentPath = (language: string, pageId: string) => `content/${language}/${pageId}.json`;

export const visibleFile = (path: string) => path !== SITE_FILE && path !== 'static.upload';

export const FILES_HELD = 'styles.json, pages/<page id>.json, components/<Name>.jsx, content/<language>/<page id>.json and assets/<path>';

export interface SiteNode {
  type: string;
  props?: Record<string, unknown> | undefined;
  children?: SiteNode[] | undefined;
}

export const SiteNode: z.ZodType<SiteNode> = z.lazy(() => z.object({ type: z.string().min(1), props: z.record(z.string(), z.unknown()).optional(), children: z.array(SiteNode).optional() }));

export const Seo = z
  .object({
    title: z.string().max(300).nullable().optional(),
    description: z.string().max(1000).nullable().optional(),
    image: z.string().max(2000).nullable().optional(),
    canonical: z.string().max(2000).nullable().optional(),
    noindex: z.boolean().optional(),
    nofollow: z.boolean().optional(),
  })
  .strict();
export type Seo = z.infer<typeof Seo>;

export const VERIFICATION_CODE = /^[A-Za-z0-9_=-]{6,128}$/;

export const SCRIPT_PURPOSES = ['necessary', 'preferences', 'analytics', 'marketing'] as const;

export const Script = z
  .object({
    name: z.string().max(120),
    placement: z.enum(['head', 'body']),
    code: z.string(),
    purpose: z.enum(SCRIPT_PURPOSES).nullable().optional(),
    tracking: z.boolean().optional(),
  })
  .strict();
export type Script = z.infer<typeof Script>;

export const Code = z.object({ css: z.string().optional(), scripts: z.array(Script).max(50).optional() }).strict();
export type Code = z.infer<typeof Code>;

export const PageFile = z
  .object({ format: z.literal(1), kind: z.literal('web'), seo: Seo.optional(), code: Code.optional(), schema: z.array(z.record(z.string(), z.unknown())).optional(), body: z.array(SiteNode) })
  .strict();
export type PageFile = z.infer<typeof PageFile>;

export const ContentFile = z.object({ texts: z.record(z.string(), z.string()).optional(), seo: Seo.optional() }).strict();
export type ContentFile = z.infer<typeof ContentFile>;

export const PageEntry = z.object({ id: z.string().regex(new RegExp(`^${UUID}$`)), name: z.string().trim().min(1).max(120), path: z.string() }).strict();
export type PageEntry = z.infer<typeof PageEntry>;

export const Redirect = z.object({ from: z.string(), to: z.string(), permanent: z.boolean() }).strict();
export type Redirect = z.infer<typeof Redirect>;

export const SiteFile = z
  .object({
    pages: z.array(PageEntry),
    notFound: z.string().nullable(),
    redirects: z.array(Redirect).max(500),
    languages: z.object({ default: z.string(), others: z.array(z.string()) }).strict(),
    code: Code,
    seo: z
      .object({
        title: z.string().optional(),
        description: z.string().optional(),
        image: z.string().optional(),
        robots: z.string().max(MAX_ROBOTS).optional(),
        llms: z.string().max(MAX_LLMS).optional(),
        llmsTxt: z.boolean().optional(),
        aiCrawlers: z.enum(['allow', 'block']).optional(),
        verification: z.object({ google: z.string().regex(VERIFICATION_CODE).optional(), bing: z.string().regex(VERIFICATION_CODE).optional() }).strict().optional(),
        indexNow: z.boolean().optional(),
      })
      .strict(),
    notes: z.array(z.string()),
  })
  .strict();
export type SiteFile = z.infer<typeof SiteFile>;

export const StylesFile = z.object({ tokens: z.record(z.string(), z.string()), css: z.string(), fonts: z.array(z.object({ family: z.string(), url: z.string() }).strict()).max(20) }).strict();
export type StylesFile = z.infer<typeof StylesFile>;

export const EMPTY_SITE: SiteFile = { pages: [], notFound: null, redirects: [], languages: { default: 'en', others: [] }, code: {}, seo: {}, notes: [] };
export const EMPTY_STYLES: StylesFile = { tokens: {}, css: '', fonts: [] };

function parseJson(file: string, text: string): { value: unknown } | { problem: Problem } {
  try {
    return { value: JSON.parse(text) as unknown };
  } catch (error) {
    const message = String((error as Error).message);
    const pos = Number(/position (\d+)/.exec(message)?.[1] ?? NaN);
    const at = Number.isFinite(pos) ? pos : text.length;
    const before = text.slice(0, at);
    const line = before.split('\n').length;
    const column = at - before.lastIndexOf('\n');
    const reason = message.replace(/^.*?: /, '').replace(/ in JSON at position \d+.*$/s, '').replace(/,? ?"[^"]*" is not valid JSON$/, '');
    return { problem: { path: file, message: `Line ${line}, column ${column}: ${file} is not valid JSON (${reason}).` } };
  }
}

export function readJson<T>(file: string, text: string | undefined, schema: z.ZodType<T>, problems: Problem[]): T | null {
  if (text === undefined) return null;
  const parsed = parseJson(file, text);
  if ('problem' in parsed) {
    problems.push(parsed.problem);
    return null;
  }
  const checked = schema.safeParse(parsed.value);
  if (!checked.success) {
    for (const item of checked.error.issues.map((issue) => ({ path: `${file}#${issue.path.join('.') || '(file)'}`, message: issue.message }))) problems.push(item);
    return null;
  }
  return checked.data;
}

const quiet = <T>(file: string, text: string | undefined, schema: z.ZodType<T>): T | null => readJson(file, text, schema, []);

export const siteOf = (files: Files): SiteFile => quiet(SITE_FILE, files[SITE_FILE], SiteFile) ?? EMPTY_SITE;

export const MANIFEST_FILE = 'pages.json';
export const Manifest = z.object({ pages: SiteFile.shape.pages, notFound: SiteFile.shape.notFound, redirects: SiteFile.shape.redirects }).strict();
export type Manifest = z.infer<typeof Manifest>;
export function manifestOf(files: Files): string {
  const site = siteOf(files);
  return writeJson({ pages: site.pages, notFound: site.notFound, redirects: site.redirects });
}
export const stylesOf = (files: Files): StylesFile => quiet(STYLE_FILE, files[STYLE_FILE], StylesFile) ?? EMPTY_STYLES;
export const pageOf = (files: Files, id: string): PageFile | null => quiet(pagePath(id), files[pagePath(id)], PageFile);
export const contentOf = (files: Files, language: string, id: string): ContentFile | null => quiet(contentPath(language, id), files[contentPath(language, id)], ContentFile);

export const writeJson = (value: unknown) => `${JSON.stringify(value, null, 2)}\n`;

const MERGE = /\{\{[^{}]+\}\}/;
export const TOKEN_NAME = /^[a-z][a-z0-9-]{0,40}(?:\.[a-z0-9][a-z0-9-]{0,40}){1,3}$/;

export function linkProblem(value: string, absolute: readonly string[] = ['http', 'https', 'mailto', 'tel']): string | null {
  const trimmed = value.trim();
  if (MERGE.test(trimmed)) return null;
  if (trimmed.startsWith('#')) return /^#[A-Za-z0-9_:-]{1,64}$/.test(trimmed) ? null : `"${value}" is not a place on the page: write # and a name, such as #form.`;
  if (trimmed.startsWith('/')) return SITE_PATH.test(trimmed.split(/[?#]/)[0] ?? '') ? null : `"${value}" is not an address on this site: use lower-case words joined by slashes, such as /pricing.`;
  let url: URL;
  try {
    url = new URL(trimmed);
  } catch {
    return `"${value}" is not a link: write a full address starting with https://, or an address on the site such as /pricing.`;
  }
  const scheme = url.protocol.slice(0, -1);
  return absolute.includes(scheme) ? null : `"${value}" uses ${scheme}:, which is not allowed here: use ${absolute.map((s) => `${s}:`).join(' or ')}.`;
}

export function httpsProblem(value: string): string | null {
  try {
    const url = new URL(value.trim());
    return url.protocol === 'https:' ? null : `"${value}" must be a full https address.`;
  } catch {
    return `"${value}" must be a full https address, such as https://www.example.com/page.`;
  }
}

type PropShape = Pick<PropSpec, 'name' | 'type' | 'choices' | 'fields'>;

export function tokenValueProblem(name: string, value: string): string | null {
  if (/\b(?:url|image|image-set|cross-fade|element|src)\s*\(/i.test(value)) return `${name} must be a plain value, not an address: put a picture in its own setting.`;
  if (name.startsWith('colour.')) return styleSafe({ type: 'colour' }, value) ? null : `${name} must be a colour such as #0a7f3f.`;
  if (name.startsWith('font.')) return styleSafe({ type: 'font' }, value) ? null : `${name} must be a list of font names, such as "Georgia, serif".`;
  if (name === 'logo') return value.trim() === '' || linkProblem(value, ['https', 'http']) === null ? null : 'logo must be the address of an image, starting with https://.';
  return /^[A-Za-z0-9 #%.,()'"/+-]{0,200}$/.test(value) ? null : `${name} must be a plain value such as 16px or 1.5rem.`;
}

const siteProp = (spec: PropShape, value: unknown, tokens: ReadonlySet<string>): string | null => propProblem(spec, value, 'web', { tokens: [...tokens], siteLinks: true, htmlBytes: MAX_CODE_BYTES });

const isBlank = (value: unknown) => value === undefined || value === null || (typeof value === 'string' && value.trim() === '');

const SHARED_PROPS = new Set(['id', 'breakpoints', 'visibleWhen', 'look']);

interface CheckProps {
  title: string;
  required: boolean;
  strict: boolean;
  tokens: ReadonlySet<string>;
}

function checkProps(props: Record<string, unknown>, specs: readonly (PropShape & { required?: boolean })[], at: string, problems: Problem[], options: CheckProps): void {
  const known = new Set(specs.map((s) => s.name));
  for (const spec of specs) {
    const value = props[spec.name];
    if (isBlank(value)) {
      if (options.required && spec.required) problems.push({ path: `${at}.${spec.name}`, message: `A ${options.title} needs its ${spec.name}.` });
      continue;
    }
    const problem = siteProp(spec, value, options.tokens);
    if (problem !== null) problems.push({ path: `${at}.${spec.name}`, message: `The ${options.title}'s ${problem.charAt(0).toLowerCase()}${problem.slice(1)}` });
  }
  if (options.strict) {
    for (const name of Object.keys(props)) {
      if (!known.has(name) && !SHARED_PROPS.has(name)) problems.push({ path: `${at}.${name}`, message: `A ${options.title} has no prop "${name}". Its props are: ${[...known].join(', ') || 'none'}.` });
    }
  }
}

function checkShared(props: Record<string, unknown>, specs: readonly (PropShape & { required?: boolean })[], at: string, problems: Problem[], options: CheckProps): void {
  const id = props['id'];
  if (id !== undefined && (typeof id !== 'string' || !/^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$/.test(id))) problems.push({ path: `${at}.id`, message: 'An id is letters, digits, hyphens and underscores, at most 64.' });
  const breakpoints = props['breakpoints'];
  if (breakpoints !== undefined) {
    if (breakpoints === null || typeof breakpoints !== 'object' || Array.isArray(breakpoints)) problems.push({ path: `${at}.breakpoints`, message: 'breakpoints holds { tablet: {...}, phone: {...} }: the props that change at that width.' });
    else {
      for (const [width, changes] of Object.entries(breakpoints as Record<string, unknown>)) {
        if (width !== 'tablet' && width !== 'phone') problems.push({ path: `${at}.breakpoints.${width}`, message: `There is no screen width "${width}": the widths are tablet and phone.` });
        else if (changes === null || typeof changes !== 'object' || Array.isArray(changes)) problems.push({ path: `${at}.breakpoints.${width}`, message: `breakpoints.${width} holds the props that change at that width.` });
        else checkProps(changes as Record<string, unknown>, specs, `${at}.breakpoints.${width}`, problems, { ...options, required: false });
      }
    }
  }
  const look = props['look'];
  if (look !== undefined) {
    const problem = lookProblem(look);
    if (problem) problems.push({ path: `${at}.look`, message: problem });
  }
  const visible = props['visibleWhen'];
  if (visible !== undefined) {
    const query = visible !== null && typeof visible === 'object' && !Array.isArray(visible) ? (visible as Record<string, unknown>)['query'] : undefined;
    const devices = visible !== null && typeof visible === 'object' && !Array.isArray(visible) ? (visible as Record<string, unknown>)['devices'] : undefined;
    const queryOk = query === undefined || (query !== null && typeof query === 'object' && !Array.isArray(query) && Object.values(query).every((v) => typeof v === 'string' || v === true));
    const devicesOk = devices === undefined || (Array.isArray(devices) && devices.length > 0 && devices.every((d) => d === 'desktop' || d === 'tablet' || d === 'phone'));
    if (!queryOk || !devicesOk || (query === undefined && devices === undefined)) {
      problems.push({ path: `${at}.visibleWhen`, message: 'visibleWhen holds { query: { utm_source: "ads" } } (shown only when the address carries those parameters) and/or { devices: ["desktop", "tablet", "phone"] }.' });
    }
  }
}

export interface Checked {
  site: SiteFile;
  styles: StylesFile;
  pages: Map<string, PageFile>;
  components: Map<string, ComponentInfo>;
}

export const customName = (type: string): string | null => /^custom\/([A-Z][A-Za-z0-9]{0,63})$/.exec(type)?.[1] ?? null;

function checkTree(file: string, page: PageFile, components: ReadonlyMap<string, ComponentInfo>, tokens: ReadonlySet<string>, problems: Problem[]): void {
  let count = 0;
  const walk = (nodes: readonly SiteNode[], path: string, depth: number) => {
    nodes.forEach((node, i) => {
      const at = `${file}#${path}.${i}`;
      count++;
      if (count === MAX_COMPONENTS + 1) problems.push({ path: at, message: `A page holds at most ${MAX_COMPONENTS} components.` });
      if (count > MAX_COMPONENTS) return;
      const library = librarySpec(node.type);
      const name = customName(node.type);
      const custom = name === null ? undefined : components.get(name);
      let specs: readonly (PropShape & { required?: boolean })[];
      let title: string;
      let holds: boolean;
      if (library) {
        specs = library.props;
        title = library.title.toLowerCase();
        holds = library.children;
      } else if (custom) {
        specs = custom.editable.map((e) => ({ name: e.name, type: e.type, ...(e.choices ? { choices: e.choices } : {}) }));
        title = custom.name;
        holds = true;
      } else {
        const message =
          name !== null
            ? `There is no component "${name}" in this project: write components/${name}.jsx, or use a library component.`
            : `There is no component "${node.type}". The library components are: ${libraryTypes().join(', ')}; the project's own are placed as "custom/<Name>".`;
        problems.push({ path: `${at}.type`, message });
        return;
      }
      const props = node.props ?? {};
      const options: CheckProps = { title, required: true, strict: library !== undefined, tokens };
      checkProps(props, specs, `${at}.props`, problems, options);
      checkShared(props, specs, `${at}.props`, problems, options);
      if (node.children !== undefined && node.children.length > 0) {
        if (!holds) problems.push({ path: `${at}.children`, message: `A ${title} holds no other components.` });
        else if (depth + 1 >= MAX_DEPTH) problems.push({ path: `${at}.children`, message: `Components nest at most ${MAX_DEPTH} deep.` });
        else walk(node.children, `${path}.${i}.children`, depth + 1);
      }
    });
  };
  walk(page.body, 'body', 0);
}

function checkSeo(seo: Seo | undefined, at: string, problems: Problem[]): void {
  if (typeof seo?.canonical === 'string' && seo.canonical.trim() !== '') {
    const problem = httpsProblem(seo.canonical);
    if (problem) problems.push({ path: `${at}.canonical`, message: `The canonical address must be a full https address: ${problem}` });
  }
  if (typeof seo?.image === 'string' && seo.image.trim() !== '') {
    const problem = linkProblem(seo.image, ['https', 'http']);
    if (problem) problems.push({ path: `${at}.image`, message: problem });
  }
}

function checkCode(code: Code | undefined, at: string, problems: Problem[]): void {
  if (code?.css !== undefined && Buffer.byteLength(code.css) > MAX_CODE_BYTES) problems.push({ path: `${at}.css`, message: `Custom CSS holds at most ${MAX_CODE_BYTES / 1024} KB in each place.` });
  (code?.scripts ?? []).forEach((script, i) => {
    if (Buffer.byteLength(script.code) > MAX_CODE_BYTES) problems.push({ path: `${at}.scripts.${i}`, message: `A script holds at most ${MAX_CODE_BYTES / 1024} KB; "${script.name}" is ${Math.ceil(Buffer.byteLength(script.code) / 1024)} KB.` });
  });
}

export function redirectLoop(redirects: readonly Pick<Redirect, 'from' | 'to'>[]): Pick<Redirect, 'from' | 'to'> | null {
  const next = new Map<string, string>();
  for (const redirect of redirects) {
    next.set(redirect.from, redirect.to.split(/[?#]/)[0] ?? redirect.to);
    const seen = new Set<string>([redirect.from]);
    let at = next.get(redirect.from);
    while (at !== undefined) {
      if (seen.has(at)) return redirect;
      seen.add(at);
      at = next.get(at);
    }
  }
  return null;
}

export function checkFiles(files: Files): { checked: Checked; problems: Problem[] } {
  const problems: Problem[] = [];
  const checked: Checked = { site: EMPTY_SITE, styles: EMPTY_STYLES, pages: new Map(), components: new Map() };
  const paths = Object.keys(files);
  if (paths.length > MAX_FILES) problems.push({ path: 'files', message: `A project holds at most ${MAX_FILES} files.` });
  let bytes = 0;
  for (const path of paths) {
    bytes += Buffer.byteLength(files[path] ?? '');
    const kind = fileKind(path);
    if (kind === null) problems.push({ path, message: `A project holds only ${FILES_HELD}; "${path}" is none of them.` });
    if (kind === 'asset' && Buffer.byteLength(files[path] ?? '') > MAX_ASSET_BYTES) problems.push({ path, message: `An asset holds at most ${MAX_ASSET_BYTES / 1_000_000} MB.` });
  }
  if (bytes > MAX_PROJECT_BYTES) problems.push({ path: 'files', message: `A project's files hold at most ${MAX_PROJECT_BYTES / 1_000_000} MB in all.` });

  for (const path of paths.filter((p) => fileKind(p) === 'component')) {
    const read = readComponent(path, files[path] ?? '');
    for (const item of read.problems) problems.push(item);
    if (read.info) {
      if (checked.components.has(read.info.name)) problems.push({ path, message: `Two files define the component ${read.info.name}.` });
      checked.components.set(read.info.name, read.info);
    }
  }
  for (const info of checked.components.values()) {
    for (const name of info.imports) if (!paths.includes(`components/${name}.jsx`) && !paths.includes(`components/${name}.tsx`)) problems.push({ path: info.path, message: `It imports ./${name}, which is not a component of this project.` });
  }

  if (files[STYLE_FILE] === undefined) problems.push({ path: STYLE_FILE, message: 'A project needs its style file, styles.json.' });
  const styles = readJson(STYLE_FILE, files[STYLE_FILE], StylesFile, problems);
  if (styles) {
    checked.styles = styles;
    for (const [name, value] of Object.entries(styles.tokens)) {
      const at = `${STYLE_FILE}#tokens.${name}`;
      if (!TOKEN_NAME.test(name)) problems.push({ path: at, message: `"${name}" is not a token name: write words joined by dots, such as colour.primary or space.card.` });
      else {
        const problem = tokenValueProblem(name, value);
        if (problem) problems.push({ path: at, message: problem });
      }
    }
    if (Buffer.byteLength(styles.css) > MAX_CODE_BYTES) problems.push({ path: `${STYLE_FILE}#css`, message: `Custom CSS holds at most ${MAX_CODE_BYTES / 1024} KB.` });
    styles.fonts.forEach((font, i) => {
      const at = `${STYLE_FILE}#fonts.${i}`;
      if (!/^[A-Za-z0-9 _-]{1,64}$/.test(font.family)) problems.push({ path: `${at}.family`, message: `"${font.family}" is not a font family name: use letters, digits, spaces, hyphens and underscores.` });
      const asset = font.url.startsWith('/assets/') ? font.url.slice(1) : null;
      if (asset !== null ? !Object.hasOwn(files, asset) : !/^https:\/\/[A-Za-z0-9._~:/?#=&%+-]+$/.test(font.url)) {
        problems.push({ path: `${at}.url`, message: `The font ${font.family}'s address is a font file of this project (/assets/...) or a plain https:// address.` });
      }
    });
  }
  const tokens = new Set(Object.keys(checked.styles.tokens));

  const site = readJson(SITE_FILE, files[SITE_FILE] ?? writeJson(EMPTY_SITE), SiteFile, problems);
  if (site) {
    checked.site = site;
    if (site.pages.length === 0) problems.push({ path: `${SITE_FILE}#pages`, message: 'A project keeps at least one page.' });
    if (site.pages.length > MAX_PAGES) problems.push({ path: `${SITE_FILE}#pages`, message: `A project holds at most ${MAX_PAGES} pages.` });
    const ids = new Set<string>();
    const addresses = new Map<string, string>();
    site.pages.forEach((entry, i) => {
      const at = `${SITE_FILE}#pages.${i}`;
      if (ids.has(entry.id)) problems.push({ path: `${at}.id`, message: `Two pages have the id "${entry.id}".` });
      ids.add(entry.id);
      if (!SITE_PATH.test(entry.path)) problems.push({ path: `${at}.path`, message: `"${entry.path}" is not an address: start with / and use lower-case words joined by slashes, such as /services/plumbing.` });
      else if (addresses.has(entry.path)) problems.push({ path: `${at}.path`, message: `The address ${entry.path} is already used on this domain, by the page "${addresses.get(entry.path) ?? ''}".` });
      else addresses.set(entry.path, entry.name);
      if (files[pagePath(entry.id)] === undefined) problems.push({ path: `${at}.id`, message: `The page "${entry.name}" has no file ${pagePath(entry.id)}.` });
    });
    for (const path of paths.filter((p) => fileKind(p) === 'page')) {
      const id = pageIdOf(path) ?? '';
      if (!ids.has(id)) problems.push({ path, message: `${path} is not one of the project's pages: add it with sites.pages.create.` });
    }
    if (site.notFound !== null && !ids.has(site.notFound)) problems.push({ path: `${SITE_FILE}#notFound`, message: 'The not-found page is not one of this project\'s pages.' });
    const froms = new Set<string>();
    site.redirects.forEach((redirect, i) => {
      const at = `${SITE_FILE}#redirects.${i}`;
      if (!SITE_PATH.test(redirect.from)) problems.push({ path: `${at}.from`, message: `"${redirect.from}" is not an address on this site, such as /old-pricing.` });
      else if (addresses.has(redirect.from)) problems.push({ path: `${at}.from`, message: `The page "${addresses.get(redirect.from) ?? ''}" is at ${redirect.from}, so it cannot also redirect.` });
      if (froms.has(redirect.from)) problems.push({ path: `${at}.from`, message: `Two redirects start at ${redirect.from}.` });
      froms.add(redirect.from);
      const to = redirect.to.startsWith('#') ? 'A redirect goes to an address, not a place on a page.' : linkProblem(redirect.to, ['http', 'https']);
      if (to !== null) problems.push({ path: `${at}.to`, message: to });
    });
    const loop = redirectLoop(site.redirects);
    if (loop) problems.push({ path: `${SITE_FILE}#redirects`, message: `The redirect from ${loop.from} to ${loop.to} makes a loop: following the redirects from ${loop.from} comes back to it.` });
    checkCode(site.code, `${SITE_FILE}#code`, problems);
    for (const problem of robotsProblems(site.seo.robots ?? '')) problems.push({ path: `${SITE_FILE}#seo.robots`, message: problem });
    const languages = new Set([site.languages.default, ...site.languages.others]);
    for (const path of paths.filter((p) => fileKind(p) === 'content')) {
      const [, language = '', id = ''] = CONTENT_FILE.exec(path) ?? [];
      if (!languages.has(language)) problems.push({ path, message: `${language} is not one of the project's languages; add it with sites.languages.add.` });
      if (!ids.has(id)) problems.push({ path, message: `${path} is for a page this project does not have.` });
      const content = readJson(path, files[path], ContentFile, problems);
      if (content) checkSeo(content.seo, `${path}#seo`, problems);
    }
  }

  for (const path of paths.filter((p) => fileKind(p) === 'page')) {
    const text = files[path] ?? '';
    if (Buffer.byteLength(text) > MAX_PAGE_BYTES) {
      problems.push({ path, message: `A page file holds at most ${MAX_PAGE_BYTES / 1_000_000} MB.` });
      continue;
    }
    const page = readJson(path, text, PageFile, problems);
    if (!page) continue;
    checked.pages.set(pageIdOf(path) ?? '', page);
    checkSeo(page.seo, `${path}#seo`, problems);
    checkCode(page.code, `${path}#code`, problems);
    checkTree(path, page, checked.components, tokens, problems);
  }
  return { checked, problems };
}

export function componentTypes(page: PageFile): Set<string> {
  const types = new Set<string>();
  const walk = (nodes: readonly SiteNode[]) => {
    for (const node of nodes) {
      types.add(node.type);
      if (node.children) walk(node.children);
    }
  };
  walk(page.body);
  return types;
}
