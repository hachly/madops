// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AddressInfo } from 'node:net';
import { createSmtp, smtpFromEnv, type SmtpSettings } from '@mados/email';
import type { SendRequest } from '@mados/engine';
import selfsigned from 'selfsigned';
import { SMTPServer, type SMTPServerSession } from 'smtp-server';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

interface Received {
  mailFrom: string;
  rcptTo: string[];
  raw: string;
}

type Mode = 'take' | 'refuse-recipients' | 'later' | 'cut';

let server: SMTPServer;
let port = 0;
let mode: Mode = 'take';
const received: Received[] = [];
const system = { query: () => Promise.resolve({ rows: [] }) } as unknown as Parameters<typeof createSmtp>[0]['system'];

const withCode = (message: string, responseCode: number) => Object.assign(new Error(message), { responseCode });

beforeAll(async () => {
  server = new SMTPServer({
    authOptional: true,
    allowInsecureAuth: true,
    disabledCommands: ['STARTTLS'],
    logger: false,
    onAuth(auth, _session, callback) {
      if (auth.username === 'sender' && auth.password === 'right') callback(null, { user: 'sender' });
      else callback(withCode('Invalid username or password', 535));
    },
    onRcptTo(_address, _session, callback) {
      if (mode === 'refuse-recipients') callback(withCode('No such user here', 550));
      else callback();
    },
    onData(stream, session: SMTPServerSession, callback) {
      const chunks: Buffer[] = [];
      stream.on('data', (chunk: Buffer) => chunks.push(chunk));
      stream.on('end', () => {
        if (mode === 'cut') {
          (server as unknown as { connections: Set<{ _socket: { destroy(): void } }> }).connections.forEach((c) => c._socket.destroy());
          return;
        }
        if (mode === 'later') {
          callback(withCode('Try again later', 451));
          return;
        }
        received.push({
          mailFrom: session.envelope.mailFrom === false ? '' : session.envelope.mailFrom.address,
          rcptTo: session.envelope.rcptTo.map((r) => r.address),
          raw: Buffer.concat(chunks).toString('utf8'),
        });
        callback();
      });
    },
  });
  server.on('error', () => undefined);
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', () => resolve()));
  port = (server.server.address() as AddressInfo).port;
});

afterAll(async () => {
  await new Promise<void>((resolve) => server.close(() => resolve()));
});

function settings(overrides: Partial<SmtpSettings> = {}): SmtpSettings {
  const parsed = smtpFromEnv({ MADOS_SMTP_HOST: '127.0.0.1', MADOS_SMTP_PORT: String(port), MADOS_SMTP_TLS: 'off', MADOS_SMTP_USER: 'sender', MADOS_SMTP_PASSWORD: 'right', MADOS_SMTP_FROM: 'No-Reply@Example.com' });
  if (parsed === null) throw new Error('SMTP settings parsed as off');
  return { ...parsed, ...overrides };
}

const email = (ref: string, extra: Partial<SendRequest> = {}): SendRequest => ({
  ref,
  channel: 'email',
  to: 'pat@example.org',
  cc: ['copy@example.org'],
  bcc: ['blind@example.org'],
  from: 'sales@acme.example',
  fromName: 'Acme Plumbing',
  subject: 'Your booking',
  body: 'See you on Tuesday.',
  html: '<p>See you on Tuesday.</p>',
  purpose: 'transactional',
  headers: { 'List-Unsubscribe': '<https://links.example.com/u/abc>', From: 'someone@elsewhere.example', 'X-Bad\r\nInjected': 'value' },
  media: [{ fileName: 'notes.txt', contentType: 'text/plain', contentBase64: Buffer.from('bring the key').toString('base64') }],
  ...extra,
});

const options = (mayWrite = () => true) => ({ timeoutMs: 10_000, mayWrite });

