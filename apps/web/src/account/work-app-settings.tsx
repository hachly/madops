// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, EmptyState, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton } from '@mados/ui';
import { useNavigate, useSearch } from '@tanstack/react-router';
import { Plus } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { ReadError, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { SettingsCard, SettingsCardBody, SettingsField, SettingsSearch, SettingsSection } from '../settings/section.tsx';
import { BusyIcon, CONNECTING, useSignInWait } from '../shared/sign-in-wait.tsx';
import { ProjectMatches } from './project-matches.tsx';
import { offered, picksPlaces, placesOf, type PickedApp, type PlaceKey, type WorkApp, type WorkAppRead } from './work-apps.ts';

type Connection = WorkAppRead['connections'][number];

const SEARCH_FROM = 9;

type Connecting = { problem: string | null; blockedUrl: string | null; waiting: boolean };

export function WorkAppSection({ app }: { app: WorkApp }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const asked: { connect?: unknown } = useSearch({ strict: false });
  const api = useApi();
  const { change } = useSettingsChange();
  const connections = useToolQuery(`${app.id}.connections.list`, {});
  const [opened, setOpen] = useState(asked.connect !== undefined);
  const [places, setPlaces] = useState('');
  const [connecting, setConnecting] = useState<Connecting | null>(null);
  const [stillThere, setStillThere] = useState<string | null>(null);
  const wait = useSignInWait();
  const picked = app.chosen?.in?.(places) ?? null;

  const close = () => {
    setOpen(false);
    if (asked.connect !== undefined) void navigate({ to: '.', search: {}, replace: true });
  };

  const start = async () => {
    const chosen = picked;
    setConnecting({ problem: null, blockedUrl: null, waiting: true });
    const outcome = await wait.signIn({
      name: `mados-${app.id}-approval`,
      type: `${app.id}-sign-in`,
      ask: () => api.call(`${app.id}.connections.approval`, {}),
      onBlocked: (url) => setConnecting((now) => (now ? { ...now, blockedUrl: url } : now)),
    });
    if (outcome === null) return;
    if (outcome.kind === 'closed') return setConnecting(null);
    if (outcome.kind === 'failed') return setConnecting({ problem: outcome.error instanceof ToolCallError ? outcome.error.message : String(outcome.error), blockedUrl: null, waiting: false });
    if (outcome.kind === 'refused') return setConnecting({ problem: outcome.reason ?? t(`${app.id}.noCode`), blockedUrl: null, waiting: false });
    const live = wait.connect();
    const done = await change({
      tool: `${app.id}.connections.create`,
      input: { code: outcome.code, state: outcome.state, ...(app.chosen?.in && chosen ? { [app.chosen.key]: chosen } : {}) },
      undoable: false,
      done: (made) => t(`${app.id}.connected`, { workspace: made.workspaceName ?? made.workspace }),
      refresh: [`${app.id}.connections.list`, ...(picksPlaces(app) ? ([`${app.id}.connections.places`] as const) : []), ...(app.id === 'notion' ? (['notion.databases.list'] as const) : [])],
      onError: (error) => {
        if (live()) setConnecting({ problem: error.message, blockedUrl: null, waiting: false });
        return live();
      },
    });
    if (!live()) return;
    wait.rest();
    if (done.ok) {
      setConnecting(null);
      close();
      setPlaces('');
    }
  };

  const live = (connections.data?.connections ?? []).filter((c) => c.status !== 'disconnected');
  const available = connections.data?.available !== false;
  const open = opened && available;
  return (
    <SettingsSection width="form" data-testid={`${app.id}-settings`}>
      <SectionHeader
        title={t(`settings.section.${app.id}`)}
        actions={
          open || !available ? null : (
            <Button variant="primary" onClick={() => setOpen(true)} data-testid={`${app.id}-connect`}>
              <Icon icon={Plus} size="sm" />
              {t(`${app.id}.connect`)}
            </Button>
          )
        }
      />
      {open ? (
        <SettingsCard
          title={t(`${app.id}.connectTitle`)}
          footer={
            <>
              <Button variant="ghost" onClick={() => { wait.stop(); setConnecting(null); close(); }}>
                {t(`${app.id}.cancel`)}
              </Button>
              <Button variant="primary" disabled={picked?.length === 0 || wait.busy} aria-busy={wait.busy || undefined} onClick={() => void start()} data-testid={`${app.id}-approve`}>
                <BusyIcon busy={wait.busy} />
                {t(`${app.id}.continue`)}
              </Button>
            </>
          }
        >
          <SettingsCardBody>
            {app.chosen?.in ? (
              <SettingsField label={t('slack.channels')} htmlFor={`${app.id}-channels`} hint={t('slack.channelsHint')}>
                <Input id={`${app.id}-channels`} value={places} placeholder={t('slack.channelsPlaceholder')} onChange={(e) => setPlaces(e.target.value)} data-testid={`${app.id}-channels`} />
              </SettingsField>
            ) : (
              <p className="text-body text-text-muted sm:col-span-2">{t(picksPlaces(app) ? app.connectHint : 'sentry.installHint')}</p>
            )}
          </SettingsCardBody>
          {connecting?.problem ? (
            <Notice tone="danger" title={t(`${app.id}.notConnected`)} description={connecting.problem} data-testid={`${app.id}-connect-problem`} />
          ) : connecting?.waiting ? (
            <Notice
              tone="info"
              title={t(`${app.id}.waiting`)}
              description={wait.phase === 'connecting' ? t(CONNECTING) : connecting.blockedUrl === null ? t(`${app.id}.waitingDescription`) : t(`${app.id}.blocked`)}
              data-testid={`${app.id}-connect-waiting`}
              action={
                wait.phase === 'connecting' || connecting.blockedUrl === null ? undefined : (
                  <Button asChild size="sm">
                    <a href={connecting.blockedUrl} target={`mados-${app.id}-approval`} rel="opener">
                      {t(`${app.id}.openApproval`)}
                    </a>
                  </Button>
                )
              }
            />
          ) : null}
        </SettingsCard>
      ) : null}
      {stillThere && picksPlaces(app) && app.stillThere ? <Notice tone="warning" title={t(app.stillThere.title, { workspace: stillThere })} description={t(app.stillThere.description)} data-testid={`${app.id}-still-there`} /> : null}
      {connections.error ? <ReadError error={connections.error} onRetry={() => void connections.refresh()} /> : null}
      {!connections.data && !connections.error ? <Skeleton className="h-24 w-full" /> : null}
      {connections.data && live.length === 0 && !open ? (
        <SettingsCard>
          <EmptyState icon={app.icon} title={offered(connections.data) ? t(`${app.id}.empty`) : t('connections.notOffered', { name: app.name })} data-testid={`${app.id}-empty`} />
        </SettingsCard>
      ) : null}
      {live.map((c) => (
        <ConnectionCard
          key={c.id}
          app={app}
          connection={c}
          onStillThere={setStillThere}
          onReconnect={
            available
              ? () => {
                  setPlaces(placesOf(c).join(', '));
                  setOpen(true);
                }
              : null
          }
        />
      ))}
    </SettingsSection>
  );
}

interface ConnectionCardProps {
  app: WorkApp;
  connection: Connection;
  onReconnect: (() => void) | null;
  onStillThere: (workspace: string) => void;
}

function ConnectionCard({ app, connection, onReconnect, onStillThere }: ConnectionCardProps) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [problem, setProblem] = useState<string | null>(null);
  const places = placesOf(connection);
  const chooses = picksPlaces(app) && connection.status === 'connected';
  const [choosing, setChoosing] = useState(places.length === 0);
  const [leaving, setLeaving] = useState(false);
  const disconnect = async () => {
    setLeaving(true);
    const gone = await change({
      tool: `${app.id}.connections.delete`,
      input: { id: connection.id },
      undoable: false,
      done: () => `${t(`${app.id}.disconnected`, { workspace: connection.workspaceName ?? connection.workspace })}${app.chosen ? '' : `. ${t('sentry.leftover')}`}`,
      refresh: [`${app.id}.connections.list`],
      onError: (error) => {
        setProblem(error.message);
        return true;
      },
    });
    setLeaving(false);
    if (gone.ok && 'leftToDo' in gone.value && gone.value.leftToDo) onStillThere(connection.workspaceName ?? connection.workspace);
  };
  return (
    <SettingsCard
      data-testid={`${app.id}-connection`}
      title={connection.workspaceName ?? connection.workspace}
      {...(app.chosen ? { description: places.length === 0 && picksPlaces(app) ? t(`${app.id}.none`) : places.join(', ') } : {})}
      aside={
        <>
          <Badge tone={connection.status === 'connected' ? 'success' : 'danger'}>{t(`${app.id}.status.${connection.status}`)}</Badge>
          {connection.status === 'revoked' && onReconnect ? (
            <Button size="sm" variant="primary" onClick={onReconnect} data-testid={`${app.id}-reconnect`}>
              {t('connections.reconnect')}
            </Button>
          ) : null}
          {chooses && !choosing ? (
            <Button size="sm" variant="ghost" onClick={() => setChoosing(true)} data-testid={`${app.id}-choose`}>
              {t(`${app.id}.choose`)}
            </Button>
          ) : null}
          <Button size="sm" variant="ghost" disabled={leaving} aria-busy={leaving || undefined} onClick={() => void disconnect()} data-testid={`${app.id}-disconnect`}>
            <BusyIcon busy={leaving} />
            {connection.status === 'revoked' ? t('connections.remove') : t(`${app.id}.disconnect`)}
          </Button>
        </>
      }
    >
      {connection.status === 'connected'
        ? connection.problems.map((p) => <Notice key={p.place} tone="warning" className="mt-3" title={t('connections.placeLost', { place: p.place })} description={p.message} data-testid={`${app.id}-place-lost`} />)
        : null}
      {chooses && picksPlaces(app) && choosing ? <ChoosePlaces app={app} id={connection.id} onDone={() => setChoosing(false)} onShareMore={app.shares ? onReconnect : null} /> : null}
      {connection.status === 'revoked' ? <Notice tone="warning" className="mt-3" title={t(`${app.id}.revoked`)} description={t(`${app.id}.revokedDescription`)} /> : null}
      {problem ? <Notice tone="danger" className="mt-3" title={t(`${app.id}.notDisconnected`)} description={problem} /> : null}
      {app.id === 'sentry' && connection.status === 'connected' ? <ProjectMatches connectionId={connection.id} /> : null}
    </SettingsCard>
  );
}

