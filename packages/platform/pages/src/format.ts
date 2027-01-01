// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import * as z from 'zod';
import { fillablesIn, proseProblem } from './prose.ts';

export const FORMAT_VERSION = 1;
export const SUPPORTED_VERSIONS: readonly number[] = [1];

export const KINDS = ['web', 'email', 'print'] as const;
export const Kind = z.enum(KINDS);
export type Kind = z.infer<typeof Kind>;

export const SET_NAMES: Readonly<Record<Kind, string>> = { web: 'web', email: 'email-safe', print: 'print-safe' };

export interface Component {
  type: string;
  props?: Record<string, unknown> | undefined;
  children?: Component[] | undefined;
}

export const Component: z.ZodType<Component> = z.lazy(() =>
  z.object({ type: z.string().min(1), props: z.record(z.string(), z.unknown()).optional(), children: z.array(Component).optional() }),
);

export const Document = z.object({ format: z.number().int(), kind: Kind, body: z.array(Component) });
export type Document = z.infer<typeof Document>;

export const TOKENS = ['colour.primary', 'colour.accent', 'colour.background', 'colour.text', 'font.body', 'font.heading', 'logo'] as const;
export type TokenName = (typeof TOKENS)[number];

export type PropType = 'text' | 'rich-text' | 'url' | 'colour' | 'number' | 'boolean' | 'choice' | 'image' | 'merge-path' | 'html' | 'list' | 'font' | 'prose';

export interface PropSpec {
  name: string;
  type: PropType;
  required: boolean;
  token: TokenName | null;
  choices?: readonly string[];
  fields?: readonly ListField[];
}

export interface ListField {
  name: string;
  type: 'text' | 'url' | 'image';
}

const LIST_ITEMS = 50;
const LIST_TEXT = 5_000;

export interface ComponentSpec {
  type: string;
  title: string;
  props: readonly PropSpec[];
  children: boolean;
  topOnly?: true;
}

const p = (name: string, type: PropType, required = false, token: TokenName | null = null, choices?: readonly string[]): PropSpec =>
  choices === undefined ? { name, type, required, token } : { name, type, required, token, choices };

const ALIGN = ['left', 'center', 'right'] as const;

export const SECTION_ROLES = ['header', 'main', 'footer', 'aside'] as const;
const SECTION: ComponentSpec = { type: 'section', title: 'Section', props: [p('background', 'colour', false, 'colour.background'), p('padding', 'number'), p('role', 'choice', false, null, SECTION_ROLES)], children: true };
const COLUMNS: ComponentSpec = { type: 'columns', title: 'Columns', props: [p('gap', 'number')], children: true };
const COLUMN: ComponentSpec = { type: 'column', title: 'Column', props: [p('width', 'number')], children: true };
const HEADING: ComponentSpec = {
  type: 'heading',
  title: 'Heading',
  props: [p('text', 'text', true), p('level', 'number'), p('colour', 'colour', false, 'colour.text'), p('font', 'font', false, 'font.heading'), p('align', 'choice', false, null, ALIGN)],
  children: false,
};
const TEXT: ComponentSpec = {
  type: 'text',
  title: 'Text',
  props: [p('text', 'rich-text', true), p('colour', 'colour', false, 'colour.text'), p('font', 'font', false, 'font.body'), p('align', 'choice', false, null, ALIGN)],
  children: false,
};
const IMAGE: ComponentSpec = { type: 'image', title: 'Image', props: [p('src', 'image', true), p('alt', 'text'), p('width', 'number'), p('href', 'url')], children: false };
const BUTTON: ComponentSpec = {
  type: 'button',
  title: 'Button',
  props: [p('text', 'text', true), p('href', 'url', true), p('background', 'colour', false, 'colour.primary'), p('colour', 'colour'), p('align', 'choice', false, null, ALIGN)],
  children: false,
};
const DIVIDER: ComponentSpec = { type: 'divider', title: 'Divider', props: [p('colour', 'colour', false, 'colour.accent')], children: false };
const SPACER: ComponentSpec = { type: 'spacer', title: 'Spacer', props: [p('height', 'number')], children: false };
const HTML: ComponentSpec = { type: 'html', title: 'Custom HTML', props: [p('html', 'html', true)], children: false };

