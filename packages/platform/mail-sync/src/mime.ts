// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { convert } from 'html-to-text';
import { sentByMachine, type SenderAuthentication } from '@mados/shared';
import PostalMime, { type Address } from 'postal-mime';

export function addressesOf(list: readonly Address[] | Address | undefined): string[] {
  const all = list === undefined ? [] : Array.isArray(list) ? list : [list];
  const out: string[] = [];
  for (const a of all as Address[]) {
    if (a.group) for (const m of a.group) out.push(m.address);
    else if (a.address) out.push(a.address);
  }
  return out.map((x) => x.trim().toLowerCase()).filter((x) => x.includes('@'));
}

export function bracketed(id: string | null | undefined): string | null {
  const value = id?.trim();
  if (!value) return null;
  return value.startsWith('<') ? value : `<${value}>`;
}

export function messageIds(value: string | null | undefined): string[] {
  return (value ?? '').match(/<[^<>\s]+>/g) ?? [];
}

export function arrivedAt(ms: number, now: number): number {
  return ms % 1000 === 0 ? Math.max(ms, Math.min(now, ms + 999)) : ms;
}

export function textOf(html: string): string {
  return convert(html, { wordwrap: false, selectors: [{ selector: 'img', format: 'skip' }] }).trim();
}

export function receivedAuthentication(header: string | null | undefined, from: string | null): SenderAuthentication | null {
  if (!header || !from) return null;
  const domain = from.slice(from.lastIndexOf('@') + 1);
  const found: SenderAuthentication = { spf: null, dkim: null, dmarc: null };
  for (const part of header.replace(/\([^)]*\)/g, ' ').split(';')) {
    const result = /^\s*(spf|dkim|dmarc)\s*=\s*([a-z]+)/i.exec(part);
    const method = result?.[1]?.toLowerCase() as keyof SenderAuthentication | undefined;
    if (!result || method === undefined || found[method] === 'pass') continue;
    const named = /\b(?:smtp\.mailfrom|header\.d|header\.i|header\.from)\s*=\s*([^\s;]+)/i.exec(part)?.[1]?.toLowerCase() ?? '';
    const of = named.slice(named.lastIndexOf('@') + 1);
    const aligned = method === 'dmarc' ? of === '' || of === domain : of === domain || of.endsWith(`.${domain}`);
    const verdict = result[2]?.toLowerCase();
    found[method] = verdict === 'pass' && aligned ? 'pass' : verdict === 'fail' ? 'fail' : found[method];
  }
  return found.spf === null && found.dkim === null && found.dmarc === null ? null : found;
}

export interface ParsedMail {
  from: string | null;
  to: string[];
  cc: string[];
  bcc: string[];
  subject: string;
  text: string;
  html: string | null;
  messageId: string | null;
  inReplyTo: string | null;
  references: string[];
  date: string | null;
  authentication: SenderAuthentication | null;
  bounce: Bounce | null;
  automated: boolean;
}

export interface Bounce {
  messageId: string;
  failed: { recipient: string; status: string | null; reason: string | null }[];
}

const partText = (content: ArrayBuffer | Uint8Array | string) => (typeof content === 'string' ? content : new TextDecoder().decode(content));

