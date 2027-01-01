// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac } from 'node:crypto';
import { failedAfterWrite, type LookupOptions, type LookupResult, type SendOptions, type SendProvider, type SendRequest, type SendResult } from '@mados/engine';
import type { Pool } from 'pg';
import PostalMime from 'postal-mime';
import { sentByMachine } from '@mados/shared';
import type { EmailZones, ProviderDomain, SendingProvider, ValidationAnswer } from '../providers.ts';
import { platformMailNotice } from '../platform-mail.ts';
import { AwsError, awsClient, awsEndpoints, httpsTransport, jsonErrorCode, jsonErrorMessage, xmlText, type AwsClient, type AwsEndpoints, type AwsTransport } from './aws.ts';
import type { AwsCredentials } from './sigv4.ts';
import { readSnsMessage, snsVerifier, type CertificateFetch, type SnsMessage } from './sns.ts';

export const SES_EVENTS_PATH = '/ses/sns';
export const SES_PROVIDER = 'ses';
export const DKIM_SELECTOR = 'ps1';
export const TAGS = { subAccount: 'mados-sub-account', ref: 'mados-ref', purpose: 'mados-purpose' } as const;

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const EVENT_TYPES = ['SEND', 'REJECT', 'BOUNCE', 'COMPLAINT', 'DELIVERY', 'DELIVERY_DELAY', 'RENDERING_FAILURE', 'OPEN', 'CLICK'] as const;
export const PLATFORM_REF = 'platform-';
const REPORTS = new Set(['Bounce', 'Complaint', 'Delivery', 'DeliveryDelay', 'Open', 'Click']);
const DELIVERY_POLICY = {
  http: {
    defaultHealthyRetryPolicy: { minDelayTarget: 5, maxDelayTarget: 120, numRetries: 40, numNoDelayRetries: 0, numMinDelayRetries: 3, numMaxDelayRetries: 20, backoffFunction: 'exponential' },
    disableSubscriptionOverrides: false,
  },
};
const MAX_BODY = 1024 * 1024;

export interface SesSettings {
  region: string;
  credentials: AwsCredentials;
  prefix: string;
  dkimPrivateKey: string;
  pools?: { transactional?: string | undefined; marketing?: string | undefined } | undefined;
  receiving: boolean | 'own';
  ruleSet?: string | undefined;
  endpoints?: Partial<AwsEndpoints> | undefined;
}

export interface SesOptions {
  settings: SesSettings;
  system: Pool;
  zones: EmailZones;
  hookBase: string;
  noticeKey: string | Buffer;
  notify: (body: string) => Promise<Response>;
  now?: () => number;
  transport?: AwsTransport;
  fetchCertificate?: CertificateFetch;
  onError?: (error: unknown) => void;
}

export interface Ses {
  sending: SendingProvider;
  provider: SendProvider;
  receive(request: Request): Promise<Response>;
  setUp(): Promise<void>;
  addressInsights(addresses: readonly string[]): Promise<ValidationAnswer[]>;
  start(): { stop(): void };
}

type Verdict = 'HIGH' | 'MEDIUM' | 'LOW' | null;

function verdictOf(value: unknown): Verdict {
  const v = (value as { ConfidenceVerdict?: unknown } | null | undefined)?.ConfidenceVerdict;
  return v === 'HIGH' || v === 'MEDIUM' || v === 'LOW' ? v : null;
}

export function insightOf(address: string, answer: Record<string, unknown>): ValidationAnswer {
  const validation = (answer['MailboxValidation'] ?? {}) as Record<string, unknown>;
  const evaluations = (validation['Evaluations'] ?? {}) as Record<string, unknown>;
  const check = (name: string) => verdictOf(evaluations[name]);
  if (check('HasValidSyntax') === 'LOW') return { address, result: 'invalid', reason: 'invalid syntax' };
  if (check('HasValidDnsRecords') === 'LOW') return { address, result: 'invalid', reason: 'no mail server' };
  if (check('MailboxExists') === 'LOW') return { address, result: 'invalid', reason: 'no mailbox' };
  if (check('IsDisposable') === 'HIGH') return { address, result: 'risky', reason: 'disposable' };
  if (check('IsRoleAddress') === 'HIGH') return { address, result: 'risky', reason: 'role' };
  if (check('IsRandomInput') === 'HIGH') return { address, result: 'risky', reason: 'random' };
  switch (verdictOf(validation['IsValid'])) {
    case 'HIGH':
      return { address, result: 'valid', reason: null };
    case 'MEDIUM':
      return { address, result: 'risky', reason: 'uncertain' };
    case 'LOW':
      return { address, result: 'invalid', reason: 'invalid' };
    default:
      return { address, result: 'unknown', reason: null };
  }
}