export const EMAIL_SHOW = ['desktop', 'phone'] as const;
const SHOW = p('show', 'choice', false, null, EMAIL_SHOW);
const MARKS = p('marks', 'boolean');
const emailBlock = (spec: ComponentSpec, padding = true): ComponentSpec => ({ ...spec, props: [...spec.props, ...(padding ? [p('padding', 'number')] : []), ...(spec.props.some((x) => x.name === 'show') ? [] : [SHOW])] });

const LOGO: ComponentSpec = { type: 'logo', title: 'Logo', props: [p('src', 'image'), p('alt', 'text'), p('width', 'number'), p('href', 'url'), p('align', 'choice', false, null, ALIGN)], children: false };
const VIDEO: ComponentSpec = { type: 'video-link', title: 'Video', props: [p('href', 'url', true), p('src', 'image', true), p('alt', 'text'), p('label', 'text'), p('width', 'number'), p('background', 'colour', false, 'colour.primary')], children: false };
const PRODUCTS: ComponentSpec = {
  type: 'products',
  title: 'Products',
  props: [
    { ...p('items', 'list', true), fields: [{ name: 'name', type: 'text' }, { name: 'description', type: 'text' }, { name: 'price', type: 'text' }, { name: 'src', type: 'image' }, { name: 'href', type: 'url' }] },
    p('columns', 'choice', false, null, ['2', '3', '1']),
    p('button', 'text'),
    p('background', 'colour', false, 'colour.primary'),
    p('colour', 'colour', false, 'colour.text'),
    p('align', 'choice', false, null, ALIGN),
  ],
  children: false,
};
const REVIEW: ComponentSpec = {
  type: 'review',
  title: 'Review link',
  props: [p('text', 'text'), p('button', 'text'), p('href', 'url', true), p('stars', 'boolean'), p('background', 'colour', false, 'colour.primary'), p('colour', 'colour', false, 'colour.text'), p('align', 'choice', false, null, ALIGN)],
  children: false,
};
const FAQ: ComponentSpec = { type: 'faq', title: 'Questions and answers', props: [{ ...p('items', 'list', true), fields: [{ name: 'question', type: 'text' }, { name: 'answer', type: 'text' }] }, p('colour', 'colour', false, 'colour.text')], children: false };

export const COMPONENT_SETS: Readonly<Record<Kind, readonly ComponentSpec[]>> = {
  web: [SECTION, { type: 'container', title: 'Container', props: [p('width', 'number')], children: true }, COLUMNS, COLUMN, HEADING, TEXT, IMAGE, BUTTON, DIVIDER, SPACER, HTML],
  email: [
    emailBlock(SECTION, false),
    COLUMNS,
    COLUMN,
    emailBlock(HEADING),
    emailBlock({ ...TEXT, props: [...TEXT.props, MARKS] }),
    emailBlock(IMAGE),
    emailBlock(BUTTON),
    emailBlock(DIVIDER),
    emailBlock(SPACER, false),
    emailBlock({ type: 'social', title: 'Social links', props: [p('links', 'list')], children: false }),
    emailBlock({ type: 'footer', title: 'Footer', props: [p('text', 'rich-text'), MARKS], children: false }),
    emailBlock(HTML),
    emailBlock(LOGO),
    emailBlock(VIDEO),
    emailBlock(PRODUCTS),
    emailBlock(REVIEW),
    emailBlock(FAQ),
  ],
  print: [
    { type: 'page-header', title: 'Page header', props: [], children: true, topOnly: true },
    { type: 'page-footer', title: 'Page footer', props: [], children: true, topOnly: true },
    { type: 'page-break', title: 'Page break', props: [], children: false },
    { type: 'page-number', title: 'Page number', props: [], children: false },
    SECTION,
    COLUMNS,
    COLUMN,
    HEADING,
    TEXT,
    { ...IMAGE, props: [p('src', 'image', true), p('alt', 'text'), p('width', 'number')] },
    DIVIDER,
    SPACER,
    { type: 'line-items', title: 'Line items', props: [p('source', 'text')], children: false },
    { type: 'totals', title: 'Totals', props: [p('source', 'text')], children: false },
    { type: 'field', title: 'Record field', props: [p('path', 'merge-path', true), p('label', 'text')], children: false },
    { type: 'signature', title: 'Signature', props: [p('signer', 'text')], children: false },
    { type: 'initials', title: 'Initials', props: [p('signer', 'text')], children: false },
    { type: 'signed-date', title: 'Date signed', props: [p('signer', 'text')], children: false },
    { type: 'prose', title: 'Document', props: [p('doc', 'prose', true)], children: false },
  ],
};