describe('plain SMTP sending', () => {
  it('sends from MADOS_SMTP_FROM under the app name, the app address as Reply-To, blind copies in the envelope only', async () => {
    mode = 'take';
    const smtp = createSmtp({ settings: settings(), system });
    const before = received.length;
    const result = await smtp.provider.send(email('8d1d2a8e-6c1f-4bde-9c43-6f0a4c8b2f10'), options());
    expect(result).toEqual({ status: 'sent', providerId: '<8d1d2a8e-6c1f-4bde-9c43-6f0a4c8b2f10@example.com>' });
    const got = received[before];
    expect(got?.mailFrom).toBe('no-reply@example.com');
    expect(got?.rcptTo).toEqual(['pat@example.org', 'copy@example.org', 'blind@example.org']);
    const head = got?.raw.split('\r\n\r\n')[0] ?? '';
    expect(head).toMatch(/^From: Acme Plumbing <no-reply@example\.com>$/m);
    expect(head).toMatch(/^Reply-To: sales@acme\.example$/m);
    expect(head).toMatch(/^Cc: copy@example\.org$/m);
    expect(head).toMatch(/^List-Unsubscribe: <https:\/\/links\.example\.com\/u\/abc>$/m);
    expect(head).not.toMatch(/blind@example\.org|someone@elsewhere|Injected/);
    expect(got?.raw).toContain('filename=notes.txt');
    expect(await smtp.provider.lookup('8d1d2a8e-6c1f-4bde-9c43-6f0a4c8b2f10')).toEqual({ providerId: '<8d1d2a8e-6c1f-4bde-9c43-6f0a4c8b2f10@example.com>' });
  });

  it('names no Reply-To for a no-reply sender', async () => {
    mode = 'take';
    const smtp = createSmtp({ settings: settings(), system });
    const before = received.length;
    expect((await smtp.provider.send(email('platform:one', { from: 'no-reply@brand.example', cc: [], bcc: [] }), options())).status).toBe('sent');
    expect(received[before]?.raw.split('\r\n\r\n')[0]).not.toMatch(/^Reply-To:/m);
  });

  it('never names a tracked reply address, which only SES receives at', async () => {
    mode = 'take';
    const smtp = createSmtp({ settings: settings(), system });
    const before = received.length;
    const replyTo = 'r-8d1d2a8e6c1f4bde9c436f0a4c8b2f11@reply.mail.example.net';
    expect((await smtp.provider.send(email('ref-tracked', { replyTo, cc: [], bcc: [] }), options())).status).toBe('sent');
    const head = received[before]?.raw.split('\r\n\r\n')[0] ?? '';
    expect(head).toMatch(/^Reply-To: sales@acme\.example$/m);
    expect(head).not.toContain('reply.mail.example.net');
  });

  it('writes nothing when mayWrite says no', async () => {
    mode = 'take';
    const smtp = createSmtp({ settings: settings(), system });
    const before = received.length;
    expect(await smtp.provider.send(email('ref-not-written'), options(() => false))).toEqual({ status: 'not_written' });
    expect(received.length).toBe(before);
    expect(await smtp.provider.lookup('ref-not-written')).toBe(false);
  });

  it('takes the server at its word: 550 refused, 451 for now, 535 our sign-in', async () => {
    const smtp = createSmtp({ settings: settings(), system });
    mode = 'refuse-recipients';
    expect(await smtp.provider.send(email('ref-550', { cc: [], bcc: [] }), options())).toMatchObject({ status: 'refused', code: '550' });
    mode = 'later';
    expect(await smtp.provider.send(email('ref-451'), options())).toMatchObject({ status: 'unavailable' });
    expect(await smtp.provider.lookup('ref-451')).toBe(false);
    mode = 'take';
    const reported: unknown[] = [];
    const wrong = createSmtp({ settings: settings({ auth: { user: 'sender', pass: 'wrong' } }), system, onError: (e) => reported.push(e) });
    expect(await wrong.provider.send(email('ref-535'), options())).toMatchObject({ status: 'refused', code: '535' });
    expect(reported).toHaveLength(1);
  });

  it('answers uncertain when the connection is cut after the content went, and the lookup cannot confirm it', async () => {
    mode = 'cut';
    const smtp = createSmtp({ settings: settings(), system });
    expect(await smtp.provider.send(email('ref-cut'), options())).toEqual({ status: 'uncertain' });
    expect(await smtp.provider.lookup('ref-cut')).toEqual({ unknown: true });
    mode = 'take';
  });

  it('answers unavailable when the server cannot be reached', async () => {
    const smtp = createSmtp({ settings: settings({ port: 1 }), system });
    expect(await smtp.provider.send(email('ref-closed'), options())).toMatchObject({ status: 'unavailable' });
  });
});

