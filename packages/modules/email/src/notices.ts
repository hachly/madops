// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { htmlText } from '@mados/pages';
import { EMAIL_VERDICTS, sentByMachine, type EmailVerdict, type SenderAuthentication } from '@mados/shared';

export type NoticeType = 'sent' | 'delivered' | 'deferred' | 'bounced' | 'complained' | 'opened' | 'clicked' | 'received';

export type BounceKind = 'mailbox-does-not-exist' | 'permanent-other' | 'unsubscribed-recipient' | 'tenant-suppressed' | 'validation-suppressed' | 'already-suppressed' | 'temporary';

export interface InboundMail {
  from: string;
  to: string[];
  cc: string[];
  subject: string;
  text: string;
  html: string | null;
  attachments: { fileName: string; contentType: string; contentBase64: string; infected: boolean }[];
  spam: boolean;
  authentication: SenderAuthentication | null;
  automated: boolean;
}

export interface Notice {
  id: string;
  type: NoticeType;
  providerId: string | null;
  at: string | null;
  bounce: BounceKind | null;
  undetermined: boolean;
  feedbackId: string | null;
  url: string | null;
  automated: boolean | null;
  recipients: string[] | null;
  mail: InboundMail | null;
  ref: string | null;
}

type Json = Record<string, unknown>;
const obj = (v: unknown): Json | null => (v !== null && typeof v === 'object' && !Array.isArray(v) ? (v as Json) : null);
const str = (v: unknown): string | null => (typeof v === 'string' && v !== '' ? v : null);
const strs = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : typeof v === 'string' ? [v] : []);

const SES_TYPES: Record<string, NoticeType> = {
  delivery: 'delivered',
  deliverydelay: 'deferred',
  bounce: 'bounced',
  complaint: 'complained',
  open: 'opened',
  click: 'clicked',
  received: 'received',
};
const PLAIN_TYPES = new Set<NoticeType>(['sent', 'delivered', 'deferred', 'bounced', 'complained', 'opened', 'clicked', 'received']);

export function appleProxyOpen(userAgent: string | null, ipAddress: string | null): boolean | null {
  if (userAgent === null || ipAddress === null) return null;
  const octets = ipAddress.trim().split('.');
  const apple = octets.length === 4 && octets[0] === '17' && octets.every((o) => /^\d{1,3}$/.test(o) && Number(o) <= 255);
  return userAgent.trim() === 'Mozilla/5.0' && apple ? true : null;
}
const BOUNCES = new Set<BounceKind>(['mailbox-does-not-exist', 'permanent-other', 'unsubscribed-recipient', 'tenant-suppressed', 'validation-suppressed', 'already-suppressed', 'temporary']);

export function bounceKindOf(type: string | null, subtype: string | null): BounceKind {
  const t = (type ?? '').toLowerCase();
  const s = (subtype ?? '').toLowerCase();
  if (BOUNCES.has(s as BounceKind)) return s as BounceKind;
  if (t === 'transient' || t === 'undetermined' || t === 'temporary') return 'temporary';
  if (s === 'noemail') return 'mailbox-does-not-exist';
  if (s === 'suppressed' || s === 'onaccountsuppressionlist') return 'already-suppressed';
  if (s === 'unsubscribedrecipient') return 'unsubscribed-recipient';
  return 'permanent-other';
}

function inbound(body: Json): InboundMail | null {
  const mail = obj(body['mail']) ?? body;
  const headers = obj(mail['commonHeaders']) ?? {};
  const from = str(mail['from']) ?? strs(headers['from'])[0] ?? str(mail['source']);
  const to = [...strs(mail['to']), ...strs(headers['to']), ...strs(mail['destination'])];
  if (!from || to.length === 0) return null;
  const attachments = (Array.isArray(mail['attachments']) ? mail['attachments'] : []).flatMap((a) => {
    const x = obj(a);
    const fileName = str(x?.['fileName']);
    return x && fileName ? [{ fileName, contentType: str(x['contentType']) ?? 'application/octet-stream', contentBase64: str(x['contentBase64']) ?? '', infected: x['infected'] === true }] : [];
  });
  const verdict = (name: string) => str(obj(obj(body['receipt'])?.[name])?.['status']);
  const checked = (name: string): EmailVerdict | null => {
    const found = verdict(name)?.toLowerCase().replace(/_/g, '-');
    return (EMAIL_VERDICTS as readonly string[]).includes(found ?? '') ? (found as EmailVerdict) : null;
  };
  const authentication = { spf: checked('spfVerdict'), dkim: checked('dkimVerdict'), dmarc: checked('dmarcVerdict') };
  return {
    from: from.toLowerCase(),
    to: [...new Set(to.map((t) => t.toLowerCase()))],
    cc: strs(mail['cc']).map((t) => t.toLowerCase()),
    subject: str(mail['subject']) ?? str(headers['subject']) ?? '',
    text: plainOf(str(mail['text']), str(mail['html'])),
    html: str(mail['html']),
    attachments: attachments.map((a) => ({ ...a, infected: a.infected || verdict('virusVerdict') === 'FAIL' })),
    spam: mail['spam'] === true || verdict('spamVerdict') === 'FAIL',
    authentication: authentication.spf === null && authentication.dkim === null && authentication.dmarc === null ? null : authentication,
    automated: mail['automated'] === true || sentByMachine(headersOf(mail['headers'])),
  };
}