export function componentSpec(kind: Kind, type: string): ComponentSpec | undefined {
  return COMPONENT_SETS[kind].find((one) => one.type === type);
}

export const MAX_DEPTH = 24;
export const MAX_COMPONENTS = 5_000;

export interface Problem {
  path: string;
  message: string;
}

const HEX = /^#(?:[0-9a-f]{3}|[0-9a-f]{6})$/i;
const FONT_FAMILY = /^[A-Za-z0-9][A-Za-z0-9 ,'-]{0,199}$/;

export const STYLE_TYPES: ReadonlySet<PropType> = new Set(['colour', 'font', 'number', 'choice', 'boolean']);

export function styleSafe(spec: Pick<PropSpec, 'type' | 'choices'>, value: unknown): boolean {
  switch (spec.type) {
    case 'colour':
      return typeof value === 'string' && HEX.test(value.trim());
    case 'font':
      return typeof value === 'string' && FONT_FAMILY.test(value.trim());
    case 'number':
      return typeof value === 'number' && Number.isFinite(value) && value >= 0 && value <= 10_000;
    case 'choice':
      return typeof value === 'string' && (spec.choices ?? []).includes(value);
    case 'boolean':
      return typeof value === 'boolean';
    default:
      return true;
  }
}
const MERGE = /\{\{[^{}]+\}\}/;

export function tokenRef(value: unknown): string | null {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) return null;
  const token = (value as Record<string, unknown>)['token'];
  return typeof token === 'string' ? token : null;
}

function isBlank(value: unknown): boolean {
  return value === undefined || value === null || (typeof value === 'string' && value.trim() === '');
}

function urlProblem(value: string, schemes: readonly string[]): string | null {
  if (MERGE.test(value)) return null;
  let url: URL;
  try {
    url = new URL(value.trim());
  } catch {
    return `"${value}" is not a full address: write it starting with ${schemes.map((s) => `${s}:`).join(' or ')}.`;
  }
  const scheme = url.protocol.slice(0, -1);
  if (!schemes.includes(scheme)) return `"${value}" uses ${scheme}:, which is not allowed here: use ${schemes.map((s) => `${s}:`).join(' or ')}.`;
  return null;
}

export interface PropRules {
  tokens?: readonly string[];
  siteLinks?: boolean;
  htmlBytes?: number;
}