type OfferedPlace = { id: string; name: string; allowed: boolean; nameNow?: string | undefined; missing?: boolean | undefined; problem?: string | undefined };
type OfferedPlaces = { [kind in PlaceKey]?: OfferedPlace[] } & { mayAllow: boolean; workspaces?: { id: string; name: string }[]; workspace?: string; more?: boolean };
type Ticked = { readonly [kind in PlaceKey]?: readonly string[] };

function ChoosePlaces({ app, id, onDone, onShareMore }: { app: PickedApp; id: string; onDone: () => void; onShareMore: (() => void) | null }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [asked, setAsked] = useState<string | null>(null);
  const read = useToolQuery(`${app.id}.connections.places`, asked === null ? { id } : { id, workspace: asked });
  const [ticked, setTicked] = useState<Ticked>({});
  const [saving, setSaving] = useState(false);
  const [query, setQuery] = useState('');
  if (read.error) return <ReadError error={read.error} onRetry={() => void read.refresh()} />;
  if (!read.data) return <Skeleton className="mt-3 h-16 w-full" />;
  const offers: OfferedPlaces = read.data;
  const kinds = app.chosen.kinds.map((kind) => {
    const places = offers[kind.key] ?? [];
    return { ...kind, places, now: ticked[kind.key] ?? places.filter((place) => place.allowed).map((place) => place.id) };
  });
  const all = kinds.flatMap((kind) => kind.places);
  const { workspaces = [], workspace } = offers;
  const elsewhere = workspaces.some((one) => one.id !== workspace);
  const pickWorkspace =
    app.workspace && elsewhere ? (
      <SettingsField label={t(app.workspace)} htmlFor={`${app.id}-workspace`}>
        <Select
          value={workspaces.some((one) => one.id === workspace) ? (workspace ?? '') : ''}
          onValueChange={(next) => {
            setTicked({});
            setAsked(next);
          }}
        >
          <SelectTrigger id={`${app.id}-workspace`} data-testid={`${app.id}-workspace`}>
            <SelectValue placeholder={t('connections.pickWorkspace')} />
          </SelectTrigger>
          <SelectContent>
            {workspaces.map((one) => (
              <SelectItem key={one.id} value={one.id}>
                {one.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </SettingsField>
    ) : null;
  const morePlaces =
    app.shares && onShareMore ? (
      <Button size="sm" onClick={onShareMore} data-testid={`${app.id}-share-more`}>
        {t(app.shares.more)}
      </Button>
    ) : app.reread ? (
      <Button size="sm" onClick={() => void read.refresh()} data-testid={`${app.id}-refresh`}>
        {t(app.reread.label)}
      </Button>
    ) : undefined;
  const emptyHint = (app.shares ?? app.reread)?.hint;
  const noneOffered = <Notice tone="info" className="mt-3 sm:col-span-2" title={t(`${app.id}.noneOffered`)} {...(emptyHint ? { description: t(emptyHint) } : {})} action={morePlaces} data-testid={`${app.id}-none-offered`} />;
  if (all.length === 0) {
    return pickWorkspace ? (
      <SettingsCardBody>
        {pickWorkspace}
        {noneOffered}
      </SettingsCardBody>
    ) : (
      noneOffered
    );
  }
  const wanted = query.trim().toLowerCase();
  const save = async () => {
    setSaving(true);
    const chosen = Object.fromEntries(kinds.map((kind) => [kind.key, kind.places.map((place) => place.id).filter((one) => kind.now.includes(one))]));
    const saved = await change({
      tool: `${app.id}.connections.update`,
      input: { id, ...(asked === null ? {} : { workspace: asked }), ...chosen },
      done: () => t(`${app.id}.saved`),
      refresh: [`${app.id}.connections.list`, `${app.id}.connections.places`, ...(app.id === 'notion' ? (['notion.databases.list'] as const) : [])],
    });
    setSaving(false);
    if (saved.ok) onDone();
  };
  return (
    <SettingsCardBody>
      {pickWorkspace}
      {app.onlyConnector && !offers.mayAllow ? <p className="text-caption text-text-muted sm:col-span-2">{t(app.onlyConnector)}</p> : null}
      {all.length >= SEARCH_FROM ? <SettingsSearch className="sm:col-span-2 sm:ms-0" label={t('connections.searchPlaces')} value={query} onChange={setQuery} /> : null}
      {kinds
        .filter((kind) => kind.places.length > 0)
        .map((kind) => (
          <fieldset key={kind.key} className="flex flex-col gap-3 sm:col-span-2" data-testid={kinds.length === 1 ? `${app.id}-places` : `${app.id}-${kind.key}`}>
            <legend className="text-small-medium text-text">{t(kind.label)}</legend>
            <p className="text-caption text-text-muted">{t(kind.hint)}</p>
            <div className="flex flex-wrap gap-x-5 gap-y-3">
              {kind.places
                .filter((place) => `${place.name} ${place.nameNow ?? ''}`.toLowerCase().includes(wanted))
                .map((place) => (
                  <label key={place.id} className="flex min-w-0 items-center gap-2 text-body text-text">
                    <Checkbox
                      checked={kind.now.includes(place.id)}
                      disabled={place.problem !== undefined && !kind.now.includes(place.id)}
                      onCheckedChange={(on) => setTicked({ ...ticked, [kind.key]: on === true ? [...kind.now, place.id] : kind.now.filter((one) => one !== place.id) })}
                      data-testid={`${app.id}-place`}
                    />
                    <span className="min-w-0 break-words">
                      {place.name}
                      {place.nameNow === undefined ? null : <span className="text-text-muted"> ({place.nameNow})</span>}
                      {place.missing && app.missing ? <span className="block text-caption text-text-muted">{t(app.missing)}</span> : null}
                      {place.problem === undefined ? null : <span className="block text-caption text-text-muted">{place.problem}</span>}
                    </span>
                  </label>
                ))}
            </div>
          </fieldset>
        ))}
      {offers.more ? <p className="text-caption text-text-muted sm:col-span-2">{t('workApp.more', { name: app.name })}</p> : null}
      <div className="flex flex-wrap justify-end gap-2 sm:col-span-2">
        {morePlaces ? <div className="me-auto">{morePlaces}</div> : null}
        {all.some((place) => place.allowed) || asked !== null ? (
          <Button size="sm" variant="ghost" onClick={onDone}>
            {t(`${app.id}.cancel`)}
          </Button>
        ) : null}
        <Button size="sm" variant="primary" disabled={saving || kinds.every((kind) => kind.now.length === 0)} onClick={() => void save()} data-testid={`${app.id}-places-save`}>
          {t(`${app.id}.save`)}
        </Button>
      </div>
    </SettingsCardBody>
  );
}
