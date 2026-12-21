// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes } from 'node:crypto';
import { ProviderError, clientRefused, failure, json, list, obj, q, send, str, type Fetch, type Json } from './http.ts';
import { arrivedAt, textOf } from './mime.ts';
import { BACKFILL_DAYS, DAY_MS, type Grant, type MailProvider, type Pulled, type Watch } from './types.ts';

export interface MicrosoftApp {
  clientId: string;
  clientSecret: string;
  tenant?: string | undefined;
  redirectUri?: string | undefined;
  notificationUrl: string;
  lifecycleUrl?: string | undefined;
}

const GRAPH = 'https://graph.microsoft.com/v1.0';
const SCOPES = 'offline_access openid email User.Read Mail.ReadWrite Mail.Send';
const PREFER = 'IdType="ImmutableId", outlook.body-content-type="text", odata.maxpagesize=50';
const SUBSCRIPTION_MS = 3 * 86_400_000;
const PER_PULL = 200;
const HOUR = 3_600_000;
const FOLDERS = [
  { key: 'inbox', path: 'inbox', folder: 'inbox' },
  { key: 'sent', path: 'sentitems', folder: 'sent' },
] as const;
const UNDER_INBOX = 20;

type Folder = { path: string; folder: 'inbox' | 'sent' };

type FolderState = { next: string } | { delta: string } | { start: string };

interface Cursor {
  p: 'outlook';
  t: number;
  f: { inbox: FolderState; sent: FolderState; under?: Record<string, FolderState> };
}

const iso = (ms: number) => new Date(ms).toISOString();
const start = (path: string, from: number) => `${GRAPH}/me/mailFolders('${path}')/messages/delta?$filter=${q(`receivedDateTime ge ${iso(from)}`)}`;

function folderState(value: unknown): FolderState | null {
  const s = obj(value);
  for (const key of ['next', 'delta', 'start'] as const) {
    const url = str(s[key]);
    if (url?.startsWith(`${GRAPH}/`)) return { [key]: url } as FolderState;
  }
  return null;
}

function readCursor(cursor: string | null): Cursor | null {
  if (cursor === null) return null;
  try {
    const c = obj(JSON.parse(cursor));
    const f = obj(c['f']);
    const inbox = folderState(f['inbox']);
    const sent = folderState(f['sent']);
    if (c['p'] !== 'outlook' || typeof c['t'] !== 'number' || !inbox || !sent) return null;
    const under: Record<string, FolderState> = {};
    for (const [id, value] of Object.entries(obj(f['under']))) {
      const s = folderState(value);
      if (s) under[id] = s;
    }
    return { p: 'outlook', t: c['t'], f: { inbox, sent, under } };
  } catch {
    return null;
  }
}

const urlOf = (s: FolderState) => ('next' in s ? s.next : 'delta' in s ? s.delta : s.start);

function grantOf(body: Json): Grant {
  const access = str(body['access_token']);
  if (!access) throw new ProviderError('refused', 'Microsoft answered no access token');
  return {
    access,
    expiresInSeconds: Number(body['expires_in']) || 3600,
    refresh: str(body['refresh_token']) ?? null,
    scopes: (str(body['scope']) ?? '').split(/\s+/).filter(Boolean),
    idToken: str(body['id_token']) ?? null,
  };
}

const recipient = (address: string) => ({ emailAddress: { address } });
const addresses = (value: unknown) => list(value).flatMap((r) => {
  const a = str(obj(obj(r)['emailAddress'])['address']);
  return a ? [a.toLowerCase()] : [];
});