const ADDRESS_CHECKS_DEADLINE_MS = 20_000;

const DOMAIN = /^(?=.{1,253}$)([a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}$/;

export function fromMailbox(address: string, name: string | undefined): string {
  if (!name) return address;
  if (/^[\x20-\x7e]*$/.test(name)) return `"${name.replace(/(["\\])/g, '\\$1')}" <${address}>`;
  return `=?UTF-8?B?${Buffer.from(name, 'utf8').toString('base64')}?= <${address}>`;
}

const tagValue = (value: string) => value.replace(/[^A-Za-z0-9_-]/g, '-').slice(0, 256) || '-';

export function dkimKeyBody(key: string): string {
  return key
    .replace(/-----(BEGIN|END)[A-Z ]*-----/g, '')
    .replace(/\s+/g, '');
}

function bodyOf(text: string): Record<string, unknown> {
  try {
    const value = JSON.parse(text) as unknown;
    return value !== null && typeof value === 'object' && !Array.isArray(value) ? (value as Record<string, unknown>) : {};
  } catch {
    return {};
  }
}

const seconds = (header: string | undefined): number | undefined => {
  const n = Number(header);
  return header !== undefined && Number.isFinite(n) && n >= 0 ? Math.ceil(n) : undefined;
};

const CREDENTIALS_REFUSED = 'our sending credentials were not accepted';

export function sendResult(answer: { status: number; headers: Readonly<Record<string, string>>; body: string }): SendResult {
  const retryAfterSeconds = seconds(answer.headers['retry-after']);
  if (answer.status >= 200 && answer.status < 300) {
    const id = bodyOf(answer.body)['MessageId'];
    return typeof id === 'string' && id !== '' ? { status: 'sent', providerId: id } : { status: 'uncertain' };
  }
  const code = jsonErrorCode(answer);
  if (answer.status === 429 || code === 'TooManyRequestsException' || code === 'ThrottlingException' || code === 'Throttling') return { status: 'throttled', ...(retryAfterSeconds === undefined ? {} : { retryAfterSeconds }) };
  if (answer.status === 401 || answer.status === 403) return { status: 'refused', reason: CREDENTIALS_REFUSED, code: code || String(answer.status) };
  if (answer.status === 503 || code === 'LimitExceededException') return { status: 'unavailable', retryAfterSeconds: retryAfterSeconds ?? (code === 'LimitExceededException' ? 600 : 60) };
  if (failedAfterWrite({ status: answer.status })) return { status: 'uncertain' };
  return { status: 'refused', reason: `SES refused it: ${jsonErrorMessage(answer)}`, code: code || String(answer.status) };
}

export function sendEmailBody(request: SendRequest, names: { tenant: string | null; transactional: string; marketing: string } | null): Record<string, unknown> {
  const text = request.body;
  const html = request.html;
  const headers = Object.entries(request.headers ?? {})
    .filter(([name]) => !/^x-ses-/i.test(name))
    .map(([Name, Value]) => ({ Name, Value }));
  return {
    FromEmailAddress: fromMailbox(request.from ?? '', request.fromName),
    Destination: {
      ToAddresses: [request.to],
      ...(request.cc?.length ? { CcAddresses: [...request.cc] } : {}),
      ...(request.bcc?.length ? { BccAddresses: [...request.bcc] } : {}),
    },
    ...(request.replyTo ? { ReplyToAddresses: [request.replyTo] } : {}),
    Content: {
      Simple: {
        Subject: { Data: request.subject ?? '', Charset: 'UTF-8' },
        Body: {
          ...(text !== '' || !html ? { Text: { Data: text === '' ? ' ' : text, Charset: 'UTF-8' } } : {}),
          ...(html ? { Html: { Data: html, Charset: 'UTF-8' } } : {}),
        },
        ...(headers.length ? { Headers: headers } : {}),
        ...(request.media?.length
          ? {
              Attachments: request.media.map((file) => ({
                FileName: file.fileName,
                ContentType: file.contentType,
                ContentDisposition: 'ATTACHMENT',
                ContentTransferEncoding: 'BASE64',
                RawContent: file.contentBase64,
              })),
            }
          : {}),
      },
    },
    ...(names ? { ConfigurationSetName: request.purpose === 'marketing' ? names.marketing : names.transactional } : {}),
    ...(request.tracking
      ? { ConfigurationOverrides: { Tracking: { OpenTrackingEnabled: request.tracking.opens ? 'ENABLED' : 'DISABLED', ClickTrackingEnabled: request.tracking.clicks ? 'ENABLED' : 'DISABLED' } } }
      : {}),
    ...(names ? {
      EmailTags: [
        { Name: TAGS.subAccount, Value: tagValue(request.subAccountId ?? '') },
        { Name: TAGS.ref, Value: tagValue(request.ref) },
        { Name: TAGS.purpose, Value: tagValue(request.purpose) },
      ],
    } : {}),
    ...(names?.tenant ? { TenantName: names.tenant } : {}),
  };
}

function tag(mail: Record<string, unknown>, name: string): string | null {
  const tags = mail['tags'];
  if (tags === null || typeof tags !== 'object') return null;
  const values = (tags as Record<string, unknown>)[name];
  const first: unknown = Array.isArray(values) ? values[0] : undefined;
  return typeof first === 'string' ? first : null;
}

const obj = (v: unknown): Record<string, unknown> => (v !== null && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : {});
const text = (v: unknown): string | null => (typeof v === 'string' && v !== '' ? v : null);

export const SES_SEND_TIMEOUT_MS = 15_000;

export const SES_EVENT_WAIT_SECONDS = 10 * 60;

const SES_SENDS_KEEP_DAYS = 7;

export function sesLookup(system: Pick<Pool, 'query'>): (ref: string, options?: LookupOptions) => Promise<LookupResult> {
  return async (ref, options) => {
    try {
      const email = UUID.test(ref);
      const { rows } = await system.query<{ provider_id?: string | null; kept_s?: number | null }>(
        `SELECT ${email ? '(SELECT provider_id FROM email_messages WHERE id = $3::uuid LIMIT 1)' : 'NULL::text'} AS provider_id,
                (SELECT extract(epoch FROM now() - greatest(at, to_timestamp($2::float8 / 1000)))::float8 FROM public.email_ses_sends WHERE ref = $1::text) AS kept_s`,
        email ? [ref, options?.attemptAt ?? 0, ref] : [ref, options?.attemptAt ?? 0],
      );
      const row = rows[0];
      const id = row?.provider_id ?? null;
      if (id !== null) return { providerId: id };
      const kept = row?.kept_s;
      if (typeof kept !== 'number') return false;
      return kept < SES_EVENT_WAIT_SECONDS ? null : { unknown: true };
    } catch {
      return null;
    }
  };
}

async function within<T>(work: Promise<T>, ms: number): Promise<T | null> {
  let timer: NodeJS.Timeout | undefined;
  const late = new Promise<null>((resolve) => {
    timer = setTimeout(() => resolve(null), Math.max(0, ms));
  });
  try {
    return await Promise.race([work, late]);
  } finally {
    clearTimeout(timer);
  }
}

export function createSes(options: SesOptions): Ses {
  const { settings } = options;
  if (!/^[a-z0-9][a-z0-9-]{0,23}$/.test(settings.prefix)) throw new Error('the SES prefix must be 1 to 24 lower-case letters, digits or dashes');
  const now = options.now ?? Date.now;
  const report = options.onError ?? (() => undefined);
  const transport = options.transport ?? httpsTransport();
  const endpoints = { ...awsEndpoints(settings.region), ...settings.endpoints };
  const aws: AwsClient = awsClient({ region: settings.region, credentials: settings.credentials, endpoints, transport, now, timeoutMs: 10_000 });
  const dkimKey = dkimKeyBody(settings.dkimPrivateKey);
  const names = {
    transactional: `${settings.prefix}-transactional`,
    marketing: `${settings.prefix}-marketing`,
    destination: `${settings.prefix}-sns`,
    eventsTopic: `${settings.prefix}-ses-events`,
    inboundTopic: `${settings.prefix}-ses-inbound`,
    ruleSet: settings.ruleSet ?? `${settings.prefix}-inbound`,
    rule: `${settings.prefix}-reply-domains`,
  };
  const tenantOf = (subAccountId: string) => `${settings.prefix}-${subAccountId.replace(/-/g, '').toLowerCase()}`;
  const endpoint = `${options.hookBase.replace(/\/+$/, '')}${SES_EVENTS_PATH}`;
  const secret = (ref: string) => createHmac('sha256', options.noticeKey).update(ref, 'utf8').digest('hex');

  let account: Promise<string> | null = null;
  const accountId = (): Promise<string> => {
    account ??= aws.query('sts', 'GetCallerIdentity', '2011-06-15', {}).then((xml) => {
      const id = xmlText(xml, 'Account');
      if (id === null || !/^\d{12}$/.test(id)) throw new Error('STS named no AWS account');
      return id;
    });
    account.catch(() => {
      account = null;
    });
    return account;
  };
  const arn = (service: 'ses' | 'sns', account: string, resource: string) => `arn:aws:${service}:${settings.region}:${account}:${resource}`;
  let topics: readonly string[] = [];
  const ourTopics = async (): Promise<readonly string[]> => {
    if (topics.length === 0) {
      const id = await accountId();
      topics = [arn('sns', id, names.eventsTopic), arn('sns', id, names.inboundTopic)];
    }
    return topics;
  };

  const fetchCertificate: CertificateFetch =
    options.fetchCertificate ??
    (async (url) => {
      const target = new URL(url);
      let why = '';
      for (const wait of [0, 500, 2_000]) {
        if (wait > 0) await new Promise((resolve) => setTimeout(resolve, wait));
        const outcome = await transport({ host: target.host, method: 'GET', path: target.pathname, headers: { host: target.host }, body: Buffer.alloc(0), timeoutMs: 5_000 });
        if (outcome.kind === 'answered' && outcome.answer.status === 200) return outcome.answer.body;
        why = outcome.kind === 'answered' ? `HTTP ${outcome.answer.status}` : outcome.kind;
      }
      throw new Error(`SNS's certificate at ${url} could not be read (${why}, three tries)`);
    });
  let verifierTopics: readonly string[] = [];
  const verifier = snsVerifier({ topics: () => verifierTopics, fetchCertificate, now });

  const held = new Map<string, Promise<void>>();
  const once = (key: string, make: () => Promise<void>): Promise<void> => {
    let found = held.get(key);
    if (found === undefined) {
      found = make();
      held.set(key, found);
      found.catch(() => held.delete(key));
    }
    return found;
  };
  const exists = (error: unknown) => error instanceof AwsError && (error.code === 'AlreadyExistsException' || error.code === 'AlreadyExists');
  const tolerate = async (work: Promise<unknown>) => {
    try {
      await work;
    } catch (error) {
      if (!exists(error)) throw error;
    }
  };
  async function tenantWith(subAccountId: string, domains: readonly string[]): Promise<string> {
    const tenant = tenantOf(subAccountId);
    const id = await accountId();
    await once(`tenant:${tenant}`, () => tolerate(aws.json('POST', '/v2/email/tenants', { TenantName: tenant, Tags: [{ Key: TAGS.subAccount, Value: subAccountId }] })));
    const resources = [arn('ses', id, `configuration-set/${names.transactional}`), arn('ses', id, `configuration-set/${names.marketing}`), ...domains.map((d) => arn('ses', id, `identity/${d}`))];
    for (const resource of resources) {
      await once(`${tenant}|${resource}`, () => tolerate(aws.json('POST', '/v2/email/tenants/resources', { TenantName: tenant, ResourceArn: resource })));
    }
    return tenant;
  }
  async function identity(domain: string): Promise<Record<string, unknown>> {
    try {
      return await aws.json('POST', '/v2/email/identities', {
        EmailIdentity: domain,
        DkimSigningAttributes: { DomainSigningSelector: DKIM_SELECTOR, DomainSigningPrivateKey: dkimKey },
        ConfigurationSetName: names.transactional,
      });
    } catch (error) {
      if (!exists(error)) throw error;
      return aws.json('GET', `/v2/email/identities/${encodeURIComponent(domain)}`);
    }
  }

  const sending: SendingProvider = {
    name: SES_PROVIDER,
    signingSecret: secret,
    async domain(name, place): Promise<ProviderDomain> {
      const domain = name.toLowerCase();
      if (!DOMAIN.test(domain)) return { ready: false, reason: `${name} is not a domain SES can send from.` };
      try {
        const found = await identity(domain);
        await tenantWith(place.subAccountId, [domain]);
        if (found['VerifiedForSendingStatus'] === true) return { ready: true };
        const dkim = obj(found['DkimAttributes']);
        const status = text(dkim['Status']);
        if (status === 'FAILED' || status === 'NOT_STARTED') {
          await aws.json('PUT', `/v2/email/identities/${encodeURIComponent(domain)}/dkim/signing`, {
            SigningAttributesOrigin: 'EXTERNAL',
            SigningAttributes: { DomainSigningSelector: DKIM_SELECTOR, DomainSigningPrivateKey: dkimKey },
          });
        }
        return { ready: false, reason: `Our sending provider has not confirmed the DKIM record of ${domain} yet: it checks again within the hour. Run the check again later.` };
      } catch (error) {
        report(error);
        return { ready: false, reason: `Our sending provider could not be reached to set ${domain} up: run the check again shortly.`, unreachable: true };
      }
    },
  };

  let kept = 0;
  const keep = async (ref: string): Promise<void> => {
    await options.system.query('INSERT INTO public.email_ses_sends (ref) VALUES ($1) ON CONFLICT (ref) DO UPDATE SET at = now()', [ref]);
    if (++kept % 200 === 1) {
      await options.system.query('DELETE FROM public.email_ses_sends WHERE at < now() - make_interval(days => $1)', [SES_SENDS_KEEP_DAYS]).catch((error: unknown) => report(error));
    }
  };
  const forget = async (ref: string): Promise<void> => {
    await options.system.query('DELETE FROM public.email_ses_sends WHERE ref = $1', [ref]).catch((error: unknown) => report(error));
  };
  const provider: SendProvider = {
    timeoutMs: SES_SEND_TIMEOUT_MS,
    retryWithoutReceipt: false,
    async send(request: SendRequest, sendOptions: SendOptions): Promise<SendResult> {
      const deadline = performance.now() + sendOptions.timeoutMs;
      if (request.channel !== 'email') return { status: 'refused', reason: `SES sends email, not ${request.channel}.` };
      const from = request.from ?? '';
      const domain = from.slice(from.lastIndexOf('@') + 1).toLowerCase();
      if (!from.includes('@') || !DOMAIN.test(domain)) return { status: 'refused', reason: 'Not sent: it names no sender address SES can send from.' };
      if (request.subAccountId !== undefined && !UUID.test(request.subAccountId)) return { status: 'refused', reason: 'Not sent: it names no Sub-account to send for.' };
      let tenant: string | null = null;
      try {
        if (request.subAccountId !== undefined) {
          tenant = await within(tenantWith(request.subAccountId, [domain]), sendOptions.timeoutMs / 2);
          if (tenant === null) return { status: 'unavailable', retryAfterSeconds: 5, reason: 'Our sending provider was still setting this Sub-account up.' };
        }
      } catch (error) {
        if (error instanceof AwsError && error.code === 'NotFoundException') return { status: 'refused', reason: `Not sent: our sending provider holds no ${domain} yet. Run the domain's check again, then send it again.`, code: error.code };
        report(error);
        if (error instanceof AwsError && (error.status === 401 || error.status === 403)) return { status: 'refused', reason: CREDENTIALS_REFUSED, code: error.code };
        return { status: 'unavailable', retryAfterSeconds: 60 };
      }
      const body = JSON.stringify(sendEmailBody(request, { tenant, transactional: names.transactional, marketing: names.marketing }));
      try {
        await keep(request.ref);
      } catch (error) {
        report(error);
        return { status: 'unavailable', retryAfterSeconds: 60, reason: 'Not sent: it could not be recorded before it went.' };
      }
      const timeoutMs = Math.max(1_000, Math.floor(deadline - performance.now()));
      const outcome = await aws.send('ses', { method: 'POST', path: '/v2/email/outbound-emails', body, contentType: 'application/json', timeoutMs, mayWrite: sendOptions.mayWrite });
      if (outcome.kind === 'not_written') {
        await forget(request.ref);
        return { status: 'not_written' };
      }
      if (outcome.kind === 'uncertain') return { status: 'uncertain' };
      const result = sendResult(outcome.answer);
      if (outcome.answer.status === 401 || outcome.answer.status === 403) report(new Error(`SES refused our credentials (${outcome.answer.status}): ${jsonErrorMessage(outcome.answer)}`));
      if (result.status !== 'uncertain') await forget(request.ref);
      return result;
    },
    lookup: sesLookup(options.system),
  };

  async function post(subAccountId: string, payload: string): Promise<{ status: number; retryAfter: string | null }> {
    const ref = `${SES_PROVIDER}:${subAccountId}`;
    const signature = createHmac('sha256', secret(ref)).update(payload, 'utf8').digest('hex');
    const answer = await options.notify(JSON.stringify({ provider: SES_PROVIDER, connection: ref, payload, signature }));
    await answer.body?.cancel().catch(() => undefined);
    return { status: answer.status, retryAfter: answer.headers.get('retry-after') };
  }
  const reply = (status: number, retryAfter?: string | null) => new Response(null, { status, ...(retryAfter ? { headers: { 'retry-after': retryAfter } } : {}) });
  const forSns = (answered: { status: number; retryAfter: string | null }, notFound: 'retry' | 'drop') => {
    if (answered.status >= 200 && answered.status < 300) return reply(200);
    if (answered.status === 429) return reply(429, answered.retryAfter);
    if (answered.status === 404) return reply(notFound === 'retry' ? 503 : 200);
    if (answered.status >= 500) return reply(503);
    report(new Error(`email.events.receive answered an SES notice with ${answered.status}`));
    return reply(200);
  };

  async function receivers(recipients: readonly string[]): Promise<string[]> {
    const out: string[] = [];
    const domains = new Set<string>();
    for (const address of recipients) {
      const at = address.lastIndexOf('@');
      const domain = address.slice(at + 1).toLowerCase();
      const hex = /^r-([0-9a-f]{32})$/i.exec(address.slice(0, at))?.[1]?.toLowerCase();
      if (hex !== undefined) {
        const id = `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
        const { rows } = await options.system.query<{ sub_account_id: string }>('SELECT sub_account_id FROM email_messages WHERE id = $1 LIMIT 1', [id]);
        for (const row of rows) if (!out.includes(row.sub_account_id)) out.push(row.sub_account_id);
        if (rows.length > 0) continue;
      }
      domains.add(domain);
    }
    const { rows } = await options.system.query<{ sub_account_id: string }>(
      `SELECT min(sub_account_id::text) AS sub_account_id FROM email_domains WHERE reply_domain = ANY($1::text[]) AND status = 'verified' AND deleted_at IS NULL
        GROUP BY reply_domain HAVING count(DISTINCT sub_account_id) = 1`,
      [[...domains]],
    );
    for (const row of rows) if (!out.includes(row.sub_account_id)) out.push(row.sub_account_id);
    return out;
  }

  async function receivedNotice(m: SnsMessage, event: Record<string, unknown>): Promise<{ payload: string; recipients: string[] } | null> {
    const mail = obj(event['mail']);
    const receipt = obj(event['receipt']);
    const content = text(event['content']);
    if (content === null) return null;
    const encoding = text(obj(receipt['action'])['encoding']);
    const raw = encoding === 'BASE64' ? Buffer.from(content, 'base64') : Buffer.from(content, 'utf8');
    const parsed = await PostalMime.parse(raw, { attachmentEncoding: 'base64' });
    const list = (v: unknown) => (Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []);
    const recipients = list(receipt['recipients']).map((a) => a.toLowerCase());
    const addresses = (value: typeof parsed.to) => (value ?? []).flatMap((a) => (a.group ? a.group.map((g) => g.address) : [a.address])).filter((a) => a.includes('@'));
    const sender = parsed.from === undefined ? undefined : parsed.from.group ? parsed.from.group[0]?.address : parsed.from.address;
    const verdict = (name: string) => {
      const status = text(obj(receipt[name])['status']);
      return status === null ? undefined : { status };
    };
    const payload = {
      id: m.MessageId,
      type: 'received',
      receipt: { spfVerdict: verdict('spfVerdict'), dkimVerdict: verdict('dkimVerdict'), dmarcVerdict: verdict('dmarcVerdict'), spamVerdict: verdict('spamVerdict'), virusVerdict: verdict('virusVerdict') },
      mail: {
        from: sender ?? text(mail['source']) ?? '',
        to: [...new Set([...recipients, ...addresses(parsed.to).map((a) => a.toLowerCase())])],
        cc: addresses(parsed.cc),
        subject: parsed.subject ?? '',
        text: parsed.text ?? '',
        ...(parsed.html ? { html: parsed.html } : {}),
        ...(sentByMachine(parsed.headers.map((header) => ({ name: header.key, value: header.value }))) ? { automated: true } : {}),
        attachments: parsed.attachments.map((a) => ({
          fileName: a.filename ?? 'attachment',
          contentType: a.mimeType,
          contentBase64: typeof a.content === 'string' ? a.content : Buffer.from(a.content instanceof ArrayBuffer ? new Uint8Array(a.content) : a.content).toString('base64'),
        })),
      },
    };
    return { payload: JSON.stringify(payload), recipients };
  }

  async function receive(request: Request): Promise<Response> {
    const length = Number(request.headers.get('content-length') ?? '0');
    if (length > MAX_BODY) return reply(413);
    const body = await request.text();
    if (body.length > MAX_BODY) return reply(413);
    const m = readSnsMessage(body);
    if (m === null || request.headers.get('x-amz-sns-message-type') !== m.Type) return reply(400);
    try {
      verifierTopics = await ourTopics();
    } catch (error) {
      report(error);
      return reply(503);
    }
    const checked = await verifier.verify(m);
    if (!checked.ok) {
      report(new Error(`refused an SNS message: ${checked.reason}`));
      return reply(checked.retry === true ? 503 : 403);
    }
    if (m.Type === 'SubscriptionConfirmation') {
      try {
        await aws.query('sns', 'ConfirmSubscription', '2010-03-31', { TopicArn: m.TopicArn, Token: m.Token ?? '', AuthenticateOnUnsubscribe: 'true' });
        return reply(200);
      } catch (error) {
        if (error instanceof AwsError && error.code === 'AuthorizationError' && /already confirmed/i.test(error.message)) return reply(200);
        report(error);
        return reply(503);
      }
    }
    if (m.Type === 'UnsubscribeConfirmation') {
      report(new Error(`SNS unsubscribed our endpoint from ${m.TopicArn}; the next setup subscribes it again`));
      return reply(200);
    }
    const event = bodyOf(m.Message);
    const kind = text(event['eventType']) ?? text(event['notificationType']);
    try {
      if (kind === 'Received') {
        const notice = await receivedNotice(m, event);
        if (notice === null) {
          report(new Error('SES received mail its notification carries no content of (over the SNS action\'s 150 KB?)'));
          return reply(200);
        }
        let again: Response | null = null;
        for (const subAccountId of await receivers(notice.recipients)) {
          const answered = await post(subAccountId, notice.payload);
          if (answered.status === 404) continue;
          const answer = forSns(answered, 'drop');
          if (answer.status !== 200 && (again === null || answer.status === 503)) again = answer;
        }
        return again ?? reply(200);
      }
      const mail = obj(event['mail']);
      const ref = tag(mail, TAGS.ref);
      if (ref !== null && ref.startsWith(PLATFORM_REF)) {
        await platformMailNotice(options.system, body);
        return reply(200);
      }
      const subAccountId = tag(mail, TAGS.subAccount);
      if (subAccountId === null || !UUID.test(subAccountId)) return reply(200);
      if (ref === null || !UUID.test(ref)) return reply(200);
      if (kind === 'Send') {
        const providerId = text(mail['messageId']);
        if (providerId === null) return reply(200);
        return forSns(await post(subAccountId, JSON.stringify({ id: m.MessageId, type: 'sent', providerId, ref, at: text(mail['timestamp']) })), 'retry');
      }
      if (kind === null || !REPORTS.has(kind)) return reply(200);
      return forSns(await post(subAccountId, body), 'retry');
    } catch (error) {
      report(error);
      return reply(503);
    }
  }

  async function setUp(): Promise<void> {
    const id = await accountId();
    const topicArns: string[] = [];
    for (const name of [names.eventsTopic, names.inboundTopic]) {
      const created = await aws.query('sns', 'CreateTopic', '2010-03-31', { Name: name });
      const topicArn = xmlText(created, 'TopicArn');
      if (topicArn === null) throw new Error(`SNS made no topic ${name}`);
      topicArns.push(topicArn);
      const policy = {
        Version: '2012-10-17',
        Statement: [
          { Sid: 'owner', Effect: 'Allow', Principal: { AWS: `arn:aws:iam::${id}:root` }, Action: ['SNS:Publish', 'SNS:Subscribe', 'SNS:GetTopicAttributes', 'SNS:SetTopicAttributes'], Resource: topicArn },
          { Sid: 'ses', Effect: 'Allow', Principal: { Service: 'ses.amazonaws.com' }, Action: 'SNS:Publish', Resource: topicArn, Condition: { StringEquals: { 'AWS:SourceAccount': id } } },
        ],
      };
      await aws.query('sns', 'SetTopicAttributes', '2010-03-31', { TopicArn: topicArn, AttributeName: 'Policy', AttributeValue: JSON.stringify(policy) });
      await aws.query('sns', 'SetTopicAttributes', '2010-03-31', { TopicArn: topicArn, AttributeName: 'DeliveryPolicy', AttributeValue: JSON.stringify(DELIVERY_POLICY) });
      await aws.query('sns', 'Subscribe', '2010-03-31', { TopicArn: topicArn, Protocol: 'https', Endpoint: endpoint, ReturnSubscriptionArn: 'true' });
    }
    const [eventsTopic = '', inboundTopic = ''] = topicArns;
    await aws.json('PUT', '/v2/email/account/suppression', { SuppressedReasons: ['BOUNCE'] });
    for (const [set, pool] of [
      [names.transactional, settings.pools?.transactional],
      [names.marketing, settings.pools?.marketing],
    ] as const) {
      await tolerate(
        aws.json('POST', '/v2/email/configuration-sets', {
          ConfigurationSetName: set,
          DeliveryOptions: { TlsPolicy: 'OPTIONAL', ...(pool ? { SendingPoolName: pool } : {}) },
          ReputationOptions: { ReputationMetricsEnabled: true },
          SendingOptions: { SendingEnabled: true },
          SuppressionOptions: { SuppressedReasons: ['BOUNCE'] },
        }),
      );
      const destination = { Enabled: true, MatchingEventTypes: [...EVENT_TYPES], SnsDestination: { TopicArn: eventsTopic } };
      try {
        await aws.json('POST', `/v2/email/configuration-sets/${set}/event-destinations`, { EventDestinationName: names.destination, EventDestination: destination });
      } catch (error) {
        if (!exists(error)) throw error;
        await aws.json('PUT', `/v2/email/configuration-sets/${set}/event-destinations/${names.destination}`, { EventDestination: destination });
      }
    }
    await identity(options.zones.neutralDomain);
    await identity(options.zones.neutralReplyDomain);
    if (settings.receiving) {
      inbound = inboundTopic;
      await tolerate(aws.query('ses', 'CreateReceiptRuleSet', '2010-12-01', { RuleSetName: names.ruleSet }));
      await writeRule(await ownReplyDomains());
      await aws.query('ses', 'SetActiveReceiptRuleSet', '2010-12-01', { RuleSetName: names.ruleSet });
    }
  }

  let inbound = '';
  let written: string | null = null;
  async function ownReplyDomains(): Promise<string[]> {
    if (settings.receiving !== 'own') return [];
    const { rows } = await options.system.query<{ reply_domain: string }>(
      `SELECT DISTINCT lower(reply_domain) AS reply_domain FROM email_domains WHERE status = 'verified' AND deleted_at IS NULL ORDER BY 1`,
    );
    return [...new Set([options.zones.neutralReplyDomain.toLowerCase(), ...rows.map((r) => r.reply_domain)])];
  }
  async function writeRule(recipients: readonly string[]): Promise<void> {
    const key = recipients.join(' ');
    if (key === written) return;
    if (recipients.length > 100) report(new Error(`SES receives on 100 of this install's ${recipients.length} reply domains: its receipt rule names no more`));
    const rule = {
      'Rule.Name': names.rule,
      'Rule.Enabled': 'true',
      'Rule.ScanEnabled': 'true',
      'Rule.TlsPolicy': 'Optional',
      'Rule.Actions.member.1.SNSAction.TopicArn': inbound,
      'Rule.Actions.member.1.SNSAction.Encoding': 'Base64',
      ...Object.fromEntries(recipients.slice(0, 100).map((recipient, i) => [`Rule.Recipients.member.${i + 1}`, recipient])),
    };
    try {
      await aws.query('ses', 'CreateReceiptRule', '2010-12-01', { RuleSetName: names.ruleSet, ...rule });
    } catch (error) {
      if (!exists(error)) throw error;
      await aws.query('ses', 'UpdateReceiptRule', '2010-12-01', { RuleSetName: names.ruleSet, ...rule });
    }
    written = key;
  }

  async function addressInsights(addresses: readonly string[]): Promise<ValidationAnswer[]> {
    const out: ValidationAnswer[] = [];
    const queue = [...addresses];
    const until = performance.now() + ADDRESS_CHECKS_DEADLINE_MS;
    const worker = async () => {
      for (let address = queue.shift(); address !== undefined && performance.now() < until; address = queue.shift()) {
        try {
          out.push(insightOf(address, await aws.json('POST', '/v2/email/email-address-insights', { EmailAddress: address })));
        } catch (error) {
          report(error);
        }
      }
    };
    await Promise.all(Array.from({ length: Math.min(5, addresses.length) }, worker));
    return out;
  }

  return {
    sending,
    provider,
    receive,
    setUp,
    addressInsights,
    start() {
      let timer: ReturnType<typeof setTimeout> | null = null;
      let stopped = false;
      let wait = 15_000;
      const follow = () => {
        timer = setTimeout(() => {
          ownReplyDomains()
            .then(writeRule)
            .catch(report)
            .finally(() => {
              if (!stopped) follow();
            });
        }, 60_000);
        timer.unref();
      };
      const run = () => {
        setUp()
          .then(() => {
            if (settings.receiving === 'own' && !stopped) follow();
          })
          .catch((error: unknown) => {
            if (wait > 15_000) report(error);
            if (!stopped) {
              timer = setTimeout(run, wait);
              timer.unref();
              wait = Math.min(wait * 2, 10 * 60_000);
            }
          });
      };
      run();
      return {
        stop() {
          stopped = true;
          if (timer !== null) clearTimeout(timer);
        },
      };
    },
  };
}
