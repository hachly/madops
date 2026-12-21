// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Readable } from 'node:stream';
import type { LookupResult, SendOptions, SendProvider, SendRequest, SendResult } from '@mados/engine';
import type SMTPConnection from 'nodemailer/lib/smtp-connection';
import type { Pool } from 'pg';
import { sentLookup } from '../ses/ses.ts';
import type { SmtpSettings } from './env.ts';

export const SMTP_TIMEOUT_MS = 30_000;

export interface SmtpOptions {
  settings: SmtpSettings;
  system: Pick<Pool, 'query'>;
  now?: () => number;
  onError?: (error: unknown) => void;
  ca?: string;
}

export interface Smtp {
  provider: SendProvider;
  from: string;
}

interface SmtpError {
  code?: unknown;
  responseCode?: unknown;
  command?: unknown;
  message?: unknown;
}

const OWN_HEADERS = new Set(['from', 'sender', 'to', 'cc', 'bcc', 'reply-to', 'subject', 'message-id', 'date', 'mime-version', 'content-type', 'content-transfer-encoding', 'return-path', 'in-reply-to', 'references', 'authorization']);
const TRACKED_REPLY = /^r-[0-9a-f]{32}@/i;
const REMEMBERED_MS = 24 * 3_600_000;
const CREDENTIALS_REFUSED = 'our SMTP sign-in was not accepted';
const TLS_CODES = /^(ETLS|ERR_TLS_|CERT_|DEPTH_ZERO_SELF_SIGNED_CERT|SELF_SIGNED_CERT_IN_CHAIN|UNABLE_TO_(GET|VERIFY)_|ERR_SSL_)/;

class TimedOut extends Error {}

type Kept = 'sending' | 'taken' | 'uncertain';

const textOf = (error: unknown): string => {
  const message = (error as SmtpError | null)?.message;
  return typeof message === 'string' ? message : String(error);
};

