// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { layoutEmail, type EmailBlock, type EmailBrand } from './email-layout.ts';
import { escapeHtml } from './html.ts';
import { bracedIn } from './merge-fields.ts';
import { own } from './own.ts';

export const SYSTEM_EMAIL_KINDS = ['invitation', 'password-reset', 'sign-in-paused'] as const;
export type SystemEmailKind = (typeof SYSTEM_EMAIL_KINDS)[number];

export interface SystemEmailText {
  subject: string;
  body: string;
}

export interface SystemEmailOverride {
  subject?: string;
  body?: string;
}

export type SystemEmailOverrides = Partial<Record<SystemEmailKind, SystemEmailOverride>>;

export const SYSTEM_EMAIL_LINK = 'link';

export const SYSTEM_EMAIL_FIELDS: Readonly<Record<SystemEmailKind, readonly string[]>> = {
  invitation: ['brand.name', 'inviter.name', 'sub_account.name', 'place.name', 'role.name', 'user.email', SYSTEM_EMAIL_LINK],
  'password-reset': ['brand.name', 'user.name', 'user.email', SYSTEM_EMAIL_LINK],
  'sign-in-paused': ['brand.name', 'user.name', 'user.email', 'minutes', SYSTEM_EMAIL_LINK],
};

export const SYSTEM_EMAIL_FIELD_MEANINGS: Readonly<Record<string, string>> = {
  'brand.name': "The Brand's name.",
  'inviter.name': "Who invited them, or the Brand's name when no person did.",
  'sub_account.name': "The Sub-account they are invited to, or the Brand's name for your own team.",
  'place.name': 'Where they will work: "Sub-account on Brand", or the Brand\'s name for your own team.',
  'role.name': 'The Role they are given.',
  'user.name': "The User's name.",
  'user.email': 'The email it is sent to.',
  minutes: 'How many minutes sign-in is paused for.',
  [SYSTEM_EMAIL_LINK]: 'The link that does what the email is for. It must be in the body.',
};

export const SYSTEM_EMAIL_PURPOSES: Readonly<Record<SystemEmailKind, string>> = {
  invitation: 'Sent when someone is invited to your team or a Sub-account',
  'password-reset': 'Sent when someone asks to reset their password',
  'sign-in-paused': 'Sent when sign-in is paused after many wrong passwords',
};

export const SYSTEM_EMAIL_ACTIONS: Readonly<Record<SystemEmailKind, string>> = {
  invitation: 'Accept the invitation',
  'password-reset': 'Choose a new password',
  'sign-in-paused': 'Choose a new password',
};

export const SYSTEM_EMAIL_DEFAULTS: Readonly<Record<SystemEmailKind, SystemEmailText>> = {
  invitation: {
    subject: '{{inviter.name}} invited you to {{sub_account.name}}',
    body: '{{inviter.name}} invited you to {{place.name}}. Accept within 7 days.\n{{link}}',
  },
  'password-reset': {
    subject: 'Reset your {{brand.name}} password',
    body: 'Choose a new password within an hour.\n{{link}}\nIf you did not ask for this, ignore this email.',
  },
  'sign-in-paused': {
    subject: 'Sign-in to {{brand.name}} is paused',
    body: 'After many wrong passwords, sign-in is paused for {{minutes}} minutes. If it was not you, choose a new password within an hour.\n{{link}}',
  },
};

export const SYSTEM_EMAIL_SUBJECT_MAX = 200;
export const SYSTEM_EMAIL_BODY_MAX = 5_000;

type Piece = { text: string } | { field: string };

function piecesOf(template: string): Piece[] {
  const pieces: Piece[] = [];
  let at = 0;
  for (const { index, whole, inner } of bracedIn(template)) {
    if (index > at) pieces.push({ text: template.slice(at, index) });
    pieces.push({ field: inner.trim() });
    at = index + whole.length;
  }
  if (at < template.length) pieces.push({ text: template.slice(at) });
  return pieces;
}

export function systemEmailFieldsIn(template: string): string[] {
  const out: string[] = [];
  for (const piece of piecesOf(template)) if ('field' in piece && !out.includes(piece.field)) out.push(piece.field);
  return out;
}

