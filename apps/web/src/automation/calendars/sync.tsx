// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Label, Menu, MenuContent, MenuItem, MenuTrigger, Notice, Skeleton, Switch } from '@mados/ui';
import { CalendarSync, ChevronDown, Plus, TriangleAlert, Video } from 'lucide-react';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey, Translate } from '../../i18n/translator.ts';
import { fromZonedInput } from '../../i18n/format.ts';
import { ReadError, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard } from '../../settings/section.tsx';
import { openSignInWindow, type SignInWindow } from '../../shared/sign-in-window.ts';
import { googleFeatureOf, useGoogleDisclosure } from '../../shared/google-disclosure.tsx';
import type { Clash, Connection } from './types.ts';

const SYNC_READS = ['calendars.connections.list', 'calendars.clashes.list', 'calendars.bookings.list'] as const;

type Connecting = { provider: string; kind: 'calendar' | 'video'; problem: string | null; blockedUrl: string | null };

const PROVIDER_NAMES: Readonly<Partial<Record<string, MessageKey>>> = {
  google: 'calendars.sync.provider.google',
  outlook: 'calendars.sync.provider.outlook',
  icloud: 'calendars.sync.provider.icloud',
  'google-meet': 'calendars.sync.provider.google-meet',
  teams: 'calendars.sync.provider.teams',
  zoom: 'calendars.sync.provider.zoom',
};

export function providerName(t: Translate, provider: string): string {
  const key = PROVIDER_NAMES[provider];
  return key === undefined ? provider : t(key);
}

function providerLabel(t: Translate, provider: string, kind: 'calendar' | 'video'): string {
  const key = PROVIDER_NAMES[provider];
  return key === undefined ? t(`calendars.sync.kind.${kind}` as MessageKey, { provider }) : t(key);
}

function useConnect() {
  const { t } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const [connecting, setConnecting] = useState<Connecting | null>(null);
  const open = useRef<SignInWindow | null>(null);
  useEffect(() => () => open.current?.cancel(), []);

  const start = (provider: string, kind: 'calendar' | 'video') => {
    open.current?.cancel();
    setConnecting({ provider, kind, problem: null, blockedUrl: null });
    const signIn = openSignInWindow({
      name: 'mados-calendar-approval',
      type: 'calendar-sign-in',
      ask: () => api.call('calendars.connections.approval', { provider, kind }),
      onBlocked: (url) => setConnecting((now) => (now ? { ...now, blockedUrl: url } : now)),
    });
    open.current = signIn;
    void signIn.result.then(async (outcome) => {
      if (open.current !== signIn) return;
      open.current = null;
      if (outcome.kind === 'closed') return setConnecting((now) => (now?.problem ? now : null));
      if (outcome.kind === 'failed') return setConnecting({ provider, kind, problem: outcome.error instanceof ToolCallError ? outcome.error.message : String(outcome.error), blockedUrl: null });
      if (outcome.kind === 'refused') return setConnecting({ provider, kind, problem: outcome.reason ?? t('calendars.sync.noCode'), blockedUrl: null });
      const done = await change({
        tool: 'calendars.connections.connect',
        input: { provider, kind, code: outcome.code, state: outcome.state },
        manage: false,
        done: () => t('calendars.sync.connected', { provider: providerName(t, provider) }),
        refresh: SYNC_READS,
        onError: (error) => {
          setConnecting({ provider, kind, problem: error.message, blockedUrl: null });
          return true;
        },
      });
      if (done.ok) setConnecting(null);
    });
  };
  return { connecting, start, dismiss: () => setConnecting(null) };
}

