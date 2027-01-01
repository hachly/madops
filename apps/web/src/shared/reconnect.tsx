// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button } from '@mados/ui';
import { RefreshCw } from 'lucide-react';
import { useMemo, useState } from 'react';
import { AppLink } from '../account/parts.tsx';
import { useApi } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey, Translate } from '../i18n/translator.ts';
import { useSettingsChange } from '../settings/access.tsx';
import { mayShow, useMay } from './may.tsx';
import { approvalOf } from './sign-in-window.ts';
import { BusyIcon, CONNECTING, useSignInWait, type SignInPhase } from './sign-in-wait.tsx';

export type Connection = 'connected' | 'needs-reconnecting' | 'disconnected';

export const META_SIGN_IN = new Set(['whatsapp', 'facebook', 'instagram']);
export const CHANNEL_READS = ['channel-accounts.list', 'channels.list', 'channel-accounts.get', 'needs-attention.list'] as const;
export const SOCIAL_READS = ['social-accounts.list', 'social-accounts.get', 'social-accounts.invites.list', 'needs-attention.list'] as const;

const TONE = { connected: 'success', 'needs-reconnecting': 'danger', disconnected: 'neutral' } as const;

export function channelConnection(status: string): Connection {
  return status === 'healthy' ? 'connected' : status === 'disconnected' ? 'disconnected' : 'needs-reconnecting';
}

export function socialConnection(status: string): Connection {
  return status === 'connected' ? 'connected' : status === 'disconnected' ? 'disconnected' : 'needs-reconnecting';
}

export function ConnectionBadge({ connection }: { connection: Connection }) {
  const { t } = useApp();
  return (
    <Badge tone={TONE[connection]} data-connection={connection} data-testid="connection-state">
      {t(`connections.state.${connection}` as MessageKey)}
    </Badge>
  );
}

export class SignInUnavailable extends Error {}

export interface Waiting {
  target: string;
  problem: string | null;
  asksPin?: boolean;
}

export function signingInHint(t: Translate, phase: SignInPhase | null): string {
  return t(phase === 'connecting' ? CONNECTING : 'messaging.channels.signingInHint');
}

export function useMetaSignIn(onUnavailable: (channel: string) => void) {
  const { t } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const [waiting, setWaiting] = useState<Waiting | null>(null);
  const wait = useSignInWait();

  const begin = async (channel: string, pin?: string) => {
    setWaiting({ target: channel, problem: null });
    const outcome = await wait.signIn({
      name: 'mados-meta-sign-in',
      type: 'meta-sign-in',
      ask: async () => {
        const link = await api.call('channel-accounts.sign-in-link', { channel });
        const approval = link.available && link.url !== null ? approvalOf(link.url) : null;
        if (approval === null) throw new SignInUnavailable();
        return approval;
      },
      accept: (data) => data['channel'] === channel,
      onBlocked: () => setWaiting({ target: channel, problem: t('messaging.channels.popupBlocked') }),
    });
    if (outcome === null) return;
    if (outcome.kind === 'closed') return setWaiting((now) => (now?.problem ? now : null));
    if (outcome.kind === 'failed') {
      if (outcome.error instanceof SignInUnavailable) {
        setWaiting(null);
        return onUnavailable(channel);
      }
      return setWaiting({ target: channel, problem: outcome.error instanceof ToolCallError ? outcome.error.message : String(outcome.error) });
    }
    if (outcome.kind === 'refused') return setWaiting({ target: channel, problem: t('messaging.channels.signInNotFinished') });
    const extra = (name: string): Record<string, string> => {
      const value = outcome.data[name];
      return typeof value === 'string' && value !== '' ? { [name]: value } : {};
    };
    const credentials: Record<string, string> = { code: outcome.code, state: outcome.state, ...extra('wabaId'), ...extra('phoneNumberId'), ...(pin ? { pin } : {}) };
    const live = wait.connect();
    const done = await change({
      tool: 'channel-accounts.connect',
      input: { channel, credentials, includeLinked: channel !== 'whatsapp' },
      done: (r) => (r.connected.some((account) => account.standing?.pinSet) ? t('messaging.whatsapp.connectedWithPin') : t('messaging.channels.connected', { count: r.connected.length })),
      apply: (r) =>
        api.cache.update<ToolOutput<'channel-accounts.list'>>('channel-accounts.list', (data, input) =>
          'channel' in input ? data : { ...data, channelAccounts: [...data.channelAccounts.filter((a) => !r.connected.some((c) => c.id === a.id)), ...r.connected] },
        ),
      refresh: CHANNEL_READS,
      onError: (error) => {
        if (live()) setWaiting({ target: channel, problem: error.message, asksPin: error.fieldMessage('credentials.pin') !== null });
        return live();
      },
    });
    if (!live()) return;
    wait.rest();
    if (done.ok) setWaiting(null);
  };
  const cancel = () => {
    wait.stop();
    setWaiting(null);
  };
  return { waiting, phase: wait.phase, busy: wait.busy, start: (...asked: Parameters<typeof begin>) => void begin(...asked), cancel };
}