describe('SMTP over TLS', () => {
  async function tlsServer(kind: 'starttls' | 'tls' | 'none'): Promise<{ server: SMTPServer; port: number; ca: string; secured: boolean[] }> {
    const made = await selfsigned.generate([{ name: 'commonName', value: 'localhost' }], { keyType: 'rsa', keySize: 2048, algorithm: 'sha256', extensions: [{ name: 'subjectAltName', altNames: [{ type: 2 as const, value: 'localhost' }] }] });
    const secured: boolean[] = [];
    const tls = new SMTPServer({
      secure: kind === 'tls',
      key: made.private,
      cert: made.cert,
      authOptional: true,
      ...(kind === 'none' ? { disabledCommands: ['STARTTLS'], hideSTARTTLS: true } : {}),
      logger: false,
      onData(stream, session, callback) {
        stream.resume();
        stream.on('end', () => {
          secured.push(session.secure);
          callback();
        });
      },
    });
    tls.on('error', () => undefined);
    await new Promise<void>((resolve) => tls.listen(0, '127.0.0.1', () => resolve()));
    return { server: tls, port: (tls.server.address() as AddressInfo).port, ca: made.cert, secured };
  }

  it('sends over STARTTLS by default and over TLS from the first byte, checking the certificate, and never in clear when STARTTLS is required', async () => {
    for (const [kind, mode] of [['starttls', undefined], ['tls', 'tls']] as const) {
      const at = await tlsServer(kind);
      try {
        const parsed = smtpFromEnv({ MADOS_SMTP_HOST: 'localhost', MADOS_SMTP_PORT: String(at.port), ...(mode ? { MADOS_SMTP_TLS: mode } : {}), MADOS_SMTP_FROM: 'no-reply@example.com' });
        if (parsed === null) throw new Error('SMTP settings parsed as off');
        expect(parsed.tls).toBe(kind);
        const smtp = createSmtp({ settings: parsed, system, ca: at.ca });
        expect(await smtp.provider.send(email(`ref-${kind}`, { cc: [], bcc: [] }), options())).toMatchObject({ status: 'sent' });
        expect(at.secured).toEqual([true]);
        const untrusted = createSmtp({ settings: parsed, system });
        expect(await untrusted.provider.send(email(`ref-${kind}-untrusted`, { cc: [], bcc: [] }), options())).toMatchObject({ status: 'unavailable' });
        expect(at.secured).toEqual([true]);
      } finally {
        await new Promise<void>((resolve) => at.server.close(() => resolve()));
      }
    }
    const clear = await tlsServer('none');
    try {
      const parsed = smtpFromEnv({ MADOS_SMTP_HOST: 'localhost', MADOS_SMTP_PORT: String(clear.port), MADOS_SMTP_FROM: 'no-reply@example.com' });
      if (parsed === null) throw new Error('SMTP settings parsed as off');
      const smtp = createSmtp({ settings: parsed, system, ca: clear.ca });
      expect(await smtp.provider.send(email('ref-no-starttls', { cc: [], bcc: [] }), options())).toMatchObject({ status: 'unavailable' });
      expect(clear.secured).toEqual([]);
    } finally {
      await new Promise<void>((resolve) => clear.server.close(() => resolve()));
    }
  });
});

describe('SMTP settings', () => {
  it('is off without a host, and refuses settings that cannot work', () => {
    expect(smtpFromEnv({})).toBeNull();
    expect(smtpFromEnv({ MADOS_SMTP_HOST: '' })).toBeNull();
    expect(() => smtpFromEnv({ MADOS_SMTP_HOST: 'mail.example.com' })).toThrow(/MADOS_SMTP_FROM/);
    expect(() => smtpFromEnv({ MADOS_SMTP_HOST: 'mail.example.com', MADOS_SMTP_FROM: 'a@example.com', MADOS_SMTP_USER: 'u' })).toThrow(/together/);
    expect(() => smtpFromEnv({ MADOS_SMTP_HOST: 'mail.example.com', MADOS_SMTP_FROM: 'a@example.com', MADOS_SMTP_TLS: 'yes' })).toThrow(/MADOS_SMTP_TLS/);
    expect(() => smtpFromEnv({ MADOS_SMTP_HOST: 'mail.example.com', MADOS_SMTP_FROM: 'not an address' })).toThrow(/MADOS_SMTP_FROM/);
    expect(() => smtpFromEnv({ MADOS_SMTP_HOST: 'mail.example.com', MADOS_SMTP_FROM: 'a@example.com', MADOS_SMTP_PORT: '70000' })).toThrow(/MADOS_SMTP_PORT/);
  });

  it('secures the connection by default: STARTTLS on 587, TLS on 465', () => {
    expect(smtpFromEnv({ MADOS_SMTP_HOST: 'mail.example.com', MADOS_SMTP_FROM: 'a@example.com' })).toMatchObject({ port: 587, tls: 'starttls', auth: null });
    expect(smtpFromEnv({ MADOS_SMTP_HOST: 'mail.example.com', MADOS_SMTP_FROM: 'a@example.com', MADOS_SMTP_PORT: '465' })).toMatchObject({ port: 465, tls: 'tls' });
  });
});