function plainOf(text: string | null, html: string | null): string {
  if (text !== null && text.trim() !== '') return text;
  return html === null ? '' : htmlText(html);
}

function headersOf(value: unknown): { name: string; value: string }[] {
  if (Array.isArray(value)) {
    return value.flatMap((h) => {
      const name = str(obj(h)?.['name']);
      return name ? [{ name, value: str(obj(h)?.['value']) ?? '' }] : [];
    });
  }
  return Object.entries(obj(value) ?? {}).flatMap(([name, v]) => (typeof v === 'string' ? [{ name, value: v }] : []));
}

function recipientsOf(value: unknown): string[] | null {
  if (!Array.isArray(value)) return null;
  const out = value.flatMap((r) => {
    const address = typeof r === 'string' ? r : str(obj(r)?.['emailAddress']);
    return address ? [address] : [];
  });
  return out.length ? out : null;
}

export function parseNotice(payload: string): Notice | null {
  let body: Json | null;
  try {
    body = obj(JSON.parse(payload));
  } catch {
    return null;
  }
  if (!body) return null;
  let envelopeId: string | null = null;
  if (typeof body['Message'] === 'string' && str(body['Type']) === 'Notification') {
    envelopeId = str(body['MessageId']);
    try {
      body = obj(JSON.parse(body['Message']));
    } catch {
      return null;
    }
    if (!body) return null;
  }
  const sesType = str(body['eventType']) ?? str(body['notificationType']);
  if (sesType) {
    const type = SES_TYPES[sesType.toLowerCase()];
    if (!type) return null;
    const mail = obj(body['mail']) ?? {};
    const providerId = str(mail['messageId']);
    const part = obj(body[sesType.charAt(0).toLowerCase() + sesType.slice(1)]) ?? obj(body[type]) ?? {};
    const at = str(part['timestamp']) ?? str(mail['timestamp']);
    const bounce = type === 'bounced' ? bounceKindOf(str(part['bounceType']), str(part['bounceSubType'])) : null;
    const id = envelopeId ?? str(body['eventId']) ?? str(part['feedbackId']) ?? (providerId ? `${providerId}:${type}:${at ?? ''}` : null);
    if (!id) return null;
    const recipients = type === 'bounced' ? recipientsOf(part['bouncedRecipients']) : type === 'complained' ? recipientsOf(part['complainedRecipients']) : null;
    const undetermined = type === 'bounced' && (str(part['bounceType']) ?? '').toLowerCase() === 'undetermined';
    const automated = type === 'opened' ? appleProxyOpen(str(part['userAgent']), str(part['ipAddress'])) : null;
    return { id, type, providerId, at, bounce, undetermined, feedbackId: str(part['feedbackId']), url: str(part['link']), automated, recipients, mail: type === 'received' ? inbound(body) : null, ref: null };
  }
  const plain = str(body['type']);
  if (!plain || !PLAIN_TYPES.has(plain as NoticeType)) return null;
  const type = plain as NoticeType;
  const id = envelopeId ?? str(body['id']) ?? str(body['eventId']);
  if (!id) return null;
  const bounceValue = str(body['bounce']);
  return {
    id,
    type,
    providerId: str(body['providerId']) ?? str(body['messageId']),
    at: str(body['at']),
    bounce: type === 'bounced' ? bounceKindOf(bounceValue === 'undetermined' ? 'undetermined' : null, bounceValue ?? 'permanent-other') : null,
    undetermined: type === 'bounced' && bounceValue === 'undetermined',
    feedbackId: null,
    url: str(body['url']),
    automated: typeof body['scanner'] === 'boolean' ? body['scanner'] : type === 'opened' ? appleProxyOpen(str(body['userAgent']), str(body['ipAddress'])) : null,
    recipients: type === 'bounced' || type === 'complained' ? recipientsOf(body['recipients']) : null,
    mail: type === 'received' ? inbound(body) : null,
    ref: type === 'sent' ? str(body['ref']) : null,
  };
}
