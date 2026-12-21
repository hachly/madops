// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createSign, randomUUID } from 'node:crypto';
import type { SesOptions, SesSettings } from '@mados/email';
import selfsigned from 'selfsigned';

type AwsTransport = NonNullable<SesOptions['transport']>;
type AwsCall = Parameters<AwsTransport>[0];
type AwsOutcome = Awaited<ReturnType<AwsTransport>>;

export const AWS_REGION = 'us-east-1';
export const AWS_ACCOUNT = '123456789012';
export const SES_PREFIX = 'mados';
export const SES_HOOK_BASE = 'https://hooks.mados.test';

const SNS_HOST = `sns.${AWS_REGION}.amazonaws.com`;
const STS_HOST = `sts.${AWS_REGION}.amazonaws.com`;
const SES_HOST = `email.${AWS_REGION}.amazonaws.com`;
export const INBOUND_BUCKET = 'mados-ses-inbound-test';
const S3_HOST = `${INBOUND_BUCKET}.s3.${AWS_REGION}.amazonaws.com`;
const CERT_FILE = 'SimpleNotificationService-0123456789abcdef0123456789abcdef.pem';
const GLOBAL_CERT_FILE = 'SimpleNotificationService-fedcba9876543210fedcba9876543210.pem';

export type SnsMessage = Record<string, string>;

export interface FakeAwsCall {
  host: string;
  method: string;
  path: string;
  action: string | null;
  body: string;
  written: boolean;
}

export interface SnsSignOptions {
  topic?: 'events' | 'inbound' | (string & {});
  signedBy?: 'sns' | 'forger';
  certificate?: 'regional' | 'global';
  version?: '1' | '2';
  fields?: Readonly<Record<string, string>>;
}

type EndpointPost = (url: string, init: { method: string; headers: Record<string, string>; body: string }) => Promise<Response>;

export interface SnsAnswer {
  status: number;
  body: string;
  retryAfter: string | null;
}

export interface FakeAws {
  readonly settings: SesSettings & { readonly inboundBucket: string };
  readonly hookBase: string;
  readonly transport: AwsTransport;
  readonly calls: FakeAwsCall[];
  readonly sent: { id: string; request: Record<string, unknown> }[];
  down(on: boolean): void;
  sesFails(error: { status: number; code: string } | null): void;
  ses: {
    identity(domain: string): { verified: boolean; dkim: 'PENDING' | 'SUCCESS' | 'FAILED'; tenants: string[] } | null;
    confirm(domain: string): void;
    giveUp(domain: string): void;
  };
  sns: {
    readonly topics: { readonly events: string; readonly inbound: string };
    sign(message: string, options?: SnsSignOptions): Promise<SnsMessage>;
    post(message: SnsMessage, options?: { type?: string; host?: string }): Promise<SnsAnswer>;
    publish(message: string, options?: SnsSignOptions): Promise<SnsAnswer & { message: SnsMessage }>;
  };
  readonly notices: { connection: string; payload: string; status: number; answer: string }[];
  readonly refused: string[];
  readonly s3: InboundStore;
  bindEndpoint(post: EndpointPost): void;
}

export interface InboundStore {
  readonly bucket: string;
  put(key: string, raw: Buffer): void;
  has(key: string): boolean;
}

export function sesEvent(
  type: 'Send' | 'Delivery' | 'DeliveryDelay' | 'Bounce' | 'Complaint' | 'Open' | 'Click',
  mail: { messageId: string; subAccountId?: string; ref?: string; to?: readonly string[] },
  detail: Readonly<Record<string, unknown>> = {},
): string {
  const at = new Date().toISOString();
  const tags: Record<string, string[]> = {};
  if (mail.subAccountId !== undefined) tags['mados-sub-account'] = [mail.subAccountId];
  if (mail.ref !== undefined) tags['mados-ref'] = [mail.ref];
  return JSON.stringify({
    eventType: type,
    mail: { messageId: mail.messageId, timestamp: at, destination: [...(mail.to ?? [])], tags },
    [type.charAt(0).toLowerCase() + type.slice(1)]: { timestamp: at, ...detail },
  });
}