export function CalendarConnections({ header }: { header: (actions: ReactNode) => ReactNode }) {
  const { t } = useApp();
  const connections = useToolQuery('calendars.connections.list', {});
  const clashes = useToolQuery('calendars.clashes.list', { status: 'open' });
  const live = (connections.data?.connections ?? []).filter((c) => c.status !== 'disconnected');
  const startable = (connections.data?.providers ?? []).filter((p) => p.approval);
  const { connecting, start: startNow, dismiss } = useConnect();
  const disclosure = useGoogleDisclosure();
  const start = (provider: string, kind: 'calendar' | 'video') => disclosure.ask(googleFeatureOf(provider), () => startNow(provider, kind));
  const scheduling = startable.find(p => p.includesGoogleMeet);
  const meetOf = (c: Connection) => (c.provider === 'google' && c.kind === 'calendar' ? live.find((m) => m.provider === 'google-meet' && m.userId === c.userId) ?? null : null);
  const shown = live.filter((c) => !(c.provider === 'google-meet' && live.some((g) => g.provider === 'google' && g.kind === 'calendar' && g.userId === c.userId)));
  const connectButton =
    startable.length === 0 ? null : (
      <Menu>
        <MenuTrigger asChild>
          <Button variant="primary" disabled={connecting !== null && connecting.problem === null} data-testid="calendar-connect">
            <Icon icon={Plus} size="sm" />
            {t('calendars.sync.connect')}
            <Icon icon={ChevronDown} size="sm" />
          </Button>
        </MenuTrigger>
        <MenuContent align="end">
          {startable.map((p) => (
            <MenuItem key={`${p.kind}-${p.name}`} onSelect={() => start(p.name, p.kind)} data-testid={`calendar-connect-${p.name}`}>
              <Icon icon={p.kind === 'video' ? Video : CalendarSync} size="sm" className="text-text-muted" />
              {p.includesGoogleMeet ? t('calendars.sync.googleScheduling') : providerLabel(t, p.name, p.kind)}
            </MenuItem>
          ))}
        </MenuContent>
      </Menu>
    );
  return (
    <>
      {header(<>{scheduling && <Button variant="primary" disabled={connecting !== null && connecting.problem === null} onClick={() => start(scheduling.name, scheduling.kind)} data-testid="connect-google-scheduling">{t('calendars.sync.googleScheduling')}</Button>}{connectButton}</>)}
      <div className="flex max-w-200 flex-col gap-6" data-testid="calendar-sync">
      {connecting ? <ConnectingNotice connecting={connecting} onDismiss={dismiss} /> : null}
      {disclosure.dialog}
      {connections.data && startable.length === 0 && (connections.data.providers ?? []).length === 0 ? (
        <Notice tone="info" title={t('calendars.sync.noProviders')} data-testid="calendar-no-providers" />
      ) : null}
      {clashes.data && clashes.data.clashes.length > 0 ? (
        <section className="flex flex-col gap-3" aria-labelledby="clashes-title">
          <h3 id="clashes-title" className="text-heading text-text">
            {t('calendars.sync.clashes', { count: clashes.data.clashes.length })}
          </h3>
          {clashes.data.clashes.map((c) => (
            <ClashCard key={c.id} clash={c} />
          ))}
        </section>
      ) : null}
      {connections.error ? <ReadError error={connections.error} onRetry={() => void connections.refresh()} /> : null}
      {!connections.data && !connections.error ? <Skeleton className="h-24 w-full" /> : null}
      {shown.map((c) => {
        const meet = meetOf(c);
        const again = meet && scheduling ? scheduling : startable.find((p) => p.name === c.provider && p.kind === c.kind);
        return <ConnectionCard key={c.id} connection={c} meet={meet} canSignIn={again !== undefined} onSignIn={() => (again ? start(again.name, again.kind) : undefined)} />;
      })}
      </div>
    </>
  );
}

function ConnectingNotice({ connecting, onDismiss }: { connecting: Connecting; onDismiss: () => void }) {
  const { t } = useApp();
  if (connecting.problem !== null) {
    return (
      <Notice
        tone="danger"
        title={t('calendars.sync.notConnected', { provider: providerName(t, connecting.provider) })}
        description={connecting.problem}
        data-testid="calendar-connect-problem"
        action={
          <Button size="sm" variant="ghost" onClick={onDismiss}>
            {t('calendars.sync.dismiss')}
          </Button>
        }
      />
    );
  }
  return (
    <Notice
      tone="info"
      title={t('calendars.sync.waiting', { provider: providerName(t, connecting.provider) })}
      description={connecting.blockedUrl === null ? t('calendars.sync.waitingDescription') : t('calendars.sync.blocked')}
      data-testid="calendar-connect-waiting"
      action={
        connecting.blockedUrl === null ? undefined : (
          <Button asChild size="sm">
            <a href={connecting.blockedUrl} target="mados-calendar-approval" rel="opener">
              {t('calendars.sync.openApproval')}
            </a>
          </Button>
        )
      }
    />
  );
}

