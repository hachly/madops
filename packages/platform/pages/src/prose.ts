// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export const FILL_KINDS = ['signature', 'initials', 'date', 'text', 'checkbox', 'dropdown'] as const;
export type FillKind = (typeof FILL_KINDS)[number];

export interface Fillable {
  id: string;
  kind: FillKind;
  role: string;
  required: boolean;
  label: string;
  options: string[];
}

export interface ProseNode {
  type: string;
  attrs?: Record<string, unknown>;
  content?: ProseNode[];
  text?: string;
  marks?: { type: string; attrs?: Record<string, unknown> }[];
}

const BLOCKS = new Set(['paragraph', 'heading', 'bulletList', 'orderedList', 'blockquote', 'table', 'image', 'horizontalRule', 'pageBreak', 'lineItems', 'totals']);
const INLINE = new Set(['text', 'hardBreak', 'fillable']);
const MARKS = new Set(['bold', 'italic', 'underline', 'strike', 'link']);
const ALIGN = new Set(['left', 'center', 'right', 'justify']);
const HOLDS: Readonly<Record<string, ReadonlySet<string>>> = {
  doc: BLOCKS,
  paragraph: INLINE,
  heading: INLINE,
  bulletList: new Set(['listItem']),
  orderedList: new Set(['listItem']),
  listItem: new Set(['paragraph', 'heading', 'bulletList', 'orderedList']),
  blockquote: new Set(['paragraph', 'heading', 'bulletList', 'orderedList']),
  table: new Set(['tableRow']),
  tableRow: new Set(['tableCell', 'tableHeader']),
  tableCell: new Set(['paragraph', 'heading', 'bulletList', 'orderedList', 'image']),
  tableHeader: new Set(['paragraph', 'heading', 'bulletList', 'orderedList', 'image']),
};
const FIELD_ID = /^[A-Za-z0-9_-]{1,64}$/;
const NODE_KEYS = new Set(['type', 'attrs', 'content', 'text', 'marks']);
const textOf = (value: unknown): string => (typeof value === 'string' ? value : '');
const LINK = /^(https?:\/\/|mailto:|tel:)[^\s<>"]+$/i;
const DATA_IMAGE = /^data:image\/(png|jpeg|gif|webp);base64,/i;

export const PROSE_LIMITS = { nodes: 20_000, text: 400_000, fields: 300, depth: 16 } as const;

export function proseProblem(value: unknown): string | null {
  if (value === null || typeof value !== 'object' || Array.isArray(value) || (value as ProseNode).type !== 'doc') return 'The document must be a tree whose top node is { "type": "doc" }.';
  let nodes = 0;
  let text = 0;
  const ids = new Set<string>();
  const walk = (node: unknown, parent: string, depth: number, at: string): string | null => {
    if (node === null || typeof node !== 'object' || Array.isArray(node)) return `${at} must be a node object.`;
    const n = node as ProseNode;
    if (++nodes > PROSE_LIMITS.nodes) return `A document holds at most ${PROSE_LIMITS.nodes} nodes.`;
    if (depth > PROSE_LIMITS.depth) return `A document nests at most ${PROSE_LIMITS.depth} deep.`;
    for (const key of Object.keys(n)) if (!NODE_KEYS.has(key)) return `${at}: a node holds only type, attrs, content, text and marks; "${key}" is not one.`;
    const allowed = HOLDS[parent];
    if (typeof n.type !== 'string' || !allowed?.has(n.type)) return `${at}: a ${parent} cannot hold "${String(n.type)}". It holds: ${[...(allowed ?? [])].join(', ')}.`;
    const attrs = n.attrs ?? {};
    if (typeof attrs !== 'object' || attrs === null || Array.isArray(attrs)) return `${at}.attrs must be an object.`;
    for (const [key, v] of Object.entries(attrs)) {
      const plain = (x: unknown) => x === null || typeof x === 'string' || typeof x === 'number' || typeof x === 'boolean';
      if (!(plain(v) || (Array.isArray(v) && v.every(plain)))) return `${at}.attrs.${key} must be text, a number, true or false, or a list of them.`;
    }
    const align = attrs['textAlign'];
    if (align !== undefined && align !== null && !(typeof align === 'string' && ALIGN.has(align))) return `${at}: textAlign is left, center, right or justify.`;
    switch (n.type) {
      case 'text': {
        if (typeof n.text !== 'string' || n.text === '') return `${at}: a text node needs its text.`;
        text += n.text.length;
        if (text > PROSE_LIMITS.text) return `A document holds at most ${PROSE_LIMITS.text} characters.`;
        for (const mark of n.marks ?? []) {
          if (mark === null || typeof mark !== 'object' || !MARKS.has(mark.type)) return `${at}: marks are ${[...MARKS].join(', ')}.`;
          if (mark.type === 'link' && !LINK.test(textOf(mark.attrs?.['href']))) return `${at}: a link starts with https://, http://, mailto: or tel:.`;
        }
        return null;
      }
      case 'heading': {
        const level = attrs['level'];
        if (level !== 1 && level !== 2 && level !== 3) return `${at}: a heading's level is 1, 2 or 3.`;
        break;
      }
      case 'image': {
        const src = attrs['src'];
        if (typeof src !== 'string' || !(DATA_IMAGE.test(src) || /^https:\/\/[^\s<>"]+$/i.test(src))) return `${at}: an image is a media library address (https://) or a PNG, JPEG, GIF or WebP in base64.`;
        const width = attrs['width'];
        if (width !== undefined && width !== null && !(typeof width === 'number' && width > 0 && width <= 2000)) return `${at}: an image's width is a number of points up to 2000.`;
        if (attrs['alt'] !== undefined && attrs['alt'] !== null && (typeof attrs['alt'] !== 'string' || attrs['alt'].length > 500)) return `${at}: alt is text of at most 500 characters.`;
        return null;
      }
      case 'tableCell':
      case 'tableHeader':
        for (const span of ['colspan', 'rowspan']) {
          const v = attrs[span];
          if (v !== undefined && v !== null && !(Number.isInteger(v) && (v as number) >= 1 && (v as number) <= 20)) return `${at}: ${span} is a whole number from 1 to 20.`;
        }
        break;
      case 'orderedList': {
        const start = attrs['start'];
        if (start !== undefined && start !== null && !(Number.isInteger(start) && (start as number) >= 0 && (start as number) <= 100_000)) return `${at}: a list starts at a whole number.`;
        break;
      }
      case 'fillable': {
        const problem = fillableProblem(attrs, at);
        if (problem !== null) return problem;
        const id = String(attrs['id']);
        if (ids.has(id)) return `${at}: two fields share the id "${id}"; each field needs its own.`;
        ids.add(id);
        if (ids.size > PROSE_LIMITS.fields) return `A document holds at most ${PROSE_LIMITS.fields} fields.`;
        return null;
      }
      default:
        break;
    }
    if (n.content === undefined) return null;
    if (!Array.isArray(n.content)) return `${at}.content must be a list.`;
    if (!HOLDS[n.type]) return `${at}: a ${n.type} holds nothing.`;
    for (const [i, child] of n.content.entries()) {
      const problem = walk(child, n.type, depth + 1, `${at}.content.${i}`);
      if (problem !== null) return problem;
    }
    return null;
  };
  const doc = value as ProseNode;
  if (!Array.isArray(doc.content)) return 'The document needs its content: a list of blocks.';
  for (const [i, child] of doc.content.entries()) {
    const problem = walk(child, 'doc', 1, `content.${i}`);
    if (problem !== null) return problem;
  }
  return null;
}

function fillableProblem(attrs: Record<string, unknown>, at: string): string | null {
  if (typeof attrs['id'] !== 'string' || !FIELD_ID.test(attrs['id']) || attrs['id'] === '__proto__') return `${at}: a field's id is 1 to 64 letters, digits, - or _.`;
  if (!(FILL_KINDS as readonly unknown[]).includes(attrs['kind'])) return `${at}: a field's kind is one of ${FILL_KINDS.join(', ')}.`;
  const role = attrs['role'];
  if (typeof role !== 'string' || role.trim() === '' || role.length > 60) return `${at}: a field names the role that fills it ("Client"), at most 60 characters.`;
  if (attrs['required'] !== undefined && typeof attrs['required'] !== 'boolean') return `${at}: required is true or false.`;
  if (attrs['label'] !== undefined && attrs['label'] !== null && (typeof attrs['label'] !== 'string' || attrs['label'].length > 200)) return `${at}: a field's label is at most 200 characters.`;
  const options = attrs['options'];
  if (attrs['kind'] === 'dropdown') {
    if (!Array.isArray(options) || options.length === 0 || options.length > 50) return `${at}: a dropdown has 1 to 50 options.`;
    const seen = new Set<string>();
    for (const o of options) {
      if (typeof o !== 'string' || o.trim() === '' || o.length > 200) return `${at}: each option is text of at most 200 characters.`;
      if (seen.has(o)) return `${at}: the option "${o}" is there twice.`;
      seen.add(o);
    }
  } else if (options !== undefined && options !== null && !(Array.isArray(options) && options.length === 0)) return `${at}: only a dropdown has options.`;
  return null;
}

export function fillablesIn(value: unknown): Fillable[] {
  const out: Fillable[] = [];
  const walk = (node: unknown) => {
    if (Array.isArray(node)) {
      node.forEach(walk);
      return;
    }
    if (node === null || typeof node !== 'object') return;
    const n = node as ProseNode & { body?: unknown; children?: unknown; props?: { doc?: unknown } };
    if (n.type === 'fillable' && n.attrs) {
      const a = n.attrs;
      out.push({
        id: String(a['id']),
        kind: a['kind'] as FillKind,
        role: String(a['role']).trim(),
        required: a['required'] !== false,
        label: typeof a['label'] === 'string' ? a['label'] : '',
        options: Array.isArray(a['options']) ? a['options'].filter((o): o is string => typeof o === 'string') : [],
      });
      return;
    }
    walk(n.content);
    walk(n.body);
    walk(n.children);
    if (n.type === 'prose') walk(n.props?.doc);
  };
  walk(value);
  return out;
}

export function mapProseText(value: unknown, fill: (text: string) => string): unknown {
  const walk = (node: ProseNode): ProseNode => {
    if (node.type === 'text' && typeof node.text === 'string') return { ...node, text: fill(node.text) };
    return Array.isArray(node.content) ? { ...node, content: node.content.map(walk) } : node;
  };
  return value !== null && typeof value === 'object' ? walk(value as ProseNode) : value;
}