export function sesReceived(
  mail: { from: string; recipients: readonly string[]; to?: readonly string[]; subject: string; text: string; spam?: boolean; headers?: Readonly<Record<string, string>>; raw?: Buffer },
  stored?: InboundStore,
): string {
  const at = new Date().toISOString();
  const to = mail.to ?? mail.recipients;
  const raw = [
    `From: ${mail.from}`,
    `To: ${to.join(', ')}`,
    `Subject: ${mail.subject}`,
    `Message-ID: <${randomUUID()}@mail.example.org>`,
    `Date: ${new Date().toUTCString()}`,
    ...Object.entries(mail.headers ?? {}).map(([name, value]) => `${name}: ${value}`),
    'MIME-Version: 1.0',
    'Content-Type: text/plain; charset=utf-8',
    'Content-Transfer-Encoding: 8bit',
    '',
    mail.text,
    '',
  ].join('\r\n');
  const pass = { status: 'PASS' };
  const bytes = mail.raw ?? Buffer.from(raw, 'utf8');
  const messageId = randomUUID().replace(/-/g, '');
  const key = `inbound/${messageId}`;
  stored?.put(key, bytes);
  return JSON.stringify({
    notificationType: 'Received',
    mail: { timestamp: at, source: mail.from, messageId, destination: [...mail.recipients], headersTruncated: false, commonHeaders: { from: [mail.from], to: [...to], subject: mail.subject } },
    receipt: {
      timestamp: at,
      processingTimeMillis: 12,
      recipients: [...mail.recipients],
      spamVerdict: { status: mail.spam === true ? 'FAIL' : 'PASS' },
      virusVerdict: pass,
      spfVerdict: pass,
      dkimVerdict: pass,
      dmarcVerdict: pass,
      action: stored
        ? { type: 'S3', topicArn: `arn:aws:sns:${AWS_REGION}:${AWS_ACCOUNT}:${SES_PREFIX}-ses-inbound`, bucketName: stored.bucket, objectKey: key }
        : { type: 'SNS', topicArn: `arn:aws:sns:${AWS_REGION}:${AWS_ACCOUNT}:${SES_PREFIX}-ses-inbound`, encoding: 'BASE64' },
    },
    ...(stored ? {} : { content: bytes.toString('base64') }),
  });
}

interface Pem {
  key: string;
  cert: string;
}

async function certificate(name: string): Promise<Pem> {
  const made = await selfsigned.generate([{ name: 'commonName', value: name }], {
    keyType: 'rsa',
    keySize: 2048,
    algorithm: 'sha256',
    extensions: [{ name: 'subjectAltName', altNames: [{ type: 2 as const, value: name }] }],
  });
  return { key: made.private, cert: made.cert };
}

function stringToSign(m: SnsMessage): string {
  const names = m['Type'] === 'Notification' ? ['Message', 'MessageId', 'Subject', 'Timestamp', 'TopicArn', 'Type'] : ['Message', 'MessageId', 'SubscribeURL', 'Timestamp', 'Token', 'TopicArn', 'Type'];
  return names
    .filter((name) => m[name] !== undefined)
    .map((name) => `${name}\n${m[name] ?? ''}\n`)
    .join('');
}