async function bounceOf(email: Awaited<ReturnType<typeof PostalMime.parse>>): Promise<Bounce | null> {
  const type = email.headers.find((h) => h.key === 'content-type')?.value ?? '';
  if (!/^\s*multipart\/report\b/i.test(type) || !/report-type\s*=\s*"?delivery-status/i.test(type)) return null;
  const part = email.attachments.find((a) => a.mimeType.toLowerCase() === 'message/delivery-status');
  const blocks = (part ? partText(part.content) : '').split(/\r?\n\s*\r?\n/);
  const failed = blocks.flatMap((block) => {
    const field = (name: string) => new RegExp(`^${name}:\\s*(.+)$`, 'im').exec(block)?.[1]?.trim() ?? null;
    if (!/^failed\b/i.test(field('Action') ?? '')) return [];
    const recipient = (field('Final-Recipient') ?? field('Original-Recipient'))?.replace(/^[^;]*;\s*/, '').trim().toLowerCase() ?? '';
    if (!recipient.includes('@')) return [];
    const code = field('Status');
    return [{ recipient, status: code !== null && /^[245]\.\d{1,3}\.\d{1,3}$/.test(code) ? code : null, reason: field('Diagnostic-Code')?.replace(/^smtp;\s*/i, '').slice(0, 500) ?? null }];
  });
  if (failed.length === 0) return null;
  const original = email.attachments.find((a) => ['message/rfc822', 'text/rfc822-headers', 'message/rfc822-headers'].includes(a.mimeType.toLowerCase()));
  const messageId = bracketed(original ? (await PostalMime.parse(partText(original.content))).messageId : null) ?? bracketed(email.inReplyTo);
  return messageId === null ? null : { messageId, failed };
}

export async function parseMail(raw: Uint8Array | string): Promise<ParsedMail> {
  const email = await PostalMime.parse(raw);
  const html = email.html ?? null;
  const from = addressesOf(email.from)[0] ?? null;
  return {
    from,
    to: addressesOf(email.to),
    cc: addressesOf(email.cc),
    bcc: addressesOf(email.bcc),
    subject: email.subject ?? '',
    text: email.text ?? (html === null ? '' : textOf(html)),
    html,
    messageId: bracketed(email.messageId),
    inReplyTo: bracketed(email.inReplyTo),
    references: messageIds(email.references),
    date: email.date && Number.isFinite(Date.parse(email.date)) ? new Date(email.date).toISOString() : null,
    authentication: receivedAuthentication(email.headers.find((h) => h.key === 'authentication-results')?.value, from),
    bounce: await bounceOf(email),
    automated: sentByMachine(email.headers.map((header) => ({ name: header.key, value: header.value }))),
  };
}

export interface OutgoingMail {
  from: string;
  fromName?: string | undefined;
  to: string;
  cc?: readonly string[] | undefined;
  bcc?: readonly string[] | undefined;
  subject: string;
  text: string;
  html?: string | undefined;
  replyTo?: string | undefined;
  headers?: Readonly<Record<string, string>> | undefined;
  media?: readonly { fileName: string; contentType: string; contentBase64: string }[] | undefined;
}

export async function buildMail(mail: OutgoingMail, thread: { messageId: string; inReplyTo: string | null; references: readonly string[]; date: Date; keepBcc?: boolean }): Promise<Buffer> {
  const { default: MailComposer } = await import('nodemailer/lib/mail-composer');
  const composer = new MailComposer({
    from: mail.fromName ? { name: mail.fromName, address: mail.from } : mail.from,
    to: mail.to,
    ...(mail.cc?.length ? { cc: [...mail.cc] } : {}),
    ...(mail.bcc?.length ? { bcc: [...mail.bcc] } : {}),
    ...(mail.replyTo ? { replyTo: mail.replyTo } : {}),
    subject: mail.subject,
    text: mail.text,
    ...(mail.html ? { html: mail.html } : {}),
    messageId: thread.messageId,
    date: thread.date,
    ...(thread.inReplyTo ? { inReplyTo: thread.inReplyTo } : {}),
    ...(thread.references.length ? { references: [...thread.references] } : {}),
    ...(mail.headers && Object.keys(mail.headers).length ? { headers: { ...mail.headers } } : {}),
    ...(mail.media?.length ? { attachments: mail.media.map((m) => ({ filename: m.fileName, contentType: m.contentType, content: Buffer.from(m.contentBase64, 'base64') })) } : {}),
  });
  const node = composer.compile();
  node.keepBcc = thread.keepBcc !== false;
  return node.build();
}