function siteLinkProblem(value: string): string | null | undefined {
  const trimmed = value.trim();
  if (trimmed.startsWith('#')) return /^#[A-Za-z0-9_:-]{1,64}$/.test(trimmed) ? null : `"${value}" is not a place on the page: write # and a name, such as #form.`;
  if (trimmed.startsWith('/')) {
    const path = trimmed.split(/[?#]/)[0] ?? '';
    return /^\/(?:[a-z0-9][a-z0-9._~-]*(?:\/[a-z0-9][a-z0-9._~-]*)*)?$/.test(path) ? null : `"${value}" is not an address on this site: use lower-case words joined by slashes, such as /pricing.`;
  }
  return undefined;
}

export function propProblem(spec: Pick<PropSpec, 'name' | 'type' | 'choices' | 'fields'>, value: unknown, kind: Kind, rules: PropRules = {}): string | null {
  const token = tokenRef(value);
  if (token !== null) {
    const known = [...TOKENS, ...(rules.tokens ?? [])];
    if (!known.includes(token)) return `There is no design token "${token}". The tokens are: ${[...new Set(known)].join(', ')}.`;
    return null;
  }
  switch (spec.type) {
    case 'text':
    case 'rich-text':
    case 'merge-path':
      return typeof value === 'string' ? null : `${spec.name} must be text.`;
    case 'html':
      if (typeof value !== 'string') return `${spec.name} must be text.`;
      if (rules.htmlBytes !== undefined && Buffer.byteLength(value) > rules.htmlBytes) {
        return `A custom HTML block holds at most ${Math.round(rules.htmlBytes / 1024)} KB; this one is ${Math.ceil(Buffer.byteLength(value) / 1024)} KB.`;
      }
      return null;
    case 'font':
      return styleSafe(spec, value) ? null : `${spec.name} must be a list of font names, such as "Georgia, serif".`;
    case 'url': {
      if (typeof value !== 'string') return `${spec.name} must be a link.`;
      const onSite = rules.siteLinks && !MERGE.test(value) ? siteLinkProblem(value) : undefined;
      return onSite !== undefined ? onSite : urlProblem(value, ['http', 'https', 'mailto', 'tel']);
    }
    case 'image':
      if (typeof value !== 'string') return `${spec.name} must be an image's address.`;
      if (value.trim().toLowerCase().startsWith('data:')) return /^data:image\/(png|jpeg|gif|webp);base64,/i.test(value.trim()) ? null : 'An image given in the document must be a PNG, JPEG, GIF or WebP in base64.';
      if (rules.siteLinks && !MERGE.test(value)) {
        const trimmed = value.trim();
        if (trimmed.startsWith('assets/')) return `"${value}" is a file of this site: write it from the site's root, /${trimmed}.`;
        if (trimmed.startsWith('/assets/')) return /^\/assets\/[^\s"'<>\\?#]+$/.test(trimmed) ? null : `"${value}" is not a file's address on this site: write /assets/ and the file's path.`;
      }
      return urlProblem(value, kind === 'email' ? ['https', 'http'] : ['https', 'http']);
    case 'colour':
      return typeof value === 'string' && HEX.test(value.trim()) ? null : `${spec.name} must be a colour such as #0a7f3f, or a design token.`;
    case 'number':
      return typeof value === 'number' && Number.isFinite(value) && value >= 0 && value <= 10_000 ? null : `${spec.name} must be a number from 0 to 10000.`;
    case 'boolean':
      return typeof value === 'boolean' ? null : `${spec.name} must be true or false.`;
    case 'choice':
      return typeof value === 'string' && (spec.choices ?? []).includes(value) ? null : `${spec.name} must be one of: ${(spec.choices ?? []).join(', ')}.`;
    case 'prose':
      return proseProblem(value);
    case 'list': {
      if (!Array.isArray(value)) return `${spec.name} must be a list.`;
      if (spec.fields === undefined) return null;
      if (value.length > LIST_ITEMS) return `${spec.name} holds at most ${LIST_ITEMS} items.`;
      const fields = new Map(spec.fields.map((f) => [f.name, f.type] as const));
      for (const [i, item] of value.entries()) {
        if (item === null || typeof item !== 'object' || Array.isArray(item)) return `${spec.name}'s item ${i + 1} must be an object of ${[...fields.keys()].join(', ')}.`;
        for (const [name, field] of Object.entries(item as Record<string, unknown>)) {
          const type = fields.get(name);
          if (type === undefined) return `${spec.name}'s items have no field "${name}": they take ${[...fields.keys()].join(', ')}.`;
          if (field === null || field === undefined || field === '') continue;
          if (typeof field !== 'string') return `${spec.name}'s item ${i + 1} ${name} must be text.`;
          if (field.length > LIST_TEXT) return `${spec.name}'s item ${i + 1} ${name} holds at most ${LIST_TEXT} characters.`;
          const problem = type === 'text' ? null : propProblem({ name: `${spec.name}'s item ${i + 1} ${name}`, type }, field, kind, rules);
          if (problem !== null) return problem;
        }
      }
      return null;
    }
  }
}

function otherSetOf(kind: Kind, type: string): Kind | null {
  for (const other of KINDS) if (other !== kind && componentSpec(other, type)) return other;
  return null;
}

export function checkDocument(document: Document, base: string, expected?: Kind): Problem[] {
  const problems: Problem[] = [];
  if (!SUPPORTED_VERSIONS.includes(document.format)) {
    problems.push({ path: `${base}.format`, message: `There is no page format version ${document.format}. The versions there are: ${SUPPORTED_VERSIONS.join(', ')}.` });
  }
  if (expected !== undefined && document.kind !== expected) {
    problems.push({ path: `${base}.kind`, message: `This is a ${expected} project, so its pages are ${expected} documents, not ${document.kind}.` });
  }
  const kind = expected ?? document.kind;
  let count = 0;
  const walk = (components: readonly Component[], path: string, depth: number) => {
    components.forEach((component, i) => {
      const at = `${path}.${i}`;
      count++;
      if (count === MAX_COMPONENTS + 1) problems.push({ path: at, message: `A document holds at most ${MAX_COMPONENTS} components.` });
      if (count > MAX_COMPONENTS) return;
      const spec = componentSpec(kind, component.type);
      if (!spec) {
        const other = otherSetOf(kind, component.type);
        const message =
          other === null
            ? `No component set has a "${component.type}". The ${SET_NAMES[kind]} components are: ${COMPONENT_SETS[kind].map((c) => c.type).join(', ')}.`
            : `A "${component.type}" is not ${SET_NAMES[kind]}: it belongs to the ${SET_NAMES[other]} set, for ${other} documents.`;
        problems.push({ path: `${at}.type`, message });
        return;
      }
      if (spec.topOnly && depth > 0) problems.push({ path: `${at}.type`, message: `A ${spec.title.toLowerCase()} sits at the top of the document, not inside another component.` });
      const props = component.props ?? {};
      for (const prop of spec.props) {
        const value = props[prop.name];
        if (isBlank(value)) {
          if (prop.required) problems.push({ path: `${at}.props.${prop.name}`, message: `A ${spec.title.toLowerCase()} needs ${prop.name === 'href' ? 'a link' : `its ${prop.name}`}.` });
          continue;
        }
        const problem = propProblem(prop, value, kind);
        if (problem !== null) problems.push({ path: `${at}.props.${prop.name}`, message: problem });
      }
      if (component.children !== undefined && component.children.length > 0) {
        if (!spec.children) problems.push({ path: `${at}.children`, message: `A ${spec.title.toLowerCase()} holds no other components.` });
        else if (depth + 1 >= MAX_DEPTH) problems.push({ path: `${at}.children`, message: `Components nest at most ${MAX_DEPTH} deep.` });
        else walk(component.children, `${at}.children`, depth + 1);
      }
    });
  };
  walk(document.body, `${base}.body`, 0);
  if (kind === 'print') {
    const all: { c: Component; top: boolean; inPart: boolean }[] = [];
    const collect = (list: readonly Component[], top: boolean, inPart: boolean) => {
      for (const c of list) {
        all.push({ c, top, inPart });
        collect(c.children ?? [], false, inPart || c.type === 'page-header' || c.type === 'page-footer');
      }
    };
    collect(document.body, true, false);
    if (all.some((x) => x.c.type === 'prose')) {
      const proses = all.filter((x) => x.c.type === 'prose');
      if (proses.length > 1 || !proses[0]?.top) problems.push({ path: `${base}.body`, message: 'A written document has one prose component, at the top of its body: put everything in it.' });
      const others = document.body.filter((c) => c.type !== 'prose' && c.type !== 'page-header' && c.type !== 'page-footer');
      if (others.length > 0) problems.push({ path: `${base}.body`, message: `A written document holds its page header and footer beside its prose component, and nothing else: move the ${others.map((c) => c.type).join(', ')} into the prose.` });
      const SIGNED = new Set(['signature', 'initials', 'signed-date', 'line-items', 'totals', 'field']);
      const inParts = all.filter((x) => x.inPart && SIGNED.has(x.c.type));
      if (inParts.length > 0) problems.push({ path: `${base}.body`, message: `A written document's page header and footer hold no ${[...new Set(inParts.map((x) => x.c.type))].join(', ')}: put them in the prose.` });
    }
  }
  if (kind === 'print') {
    const seen = new Set<string>();
    for (const f of fillablesIn(document.body)) {
      if (seen.has(f.id)) problems.push({ path: `${base}.body`, message: `Two fields share the id "${f.id}"; each field needs its own.` });
      seen.add(f.id);
    }
  }
  return problems;
}