export function microsoftProvider(app: MicrosoftApp, fetch: Fetch): MailProvider {
  const token = `https://login.microsoftonline.com/${encodeURIComponent(app.tenant ?? 'common')}/oauth2/v2.0/token`;
  const form = (extra: Record<string, string>) => ({ client_id: app.clientId, client_secret: app.clientSecret, scope: SCOPES, ...extra });

  function mailOf(m: Json, folder: 'inbox' | 'sent', now: number): Pulled['mail'][number] | null {
    const id = str(m['id']);
    if (!id || m['@removed'] !== undefined || m['isDraft'] === true) return null;
    const body = obj(m['body']);
    const content = str(body['content']) ?? '';
    const html = str(body['contentType'])?.toLowerCase() === 'html';
    const messageId = str(m['internetMessageId']);
    const threadId = str(m['conversationId']);
    const cc = addresses(m['ccRecipients']);
    const bcc = addresses(m['bccRecipients']);
    const at = str(folder === 'sent' ? (m['sentDateTime'] ?? m['receivedDateTime']) : m['receivedDateTime']) ?? str(m['createdDateTime']) ?? iso(now);
    return {
      id,
      folder,
      from: str(obj(obj(m['from'])['emailAddress'])['address'])?.toLowerCase() ?? '',
      to: addresses(m['toRecipients']),
      ...(cc.length ? { cc } : {}),
      ...(bcc.length ? { bcc } : {}),
      subject: str(m['subject']) ?? '',
      text: html ? textOf(content) : content,
      html: html ? content : null,
      at: new Date(Number.isFinite(Date.parse(at)) ? arrivedAt(Date.parse(at), now) : now).toISOString(),
      ...(threadId ? { threadId } : {}),
      ...(messageId ? { messageId } : {}),
      matches: [`id:${id}`, ...(messageId ? [`mid:${messageId}`] : [])],
    };
  }

  async function underInbox(access: string, now: number): Promise<string[]> {
    const listed = await json(fetch, `${GRAPH}/me/mailFolders('inbox')/childFolders?$select=id&$top=${UNDER_INBOX}`, { token: access }, now, 'listing the folders under the Outlook Inbox');
    return list(listed['value']).flatMap((x) => str(obj(x)['id']) ?? []).slice(0, UNDER_INBOX);
  }

  async function folder(access: string, state: FolderState, which: Folder, c: Cursor, room: number, now: number): Promise<{ mail: Pulled['mail']; state: FolderState }> {
    const mail: Pulled['mail'] = [];
    let s = state;
    let recovered = false;
    for (;;) {
      let page: Json;
      try {
        page = await json(fetch, urlOf(s), { token: access, headers: { prefer: PREFER } }, now, `reading Outlook ${which.path}`);
      } catch (error) {
        if (error instanceof ProviderError && error.kind === 'gone' && !recovered) {
          recovered = true;
          s = { start: start(which.path, c.t - HOUR) };
          continue;
        }
        throw error;
      }
      for (const m of list(page['value'])) {
        const one = mailOf(obj(m), which.folder, now);
        if (one) mail.push(one);
      }
      const next = str(page['@odata.nextLink']);
      const delta = str(page['@odata.deltaLink']);
      if (next) {
        s = { next };
        if (mail.length >= room) return { mail, state: s };
        continue;
      }
      return { mail, state: delta ? { delta } : s };
    }
  }

  return {
    name: 'outlook',
    async exchange(code, now) {
      const answer = await send(fetch, token, { form: form({ grant_type: 'authorization_code', code, ...(app.redirectUri ? { redirect_uri: app.redirectUri } : {}) }) });
      if (answer.status === 400) throw new ProviderError('refused', 'Microsoft refused the sign-in: the code is not valid or has expired. Sign in again.', 400);
      if (answer.status < 200 || answer.status >= 300) throw failure(answer.status, answer.headers, answer.text, now, 'exchanging the Microsoft sign-in code');
      return grantOf(obj(JSON.parse(answer.text)));
    },
    async refresh(refreshToken, now) {
      const answer = await send(fetch, token, { form: form({ grant_type: 'refresh_token', refresh_token: refreshToken }) });
      if (answer.status === 400 && /invalid_grant/.test(answer.text)) throw new ProviderError('revoked', 'Microsoft withdrew the grant: the person must sign in again.', 400);
      const ours = clientRefused(answer.status, answer.text, 'refreshing the Microsoft access token');
      if (ours) throw ours;
      if (answer.status < 200 || answer.status >= 300) throw failure(answer.status, answer.headers, answer.text, now, 'refreshing the Microsoft access token');
      return grantOf(obj(JSON.parse(answer.text)));
    },
    async identify(access, _grant, now) {
      const me = await json(fetch, `${GRAPH}/me`, { token: access }, now, 'reading the Microsoft account');
      const address = (str(me['mail']) ?? str(me['userPrincipalName']) ?? '').toLowerCase();
      const userId = str(me['id']);
      if (!address || !userId) throw new ProviderError('refused', 'Microsoft gave no address for this mailbox');
      return { address, userId };
    },
    authorizeUrl({ state, redirectUri }) {
      const url = new URL(`https://login.microsoftonline.com/${encodeURIComponent(app.tenant ?? 'common')}/oauth2/v2.0/authorize`);
      url.search = new URLSearchParams({ client_id: app.clientId, redirect_uri: redirectUri, response_type: 'code', response_mode: 'query', scope: SCOPES, prompt: 'select_account', state }).toString();
      return url.toString();
    },
    allows(scopes) {
      const plain = scopes.map((s) => s.replace(/^https:\/\/graph\.microsoft\.com\//i, '').toLowerCase());
      return { read: plain.includes('mail.readwrite') || plain.includes('mail.read'), send: plain.includes('mail.send') };
    },
    async watch(access, current, now): Promise<Watch> {
      const until = now + SUBSCRIPTION_MS;
      if (current.id !== null) {
        try {
          await json(fetch, `${GRAPH}/subscriptions/${encodeURIComponent(current.id)}`, { token: access, method: 'PATCH', json: { expirationDateTime: iso(until) } }, now, 'renewing the Graph subscription');
          return { id: current.id, until, clientState: null };
        } catch (error) {
          if (!(error instanceof ProviderError) || error.kind !== 'gone') throw error;
        }
      }
      const clientState = randomBytes(24).toString('hex');
      const made = await json(
        fetch,
        `${GRAPH}/subscriptions`,
        {
          token: access,
          json: {
            changeType: 'created',
            notificationUrl: app.notificationUrl,
            ...(app.lifecycleUrl ? { lifecycleNotificationUrl: app.lifecycleUrl } : {}),
            resource: 'me/messages',
            expirationDateTime: iso(until),
            clientState,
          },
        },
        now,
        'subscribing to the Outlook mailbox',
      );
      const id = str(made['id']);
      if (!id) throw new ProviderError('refused', 'Graph made no subscription');
      return { id, until, clientState };
    },
    async unwatch(access, watchId, now) {
      if (watchId === null) return;
      try {
        await json(fetch, `${GRAPH}/subscriptions/${encodeURIComponent(watchId)}`, { token: access, method: 'DELETE' }, now, 'ending the Graph subscription');
      } catch (error) {
        if (!(error instanceof ProviderError) || error.kind !== 'gone') throw error;
      }
    },
    async revoke() {
    },
    async pull(access, cursor, now, backfillFrom) {
      const c = readCursor(cursor) ?? { p: 'outlook', t: now, f: { inbox: { start: start('inbox', backfillFrom) }, sent: { start: start('sentitems', backfillFrom) } } };
      const mail: Pulled['mail'] = [];
      const f = { ...c.f };
      for (const which of FOLDERS) {
        const room = PER_PULL - mail.length;
        if (room <= 0) break;
        const got = await folder(access, f[which.key], which, c, room, now);
        for (const item of got.mail) mail.push(item);
        f[which.key] = got.state;
      }
      const under: Record<string, FolderState> = {};
      for (const id of await underInbox(access, now)) {
        under[id] = c.f.under?.[id] ?? { start: start(id, now - BACKFILL_DAYS * DAY_MS) };
        const room = PER_PULL - mail.length;
        if (room <= 0) continue;
        const got = await folder(access, under[id], { path: id, folder: 'inbox' }, c, room, now);
        for (const item of got.mail) mail.push(item);
        under[id] = got.state;
      }
      f.under = under;
      const more = FOLDERS.some((which) => !('delta' in f[which.key])) || Object.values(under).some((s) => !('delta' in s));
      mail.sort((a, b) => Date.parse(a.at) - Date.parse(b.at));
      return { mail, cursor: JSON.stringify({ p: 'outlook', t: now, f } satisfies Cursor), more, backlog: more ? 1 : 0 };
    },
    async probe(access, cursor, now) {
      const c = readCursor(cursor);
      if (c === null) return true;
      if ((await underInbox(access, now)).some((id) => c.f.under?.[id] === undefined)) return true;
      const folders: [Folder, FolderState][] = [...FOLDERS.map((which): [Folder, FolderState] => [which, c.f[which.key]]), ...Object.entries(c.f.under ?? {}).map(([id, s]): [Folder, FolderState] => [{ path: id, folder: 'inbox' }, s])];
      for (const [which, s] of folders) {
        if (!('delta' in s)) return true;
        try {
          const page = await json(fetch, s.delta, { token: access, headers: { prefer: PREFER } }, now, `checking Outlook ${which.path}`);
          if (list(page['value']).some((m) => mailOf(obj(m), which.folder, now) !== null) || str(page['@odata.nextLink'])) return true;
        } catch (error) {
          if (error instanceof ProviderError && error.kind === 'gone') return true;
          throw error;
        }
      }
      return false;
    },
    async send(access, mail, hooks, now) {
      const body = mail.html ? { contentType: 'html', content: mail.html } : { contentType: 'text', content: mail.text };
      const message = {
        subject: mail.subject,
        body,
        toRecipients: [recipient(mail.to)],
        ...(mail.cc?.length ? { ccRecipients: mail.cc.map(recipient) } : {}),
        ...(mail.bcc?.length ? { bccRecipients: mail.bcc.map(recipient) } : {}),
        ...(mail.replyTo ? { replyTo: [recipient(mail.replyTo)] } : {}),
        ...(mail.media?.length
          ? { attachments: mail.media.map((m) => ({ '@odata.type': '#microsoft.graph.fileAttachment', name: m.fileName, contentType: m.contentType, contentBytes: m.contentBase64 })) }
          : {}),
      };
      const headers = { prefer: 'IdType="ImmutableId"' };
      let draft: Json | null = null;
      try {
        if (mail.answers) {
          try {
            draft = await json(fetch, `${GRAPH}/me/messages/${encodeURIComponent(mail.answers.providerId)}/createReply`, { token: access, headers, json: { message } }, now, 'drafting the Outlook reply');
          } catch (error) {
            if (!(error instanceof ProviderError) || error.kind !== 'gone') throw error;
          }
        }
        draft ??= await json(fetch, `${GRAPH}/me/messages`, { token: access, headers, json: message }, now, 'drafting the Outlook message');
      } catch (error) {
        if (error instanceof ProviderError) {
          if (error.kind === 'unauthorized') throw error;
          if (error.kind === 'rate-limited') return { status: 'throttled', ...(error.retryAfterMs === null ? {} : { retryAfterSeconds: Math.ceil(error.retryAfterMs / 1000) }) };
          if (error.kind === 'unavailable') return { status: 'not_written' };
          return { status: 'refused', reason: error.message, ...(error.status === null ? {} : { code: String(error.status) }) };
        }
        throw error;
      }
      const id = str(draft['id']);
      if (!id) return { status: 'refused', reason: 'Graph made no draft to send.' };
      const key = `id:${id}`;
      const allowed = hooks.mayWrite();
      if (allowed) await hooks.record(key);
      if (!allowed || !hooks.mayWrite()) {
        if (allowed) await hooks.discard(key);
        await send(fetch, `${GRAPH}/me/messages/${encodeURIComponent(id)}`, { token: access, method: 'DELETE' }).catch(() => undefined);
        return { status: 'not_written' };
      }
      let answer: Awaited<ReturnType<typeof send>>;
      try {
        answer = await send(fetch, `${GRAPH}/me/messages/${encodeURIComponent(id)}/send`, { token: access, method: 'POST', headers });
      } catch {
        return { status: 'uncertain' };
      }
      if (answer.status >= 200 && answer.status < 300) return { status: 'sent', providerId: id };
      const failed = failure(answer.status, answer.headers, answer.text, now, 'sending through Outlook');
      if (failed.kind === 'unauthorized') throw failed;
      if (failed.kind === 'rate-limited') return { status: 'throttled', ...(failed.retryAfterMs === null ? {} : { retryAfterSeconds: Math.ceil(failed.retryAfterMs / 1000) }) };
      if (failed.kind === 'unavailable') return { status: 'uncertain' };
      return { status: 'refused', reason: failed.message, code: String(answer.status) };
    },
  };
}