export function systemEmailProblem(kind: SystemEmailKind, text: SystemEmailOverride): { path: 'subject' | 'body'; message: string } | null {
  const fields = SYSTEM_EMAIL_FIELDS[kind];
  const named = (list: readonly string[]) => list.map((f) => `{{${f}}}`).join(', ');
  for (const path of ['subject', 'body'] as const) {
    const value = text[path];
    if (value === undefined) continue;
    if (value.trim() === '') return { path, message: `The ${path} is empty; leave it out to keep the default.` };
    if (path === 'subject' && /[\r\n]/.test(value)) return { path, message: 'The subject is one line: take out its line breaks.' };
    const max = path === 'subject' ? SYSTEM_EMAIL_SUBJECT_MAX : SYSTEM_EMAIL_BODY_MAX;
    if (value.length > max) return { path, message: `The ${path} is at most ${max} characters.` };
    const unknown = systemEmailFieldsIn(value).find((f) => !fields.includes(f));
    if (unknown !== undefined) return { path, message: `{{${unknown}}} is not a merge field of this email. Use one of ${named(fields)}.` };
    if (path === 'subject' && systemEmailFieldsIn(value).includes(SYSTEM_EMAIL_LINK)) return { path, message: 'The link goes in the body, not the subject: take {{link}} out of the subject.' };
  }
  if (text.body !== undefined && !systemEmailFieldsIn(text.body).includes(SYSTEM_EMAIL_LINK)) {
    return { path: 'body', message: 'The body must keep {{link}}: without it the person cannot do what the email is for.' };
  }
  return null;
}

export interface RenderedSystemEmail {
  subject: string;
  text: string;
  html: string;
}

export interface SystemEmailOptions {
  kind?: SystemEmailKind;
  brand?: EmailBrand;
  lang?: string;
  subject?: string;
}

function endsLine(pieces: readonly Piece[], i: number): boolean {
  const next = pieces[i + 1];
  return next === undefined || ('text' in next && /^[ \t]*(\r?\n|$)/.test(next.text));
}

export function renderSystemEmail(text: SystemEmailText, values: Readonly<Record<string, string>>, options: SystemEmailOptions | string = {}): RenderedSystemEmail {
  const o: SystemEmailOptions = typeof options === 'string' ? { lang: options } : options;
  const valueOf = (field: string): string => own(values, field) ?? '';
  const plainOf = (pieces: readonly Piece[]) => pieces.map((p) => ('text' in p ? p.text : valueOf(p.field))).join('');
  const lines = (s: string) => escapeHtml(s).replace(/\r?\n/g, '<br>\n');
  const link = valueOf(SYSTEM_EMAIL_LINK);
  const pieces = piecesOf(text.body);
  const at = link === '' ? -1 : pieces.findIndex((p, i) => 'field' in p && p.field === SYSTEM_EMAIL_LINK && endsLine(pieces, i));
  const blocks: EmailBlock[] = [];
  const words = (part: readonly Piece[]) => {
    const html = part
      .map((p) => {
        if ('text' in p) return lines(p.text);
        const value = valueOf(p.field);
        return p.field === SYSTEM_EMAIL_LINK && value !== '' ? `<a href="${escapeHtml(value)}">${escapeHtml(value)}</a>` : lines(value);
      })
      .join('')
      .trim()
      .replace(/^(<br>\n)+|(<br>\n)+$/g, '');
    if (html !== '') blocks.push({ kind: 'html', html, text: plainOf(part) });
  };
  if (at === -1) words(pieces);
  else {
    words(pieces.slice(0, at));
    blocks.push({ kind: 'button', label: o.kind === undefined ? 'Open the link' : SYSTEM_EMAIL_ACTIONS[o.kind], url: link });
    words(pieces.slice(at + 1));
  }
  const brand = o.brand ?? { name: valueOf('brand.name') };
  const subject = o.subject ?? plainOf(piecesOf(text.subject));
  return layoutEmail({
    brand,
    subject,
    ...(o.lang === undefined ? {} : { lang: o.lang }),
    body: subject.trim() === '' ? blocks : [{ kind: 'heading', text: subject }, ...blocks],
    text: plainOf(pieces),
    footer: {},
  });
}

export function canonicalSystemEmails(given: unknown): SystemEmailOverrides {
  const out: SystemEmailOverrides = {};
  if (given === null || typeof given !== 'object') return out;
  const all = given as Record<string, unknown>;
  for (const kind of SYSTEM_EMAIL_KINDS) {
    const one = own(all, kind);
    if (one === null || typeof one !== 'object') continue;
    const o = one as Record<string, unknown>;
    const next: SystemEmailOverride = {};
    if (typeof o['subject'] === 'string' && o['subject'] !== SYSTEM_EMAIL_DEFAULTS[kind].subject) next.subject = o['subject'];
    if (typeof o['body'] === 'string' && o['body'] !== SYSTEM_EMAIL_DEFAULTS[kind].body) next.body = o['body'];
    if (next.subject !== undefined || next.body !== undefined) out[kind] = next;
  }
  return out;
}