export function useSocialSignIn() {
  const { t } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const [waiting, setWaiting] = useState<Waiting | null>(null);
  const wait = useSignInWait();

  const begin = async (network: string, elsewhere?: () => void) => {
    setWaiting({ target: network, problem: null });
    const outcome = await wait.signIn({
      name: 'mados-social-sign-in',
      type: 'social-sign-in',
      ask: async () => {
        const url = (await api.call('social-accounts.connect', { network })).signInUrl;
        const approval = url ? approvalOf(url) : null;
        if (!url || !approval) throw new SignInUnavailable(t('marketing.accounts.signInFailed', { reason: '' }));
        return approval;
      },
      accept: (data) => data['network'] === network,
      onBlocked: () => setWaiting({ target: network, problem: t('messaging.channels.popupBlocked') }),
    });
    if (outcome === null) return;
    if (outcome.kind === 'closed') return setWaiting((now) => (now?.problem ? now : null));
    if (outcome.kind === 'failed') {
      if (outcome.error instanceof SignInUnavailable && elsewhere) {
        setWaiting(null);
        return elsewhere();
      }
      return setWaiting({ target: network, problem: outcome.error instanceof Error ? outcome.error.message : String(outcome.error) });
    }
    if (outcome.kind === 'refused') return setWaiting({ target: network, problem: t('marketing.accounts.signInFailed', { reason: outcome.reason ?? '' }) });
    const live = wait.connect();
    const done = await change({
      tool: 'social-accounts.connect',
      input: { network, code: outcome.code, state: outcome.state },
      manage: true,
      done: (r) => t('marketing.accounts.connected', { count: r.accounts.length }),
      refresh: SOCIAL_READS,
      onError: (error) => {
        if (live()) setWaiting({ target: network, problem: error.message });
        return live();
      },
    });
    if (!live()) return;
    wait.rest();
    if (done.ok) setWaiting(null);
  };
  const cancel = () => {
    wait.stop();
    setWaiting(null);
  };
  return { waiting, phase: wait.phase, busy: wait.busy, start: (...asked: Parameters<typeof begin>) => void begin(...asked), cancel };
}

const CONNECT = 'channel-accounts.connect';

export function reconnectPage(channel: string, id: string): string {
  if (channel === 'sms' || channel === 'mms' || channel === 'call') return 'settings/phone-numbers';
  if (channel === 'live-chat') return 'settings/live-chat';
  if (channel === 'email') return 'settings/email';
  return `settings/channels?reconnect=${id}`;
}

export function ReconnectLine({ account, subAccountId }: { account: { id: string; name: string; channel: string; status: string; statusReason: string | null }; subAccountId: string | undefined }) {
  const { t } = useApp();
  const tools = useMemo(() => [CONNECT], []);
  const { may, probe } = useMay(tools);
  const meta = useMetaSignIn(() => undefined);
  const connection = channelConnection(account.status);
  if (connection === 'connected') return null;
  const allowed = may !== undefined && mayShow(may, CONNECT);
  const said = connection === 'disconnected' ? t('connections.wasDisconnected', { name: account.name }) : t('connections.needsToReconnect', { name: account.name });
  return (
    <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-small text-warning" data-testid="account-warning" data-connection={connection}>
      {probe}
      <span>
        {said}
        {account.statusReason ? ` ${account.statusReason}` : ''}
        {may !== undefined && !allowed ? ` ${t('connections.askAdmin')}` : ''}
      </span>
      {allowed && META_SIGN_IN.has(account.channel) ? (
        <Button size="sm" variant="secondary" disabled={meta.busy} onClick={() => meta.start(account.channel)} aria-busy={meta.busy || undefined} data-testid="account-reconnect">
          <BusyIcon busy={meta.busy} icon={RefreshCw} />
          {t('connections.reconnect')}
        </Button>
      ) : allowed && subAccountId ? (
        <AppLink href={`/s/${subAccountId}/${reconnectPage(account.channel, account.id)}`} className="text-text-accent underline" data-testid="account-reconnect">
          {t('connections.reconnect')}
        </AppLink>
      ) : null}
      {meta.waiting ? <span className={meta.waiting.problem ? 'text-danger' : 'text-text-muted'}>{meta.waiting.problem ?? signingInHint(t, meta.phase)}</span> : null}
    </div>
  );
}