const idPart = (ref: string): string => ref.replace(/[^A-Za-z0-9!#$%&'*+/=?^_`{|}~.-]/g, '-').replace(/^\.+|\.+$/g, '') || 'mados';

function step<T>(connection: SMTPConnection, run: (done: (error: Error | null | undefined, value?: T) => void) => void): Promise<T | undefined> {
  return new Promise((resolve, reject) => {
    const off = () => {
      connection.removeListener('error', failed);
      connection.removeListener('end', ended);
    };
    const failed = (error: unknown) => {
      off();
      reject(error instanceof Error ? error : new Error(String(error)));
    };
    const ended = () => {
      off();
      reject(Object.assign(new Error('The SMTP server closed the connection.'), { code: 'ECONNECTION' }));
    };
    connection.once('error', failed);
    connection.once('end', ended);
    run((error, value) => {
      off();
      if (error) reject(error);
      else resolve(value);
    });
  });
}

export function createSmtp(options: SmtpOptions): Smtp {
  const { settings } = options;
  const now = options.now ?? Date.now;
  const report = options.onError ?? (() => undefined);
  const fromDomain = settings.from.slice(settings.from.lastIndexOf('@') + 1);
  const { system } = options;
  const settled = sentLookup(system);
  const keep = async (ref: string, messageId: string): Promise<void> => {
    await system.query(
      `INSERT INTO public.email_smtp_sends (ref, message_id, state) VALUES ($1, $2, 'sending')
       ON CONFLICT (ref) DO UPDATE SET message_id = EXCLUDED.message_id, state = 'sending', at = now()`,
      [ref, messageId],
    );
  };
  const mark = async (ref: string, state: Exclude<Kept, 'sending'> | null): Promise<void> => {
    try {
      if (state === null) await system.query('DELETE FROM public.email_smtp_sends WHERE ref = $1', [ref]);
      else await system.query('UPDATE public.email_smtp_sends SET state = $2 WHERE ref = $1', [ref, state]);
    } catch (error) {
      report(error);
    }
  };

  const receipts = new Map<string, { result: LookupResult; at: number }>();
  const remember = (ref: string, result: LookupResult) => {
    const at = now();
    for (const [key, kept] of receipts) {
      if (at - kept.at <= REMEMBERED_MS) break;
      receipts.delete(key);
    }
    receipts.delete(ref);
    receipts.set(ref, { result, at });
  };

  async function connect(timeoutMs: number): Promise<SMTPConnection> {
    const { default: SMTPConnection } = await import('nodemailer/lib/smtp-connection');
    const connection = new SMTPConnection({
      host: settings.host,
      port: settings.port,
      secure: settings.tls === 'tls',
      requireTLS: settings.tls === 'starttls',
      ignoreTLS: settings.tls === 'off',
      connectionTimeout: Math.min(timeoutMs, 30_000),
      greetingTimeout: Math.min(timeoutMs, 16_000),
      socketTimeout: Math.min(timeoutMs, 60_000),
      logger: false,
      ...(options.ca === undefined ? {} : { tls: { ca: options.ca } }),
    });
    connection.on('error', () => undefined);
    return connection;
  }

  async function compose(request: SendRequest, messageId: string): Promise<Buffer> {
    const chosen = (request.from ?? '').trim().toLowerCase();
    const named = request.replyTo === undefined || TRACKED_REPLY.test(request.replyTo) ? undefined : request.replyTo;
    const replyTo = named ?? (chosen === '' || chosen === settings.from || /^no-?reply@/.test(chosen) ? undefined : chosen);
    const headers = Object.entries(request.headers ?? {})
      .filter(([name]) => /^[A-Za-z0-9-]+$/.test(name) && !OWN_HEADERS.has(name.toLowerCase()))
      .map(([key, value]) => ({ key, value }));
    const html = request.html;
    const { default: MailComposer } = await import('nodemailer/lib/mail-composer');
    const mail = new MailComposer({
      from: request.fromName ? { name: request.fromName, address: settings.from } : settings.from,
      to: request.to,
      ...(request.cc?.length ? { cc: [...request.cc] } : {}),
      ...(replyTo === undefined ? {} : { replyTo }),
      subject: request.subject ?? '',
      ...(request.body !== '' || !html ? { text: request.body } : {}),
      ...(html ? { html } : {}),
      ...(request.media?.length ? { attachments: request.media.map((file) => ({ filename: file.fileName, contentType: file.contentType, content: Buffer.from(file.contentBase64, 'base64') })) } : {}),
      headers,
      messageId,
      date: new Date(now()),
      disableFileAccess: true,
      disableUrlAccess: true,
      xMailer: false,
    });
    return mail.compile().build();
  }

  function outcome(error: unknown, ref: string, asked: boolean, streamed: boolean): SendResult {
    const e = (error ?? {}) as SmtpError;
    const reply = typeof e.responseCode === 'number' ? e.responseCode : null;
    const code = typeof e.code === 'string' ? e.code : '';
    const reason = textOf(error);
    if (reply === 535 || reply === 534 || reply === 530 || code === 'EAUTH' || code === 'ENOAUTH') {
      report(new Error(`the SMTP server refused our sign-in: ${reason}`));
      return { status: 'refused', reason: CREDENTIALS_REFUSED, code: reply === null ? code : String(reply) };
    }
    if (!asked && (TLS_CODES.test(code) || /STARTTLS|certificate|altnames|self[- ]signed/i.test(reason))) {
      report(new Error(`the SMTP server could not be reached securely: ${reason}`));
      return { status: 'unavailable', retryAfterSeconds: 60, reason: `The SMTP server could not be reached securely: ${reason}` };
    }
    if (reply !== null && reply >= 400) {
      receipts.delete(ref);
      if (reply < 500) return { status: 'unavailable', retryAfterSeconds: 60, reason: `The SMTP server could not take it for now: ${reason}` };
      return { status: 'refused', reason: `The SMTP server refused it: ${reason}`, code: String(reply) };
    }
    if (!asked) return error instanceof TimedOut ? { status: 'not_written' } : { status: 'unavailable', retryAfterSeconds: 60, reason: `The SMTP server could not be reached: ${reason}` };
    return streamed ? { status: 'uncertain' } : { status: 'unavailable', retryAfterSeconds: 60, reason: `The SMTP server stopped answering: ${reason}` };
  }

  const provider: SendProvider = {
    async send(request: SendRequest, sendOptions: SendOptions): Promise<SendResult> {
      if (request.channel !== 'email') return { status: 'refused', reason: `SMTP sends email, not ${request.channel}.` };
      if (!(request.from ?? '').includes('@')) return { status: 'refused', reason: 'Not sent: it names no sender address.' };
      if (request.media?.some((file) => file.contentBase64 === '')) return { status: 'refused', reason: 'Not sent: an attachment carries no content.' };
      const messageId = `<${idPart(request.ref)}@${fromDomain}>`;
      let raw: Buffer;
      try {
        raw = await compose(request, messageId);
      } catch (error) {
        report(error);
        return { status: 'refused', reason: `Not sent: it could not be put together as an email: ${textOf(error)}` };
      }
      const recipients = [request.to, ...(request.cc ?? []), ...(request.bcc ?? [])];
      const limitMs = Math.max(1_000, sendOptions.timeoutMs - 500);
      const connection = await connect(limitMs);
      let timer: NodeJS.Timeout | undefined;
      const timedOut = new Promise<never>((_resolve, reject) => {
        timer = setTimeout(() => reject(new TimedOut(`no answer within ${limitMs} ms`)), limitMs);
      });
      const within = <T>(promise: Promise<T>): Promise<T> => Promise.race([promise, timedOut]);
      let asked = false;
      let sent = false;
      const content: { kept: Promise<boolean> | null; streamed: boolean; over: boolean } = { kept: null, streamed: false, over: false };
      let result: SendResult;
      try {
        await within(step(connection, (done) => connection.connect(done)));
        if (settings.auth !== null) {
          const auth = settings.auth;
          await within(step<boolean>(connection, (done) => connection.login({ user: auth.user, pass: auth.pass }, done)));
        }
        if (!sendOptions.mayWrite()) return { status: 'not_written' };
        asked = true;
        const body = new Readable({
          read() {
            if (content.kept !== null) return;
            content.kept = keep(request.ref, messageId).then(
              () => {
                if (content.over) return true;
                content.streamed = true;
                this.push(raw);
                this.push(null);
                return true;
              },
              (error: unknown) => {
                report(error);
                if (!content.over) this.destroy(new Error('it could not be written down before its content went'));
                return false;
              },
            );
          },
        });
        await within(step(connection, (done) => connection.send({ from: settings.from, to: recipients }, body, done)));
        sent = true;
        remember(request.ref, { providerId: messageId });
        result = { status: 'sent', providerId: messageId };
      } catch (error) {
        result = outcome(error, request.ref, asked, content.streamed);
      } finally {
        content.over = true;
        clearTimeout(timer);
        if (sent) connection.quit();
        else connection.close();
      }
      if (content.kept === null) return result;
      if (!(await content.kept)) return { status: 'unavailable', retryAfterSeconds: 60, reason: 'Not sent: it could not be recorded before its content went.' };
      if (!content.streamed) await mark(request.ref, null);
      else if (result.status === 'sent') await mark(request.ref, 'taken');
      else if (result.status === 'uncertain') {
        remember(request.ref, { unknown: true });
        await mark(request.ref, 'uncertain');
      } else await mark(request.ref, null);
      return result;
    },
    async lookup(ref: string): Promise<LookupResult> {
      const known = receipts.get(ref);
      if (known !== undefined) return known.result;
      try {
        const { rows } = await system.query<{ message_id: string; state: Kept }>('SELECT message_id, state FROM public.email_smtp_sends WHERE ref = $1', [ref]);
        const row = rows[0];
        if (row !== undefined) return row.state === 'taken' ? { providerId: row.message_id } : { unknown: true };
      } catch {
        return null;
      }
      return settled(ref);
    },
    timeoutMs: SMTP_TIMEOUT_MS,
    retryWithoutReceipt: true,
  };

  return { provider, from: settings.from };
}