function ConnectionCard({ connection, meet, canSignIn, onSignIn }: { connection: Connection; meet: Connection | null; canSignIn: boolean; onSignIn: () => void }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const update = (calendarId: string, next: { blocks?: boolean; receivesBookings?: boolean }) =>
    void change({
      tool: 'calendars.connections.update',
      input: {
        id: connection.id,
        calendars: connection.calendars.map((c) => ({
          id: c.id,
          blocks: c.id === calendarId && next.blocks !== undefined ? next.blocks : c.blocks,
          receivesBookings: next.receivesBookings === undefined ? c.receivesBookings : c.id === calendarId ? next.receivesBookings : next.receivesBookings ? false : c.receivesBookings,
        })),
      },
      manage: false,
      done: () => t('calendars.sync.saved'),
      refresh: SYNC_READS,
    });
  const broken = connection.status === 'broken' || meet?.status === 'broken';
  const disconnect = async () => {
    for (const one of [connection, ...(meet ? [meet] : [])]) {
      const done = await change({ tool: 'calendars.connections.disconnect', input: { id: one.id }, manage: false, done: () => t('calendars.sync.disconnected', { provider: providerName(t, one.provider) }), refresh: SYNC_READS });
      if (!done.ok) return;
    }
  };
  const synced = connection.lastSyncedAt ? t('calendars.sync.lastSynced', { when: format.dateTime(new Date(connection.lastSyncedAt)) }) : t('calendars.sync.neverSynced');
  return (
    <SettingsCard
      data-testid="calendar-connection"
      data-provider={connection.provider}
      title={providerLabel(t, connection.provider, connection.kind)}
      description={meet ? `${synced} · ${t('calendars.sync.withMeet')}` : synced}
      aside={
        <>
          {broken && canSignIn ? (
            <Button size="sm" variant="primary" onClick={onSignIn} data-testid="calendar-sign-in-again">
              {t('connections.reconnect')}
            </Button>
          ) : null}
          <Button size="sm" variant="ghost" onClick={() => void disconnect()} data-testid="calendar-disconnect">
            {broken ? t('connections.remove') : t('calendars.sync.disconnect')}
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-3 px-6 py-3">
        {broken ? <Notice tone="warning" title={t('calendars.sync.broken')} description={connection.kind === 'video' && !meet ? t('calendars.sync.brokenVideoDescription') : t('calendars.sync.brokenDescription')} /> : null}
        {connection.withoutLink.length > 0 ? <Notice tone="warning" title={t('calendars.sync.withoutLink', { count: connection.withoutLink.length })} description={connection.withoutLink.map((b) => `${b.calendar} ${format.dateTime(new Date(b.start))}`).join(', ')} /> : null}
        {connection.calendars.length > 0 ? (
          <ul className="flex flex-col divide-y divide-border">
            {connection.calendars.map((c) => (
              <li key={c.id} className="flex flex-wrap items-center justify-between gap-3 py-2" data-testid="outside-calendar">
                <span className="min-w-0 basis-full truncate text-body text-text sm:flex-1 sm:basis-auto">{c.name}</span>
                <span className="flex items-center gap-2">
                  <Switch id={`blocks-${c.id}`} checked={c.blocks} onCheckedChange={(v) => update(c.id, { blocks: v })} />
                  <Label htmlFor={`blocks-${c.id}`}>{t('calendars.sync.blocks')}</Label>
                </span>
                <span className="flex items-center gap-2">
                  <Switch id={`receives-${c.id}`} checked={c.receivesBookings} onCheckedChange={(v) => update(c.id, { receivesBookings: v })} />
                  <Label htmlFor={`receives-${c.id}`}>{t('calendars.sync.receives')}</Label>
                </span>
              </li>
            ))}
          </ul>
        ) : null}
      </div>
    </SettingsCard>
  );
}

function ClashCard({ clash }: { clash: Clash }) {
  const { t, prefs } = useApp();
  const { change } = useSettingsChange();
  const [moving, setMoving] = useState(false);
  const [when, setWhen] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const resolve = (fix: Clash['fixes'][number], start?: string) => {
    setError(null);
    void change({
      tool: 'calendars.clashes.resolve',
      input: { id: clash.id, fix, ...(start ? { start } : {}) },
      manage: false,
      done: () => t(`calendars.sync.resolved.${fix}` as MessageKey),
      refresh: SYNC_READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
  };
  return (
    <SettingsCard data-testid="calendar-clash">
      <div className="flex flex-col gap-3 px-6 py-4">
        <div className="flex items-start gap-2">
          <Icon icon={TriangleAlert} size="sm" className="mt-0.5 shrink-0 text-warning" />
          <p className="text-body text-text">{clash.message}</p>
        </div>
        {error ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error.message} /> : null}
        <div className="flex flex-wrap items-center gap-2">
          {clash.fixes.includes('reschedule') ? (
            moving ? (
              <>
                <Input type="datetime-local" className="w-56" aria-label={t('calendars.sync.newTime')} value={when} onChange={(e) => setWhen(e.target.value)} />
                <Button size="sm" variant="primary" disabled={fromZonedInput(when, prefs.timeZone) === null} onClick={() => resolve('reschedule', fromZonedInput(when, prefs.timeZone) ?? undefined)} data-testid="clash-move">
                  {t('calendars.sync.move')}
                </Button>
              </>
            ) : (
              <Button size="sm" onClick={() => setMoving(true)} data-testid="clash-reschedule">
                {t('calendars.sync.fix.reschedule')}
              </Button>
            )
          ) : null}
          {clash.fixes.includes('cancel') ? (
            <Button size="sm" variant="ghost" onClick={() => resolve('cancel')} data-testid="clash-cancel">
              {t('calendars.sync.fix.cancel')}
            </Button>
          ) : null}
          {clash.fixes.includes('keep-both') ? (
            <Button size="sm" variant="ghost" onClick={() => resolve('keep-both')} data-testid="clash-keep">
              {t('calendars.sync.fix.keep-both')}
            </Button>
          ) : null}
        </div>
      </div>
    </SettingsCard>
  );
}