export function createFakeAws(now: () => number = Date.now): FakeAws {
  const calls: FakeAwsCall[] = [];
  const sent: FakeAws['sent'] = [];
  const notices: FakeAws['notices'] = [];
  const refused: string[] = [];
  const identities = new Map<string, { verified: boolean; dkim: 'PENDING' | 'SUCCESS' | 'FAILED' }>();
  const tenants = new Map<string, Set<string>>();
  let isDown = false;
  let sesError: { status: number; code: string } | null = null;
  let endpoint: EndpointPost | null = null;
  let keys: Promise<{ sns: Pem; forger: Pem }> | null = null;
  const pems = () => (keys ??= Promise.all([certificate(SNS_HOST), certificate(SNS_HOST)]).then(([sns, forger]) => ({ sns, forger })));
  let globalKey: Promise<Pem> | null = null;
  const globalPem = () => (globalKey ??= certificate('sns.amazonaws.com'));

  const topics = { events: `arn:aws:sns:${AWS_REGION}:${AWS_ACCOUNT}:${SES_PREFIX}-ses-events`, inbound: `arn:aws:sns:${AWS_REGION}:${AWS_ACCOUNT}:${SES_PREFIX}-ses-inbound` };
  const answer = (status: number, body: string, headers: Record<string, string> = {}): AwsOutcome => ({ kind: 'answered', answer: { status, headers, body } });
  const json = (body: unknown) => answer(200, JSON.stringify(body));
  const jsonError = (status: number, code: string, message: string) => answer(status, JSON.stringify({ message }), { 'x-amzn-errortype': code });
  const identityOut = (found: { verified: boolean; dkim: string }) => ({ IdentityType: 'DOMAIN', VerifiedForSendingStatus: found.verified, DkimAttributes: { SigningEnabled: true, Status: found.dkim, SigningAttributesOrigin: 'EXTERNAL' } });
  const read = (body: string): Record<string, unknown> => {
    try {
      const value = JSON.parse(body) as unknown;
      return value !== null && typeof value === 'object' && !Array.isArray(value) ? (value as Record<string, unknown>) : {};
    } catch {
      return {};
    }
  };

  function ses(call: AwsCall, body: string): AwsOutcome {
    if (sesError) return jsonError(sesError.status, sesError.code, `SES answered ${sesError.code}`);
    const input = read(body);
    if (call.path === '/v2/email/identities' && call.method === 'POST') {
      const domain = String(input['EmailIdentity']).toLowerCase();
      if (identities.has(domain)) return jsonError(409, 'AlreadyExistsException', `Email identity ${domain} already exists.`);
      const made = { verified: false, dkim: 'PENDING' as const };
      identities.set(domain, made);
      return json(identityOut(made));
    }
    const named = /^\/v2\/email\/identities\/([^/]+)(\/dkim\/signing)?$/.exec(call.path);
    if (named) {
      const found = identities.get(decodeURIComponent(named[1] ?? '').toLowerCase());
      if (!found) return jsonError(404, 'NotFoundException', 'Email identity does not exist.');
      if (named[2] === undefined) return json(identityOut(found));
      found.dkim = 'PENDING';
      return json({ DkimStatus: 'PENDING', DkimTokens: [] });
    }
    if (call.path === '/v2/email/tenants' && call.method === 'POST') {
      const name = String(input['TenantName']);
      if (tenants.has(name)) return jsonError(409, 'AlreadyExistsException', `Tenant ${name} already exists.`);
      tenants.set(name, new Set());
      return json({ TenantName: name });
    }
    if (call.path === '/v2/email/tenants/resources' && call.method === 'POST') {
      const holds = tenants.get(String(input['TenantName']));
      const resource = String(input['ResourceArn']);
      const domain = /:identity\/(.+)$/.exec(resource)?.[1];
      if (!holds || (domain !== undefined && !identities.has(domain))) return jsonError(404, 'NotFoundException', 'The tenant or the resource does not exist.');
      if (holds.has(resource)) return jsonError(409, 'AlreadyExistsException', 'The resource is already associated with the tenant.');
      holds.add(resource);
      return json({});
    }
    if (call.path === '/v2/email/outbound-emails' && call.method === 'POST') {
      const id = `ses-${randomUUID()}`;
      sent.push({ id, request: input });
      return json({ MessageId: id });
    }
    return call.path === '/' ? answer(200, '<Response/>') : json({});
  }

  async function sns(call: AwsCall, action: string | null): Promise<AwsOutcome> {
    if (call.method === 'GET') return call.path === `/${CERT_FILE}` ? answer(200, (await pems()).sns.cert) : call.path === `/${GLOBAL_CERT_FILE}` ? answer(200, (await globalPem()).cert) : answer(404, 'Not Found');
    if (action === 'CreateTopic') {
      const name = new URLSearchParams(call.body.toString('utf8')).get('Name') ?? '';
      return answer(200, `<CreateTopicResponse><CreateTopicResult><TopicArn>arn:aws:sns:${AWS_REGION}:${AWS_ACCOUNT}:${name}</TopicArn></CreateTopicResult></CreateTopicResponse>`);
    }
    if (action === 'ConfirmSubscription') return answer(200, '<ConfirmSubscriptionResponse><ConfirmSubscriptionResult><SubscriptionArn>arn:aws:sns:subscription</SubscriptionArn></ConfirmSubscriptionResult></ConfirmSubscriptionResponse>');
    return answer(200, '<Response/>');
  }

  const objects = new Map<string, Buffer>();
  const s3: InboundStore = { bucket: INBOUND_BUCKET, put: (key, raw) => objects.set(key, raw), has: (key) => objects.has(key) };
  function object(call: AwsCall): AwsOutcome {
    const found = call.method === 'GET' ? objects.get(call.path.slice(1)) : undefined;
    if (!call.headers['x-amz-content-sha256']) return answer(400, '<Error><Code>InvalidRequest</Code><Message>Missing x-amz-content-sha256</Message></Error>');
    if (!found) return answer(404, '<Error><Code>NoSuchKey</Code><Message>The specified key does not exist.</Message></Error>');
    return { kind: 'answered', answer: { status: 200, headers: { 'content-type': 'application/octet-stream' }, body: found.toString('latin1'), bodyBase64: found.toString('base64') } as AwsOutcome extends { answer: infer A } ? A : never };
  }

  const transport: AwsTransport = async (call) => {
    const body = call.body.toString('utf8');
    const action = call.path === '/' ? new URLSearchParams(body).get('Action') : null;
    const written = !isDown && (call.mayWrite === undefined || call.mayWrite());
    calls.push({ host: call.host, method: call.method, path: call.path, action, body, written });
    if (!written) return { kind: 'not_written' };
    if (call.host === STS_HOST) return answer(200, `<GetCallerIdentityResponse><GetCallerIdentityResult><Account>${AWS_ACCOUNT}</Account></GetCallerIdentityResult></GetCallerIdentityResponse>`);
    if (call.host === SNS_HOST) return sns(call, action);
    if (call.host === SES_HOST) return ses(call, body);
    if (call.host === S3_HOST) return object(call);
    return answer(404, 'Not Found');
  };

  const sign: FakeAws['sns']['sign'] = async (message, options = {}) => {
    const topic = options.topic === undefined || options.topic === 'events' ? topics.events : options.topic === 'inbound' ? topics.inbound : options.topic;
    const m: SnsMessage = {
      Type: 'Notification',
      MessageId: randomUUID(),
      TopicArn: topic,
      Message: message,
      Timestamp: new Date(now()).toISOString(),
      SignatureVersion: options.version ?? '1',
      SigningCertURL: `https://${SNS_HOST}/${options.certificate === 'global' ? GLOBAL_CERT_FILE : CERT_FILE}`,
      ...options.fields,
    };
    const made = await pems();
    const key = options.signedBy === 'forger' ? made.forger.key : options.certificate === 'global' ? (await globalPem()).key : made.sns.key;
    m['Signature'] = createSign(m['SignatureVersion'] === '1' ? 'RSA-SHA1' : 'RSA-SHA256')
      .update(stringToSign(m), 'utf8')
      .sign(key, 'base64');
    return m;
  };
  const post: FakeAws['sns']['post'] = async (message, options = {}) => {
    if (!endpoint) throw new Error("the harness serves no SNS endpoint: boot with `ses: true`, which composes our SES adapter and binds the fake SNS to it");
    const response = await endpoint(`https://${options.host ?? new URL(SES_HOOK_BASE).host}/ses/sns`, {
      method: 'POST',
      headers: { 'content-type': 'text/plain; charset=UTF-8', 'x-amz-sns-message-type': options.type ?? message['Type'] ?? 'Notification', 'user-agent': 'Amazon Simple Notification Service Agent' },
      body: JSON.stringify(message),
    });
    return { status: response.status, body: await response.text(), retryAfter: response.headers.get('retry-after') };
  };

  return {
    settings: {
      region: AWS_REGION,
      credentials: { accessKeyId: 'AKIDEXAMPLE', secretAccessKey: 'wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY' },
      prefix: SES_PREFIX,
      dkimPrivateKey: 'MIIBharnesskey',
      receiving: true,
      inboundBucket: INBOUND_BUCKET,
    },
    hookBase: SES_HOOK_BASE,
    transport,
    calls,
    sent,
    down(on) {
      isDown = on;
    },
    sesFails(error) {
      sesError = error;
    },
    ses: {
      identity(domain) {
        const found = identities.get(domain.toLowerCase());
        if (!found) return null;
        const arn = `:identity/${domain.toLowerCase()}`;
        return { ...found, tenants: [...tenants].filter(([, holds]) => [...holds].some((resource) => resource.endsWith(arn))).map(([name]) => name) };
      },
      confirm(domain) {
        identities.set(domain.toLowerCase(), { verified: true, dkim: 'SUCCESS' });
      },
      giveUp(domain) {
        identities.set(domain.toLowerCase(), { verified: false, dkim: 'FAILED' });
      },
    },
    sns: {
      topics,
      sign,
      post,
      async publish(message, options) {
        const signed = await sign(message, options);
        return { ...(await post(signed)), message: signed };
      },
    },
    notices,
    refused,
    s3,
    bindEndpoint(next) {
      endpoint = next;
    },
  };
}
