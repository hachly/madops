// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { useSettingsChange } from '../settings/access.tsx';
import { SettingsCard, SettingsField } from '../settings/section.tsx';
import { PersonPicker } from '../shared/people.tsx';
import { errorOf, Loaded } from './parts.tsx';

type Connection = ToolOutput<'imports.sources.list'>['connections'][number];
type Available = ToolOutput<'imports.sources.list'>['available'][number];
type Action = 'match' | 'create' | 'skip';
type Proposal = ToolOutput<'imports.sources.preview'>;
type Kind = Proposal['kinds'][number]['kind'];

const STATUS_TONE = { connected: 'success', refused: 'danger', disconnected: 'neutral' } as const;

export function CrmImportsCard() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const listed = useToolQuery('imports.sources.list', {});
  const [connecting, setConnecting] = useState(false);
  const [planning, setPlanning] = useState<string | null>(null);
  return (
    <SettingsCard
      title={t('imports.crm.title')}
      data-testid="import-crm"
      aside={
        connecting || (listed.data?.connections.length ?? 0) === 0 ? undefined : (
          <Button size="sm" variant="ghost" onClick={() => setConnecting(true)} data-testid="import-crm-connect">
            {t('imports.crm.connect')}
          </Button>
        )
      }
    >
      <div className="flex flex-col gap-3 p-6">
        <Loaded query={listed} rows={1}>
          {(data) => (
            <>
              {data.connections.length > 0 ? (
                <ul className="flex flex-col gap-2" data-testid="import-crm-connections">
                  {data.connections.map((c) => (
                    <li key={c.id} className="flex flex-col gap-2 rounded-md border-width-control border-border p-2" data-testid="import-crm-connection" data-source={c.source}>
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-body text-text">{t('imports.crm.connectionTitle', { source: c.title, business: c.business.name })}</span>
                        <span className="font-mono text-small text-text-muted">{t('imports.crm.lastFour', { lastFour: c.lastFour })}</span>
                        <Badge tone={STATUS_TONE[c.status]}>{t(`imports.crm.status.${c.status}` as MessageKey)}</Badge>
                        <span className="ms-auto flex gap-2">
                          <Button size="sm" variant="primary" onClick={() => setPlanning(planning === c.id ? null : c.id)} data-testid="import-crm-plan">
                            {t('imports.crm.choose')}
                          </Button>
                          <Button
                            size="sm"
                            variant="ghost"
                            onClick={() => void change({ tool: 'imports.sources.disconnect', input: { id: c.id }, refresh: ['imports.sources.list'], done: () => t('imports.crm.disconnected') })}
                            data-testid="import-crm-disconnect"
                          >
                            {t('imports.crm.disconnect')}
                          </Button>
                        </span>
                      </div>
                      {c.problem ? <p className="text-small text-danger-text">{c.problem}</p> : null}
                      {planning === c.id ? <PlanForm connection={c} onStarted={() => setPlanning(null)} /> : null}
                    </li>
                  ))}
                </ul>
              ) : null}
              {connecting || data.connections.length === 0 ? <ConnectForm available={data.available} onDone={() => setConnecting(false)} canClose={data.connections.length > 0} /> : null}
            </>
          )}
        </Loaded>
      </div>
    </SettingsCard>
  );
}

function ConnectForm({ available, onDone, canClose }: { available: readonly Available[]; onDone: () => void; canClose: boolean }) {
  const { t } = useApp();
  const api = useApi();
  const [source, setSource] = useState<Available['source'] | ''>(available[0]?.source ?? '');
  const [token, setToken] = useState('');
  const [businessId, setBusinessId] = useState('');
  const [parentId, setParentId] = useState('');
  const [choices, setChoices] = useState<{ id: string; name: string }[]>([]);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const chosen = available.find((a) => a.source === source);

  const connect = async (business: string) => {
    if (source === '') return;
    setBusy(true);
    setError(null);
    try {
      const input = { source, token: token.trim(), ...(business ? { businessId: business } : {}), ...(chosen?.parentId && parentId.trim() ? { parentId: parentId.trim() } : {}) };
      const done = await api.change('imports.sources.connect', input);
      if (done.data.connection === null) setChoices(done.data.businesses);
      else {
        api.cache.invalidate('imports.sources.list');
        setToken('');
        setChoices([]);
        onDone();
      }
    } catch (caught) {
      setError(errorOf(caught));
    }
    setBusy(false);
  };

  return (
    <div className="flex flex-col gap-5" data-testid="import-crm-form">
      <SettingsField label={t('imports.crm.source')} htmlFor="import-crm-source" hint={chosen?.hint}>
        <Select value={source} onValueChange={(v) => { setSource(available.find((a) => a.source === v)?.source ?? ''); setChoices([]); }}>
          <SelectTrigger id="import-crm-source" data-testid="import-crm-source">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {available.map((a) => (
              <SelectItem key={a.source} value={a.source}>
                {a.title}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </SettingsField>
      <SettingsField label={t('imports.crm.token')} htmlFor="import-crm-token" error={error?.fieldMessage('token') ?? null}>
        <Input id="import-crm-token" type="password" autoComplete="off" value={token} onChange={(e) => setToken(e.target.value)} data-testid="import-crm-token" />
      </SettingsField>
      {chosen?.businessId ? (
        <SettingsField label={t('imports.crm.businessId')} htmlFor="import-crm-business" error={error?.fieldMessage('businessId') ?? null}>
          <Input id="import-crm-business" value={businessId} onChange={(e) => setBusinessId(e.target.value)} data-testid="import-crm-business" />
        </SettingsField>
      ) : null}
      {chosen?.parentId ? (
        <SettingsField label={t('imports.crm.parentId')} htmlFor="import-crm-parent">
          <Input id="import-crm-parent" value={parentId} onChange={(e) => setParentId(e.target.value)} placeholder={t('imports.crm.parentIdHint')} data-testid="import-crm-parent" />
        </SettingsField>
      ) : null}
      {error && !error.fieldMessage('token') && !error.fieldMessage('businessId') ? <Notice tone="danger" title={t('account.refused')} description={error.message} data-testid="import-crm-refused" /> : null}
      {choices.length > 0 ? (
        <div className="flex flex-col gap-1" data-testid="import-crm-choices">
          <p className="text-small text-text-secondary">{t('imports.crm.chooseBusiness')}</p>
          {choices.map((b) => (
            <Button key={b.id} size="sm" variant="ghost" className="justify-start" disabled={busy} onClick={() => void connect(b.id)} data-testid="import-crm-choice">
              {b.name}
            </Button>
          ))}
        </div>
      ) : null}
      <div className="flex flex-wrap items-center gap-2">
        <Button variant="primary" disabled={busy || source === '' || token.trim().length < 8} onClick={() => void connect(businessId.trim())} data-testid="import-crm-submit">
          {t('imports.crm.connectSubmit')}
        </Button>
        {canClose ? (
          <Button variant="ghost" onClick={onDone}>
            {t('imports.crm.cancel')}
          </Button>
        ) : null}
      </div>
    </div>
  );
}

function ActionPick({ value, onChange, canMatch, matchLabel, id }: { value: Action; onChange: (a: Action) => void; canMatch: boolean; matchLabel: string; id: string }) {
  const { t } = useApp();
  return (
    <Select value={value} onValueChange={(v) => onChange(v as Action)}>
      <SelectTrigger id={id} aria-label={t('imports.crm.mapping')}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {canMatch ? <SelectItem value="match">{matchLabel}</SelectItem> : null}
        <SelectItem value="create">{t('imports.crm.create')}</SelectItem>
        <SelectItem value="skip">{t('imports.crm.skip')}</SelectItem>
      </SelectContent>
    </Select>
  );
}

function PlanForm({ connection, onStarted }: { connection: Connection; onStarted: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const preview = useToolQuery('imports.sources.preview', { connectionId: connection.id });
  const [users, setUsers] = useState<Record<string, string | null>>({});
  const [actions, setActions] = useState<Record<string, Action>>({});
  const [left, setLeft] = useState<Kind[]>([]);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const act = (group: string, sourceId: string, proposed: Action) => actions[`${group}:${sourceId}`] ?? proposed;
  const setAct = (group: string, sourceId: string) => (a: Action) => setActions((now) => ({ ...now, [`${group}:${sourceId}`]: a }));

  const start = async (p: Proposal) => {
    setBusy(true);
    setError(null);
    const choices = (group: string, items: readonly { sourceId: string; action: Action }[]) => items.map((i) => ({ sourceId: i.sourceId, action: act(group, i.sourceId, i.action) }));
    try {
      await api.change('imports.sources.start', {
        connectionId: connection.id,
        kinds: p.kinds.map((k) => k.kind).filter((k) => !left.includes(k)),
        users: p.users.map((u) => ({ sourceId: u.sourceId, userId: u.sourceId in users ? (users[u.sourceId] ?? null) : u.userId })),
        fields: choices('field', p.fields),
        pipelines: choices('pipeline', p.pipelines),
        calendars: choices('calendar', p.calendars),
        customValues: choices('value', p.customValues).map((c) => ({ ...c, action: c.action === 'match' ? 'skip' : c.action })),
      });
      api.cache.invalidate('imports.list');
      onStarted();
    } catch (caught) {
      setError(errorOf(caught));
    }
    setBusy(false);
  };

  return (
    <Loaded query={preview} rows={3}>
      {(p) => (
        <div className="flex flex-col gap-3" data-testid="import-crm-preview">
          <div className="flex flex-wrap gap-x-4 gap-y-1">
            {p.kinds.map((k) => (
              <label key={k.kind} className="inline-flex items-center gap-2 text-small text-text-secondary">
                <Checkbox checked={!left.includes(k.kind)} onCheckedChange={(on) => setLeft((now) => (on === true ? now.filter((x) => x !== k.kind) : [...now, k.kind]))} data-testid={`import-crm-kind-${k.kind}`} />
                {t(`imports.crm.kind.${k.kind}` as MessageKey, { count: k.total === null ? '' : format.number(k.total) })}
              </label>
            ))}
          </div>
          {p.users.length > 0 ? (
            <Table data-testid="import-crm-users">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('imports.crm.theirUser', { source: connection.title })}</TableHead>
                  <TableHead>{t('imports.crm.ourUser')}</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {p.users.map((u) => (
                  <TableRow key={u.sourceId}>
                    <TableCell>
                      {u.name}
                      {u.email ? <span className="block text-small text-text-muted">{u.email}</span> : null}
                    </TableCell>
                    <TableCell>
                      <PersonPicker value={u.sourceId in users ? (users[u.sourceId] ?? null) : u.userId} onChange={(id) => setUsers((now) => ({ ...now, [u.sourceId]: id }))} label={t('imports.crm.ourUser')} clearable />
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          ) : null}
          <MapTable
            title={t('imports.crm.fields')}
            testId="import-crm-fields"
            rows={p.fields.map((f) => ({ sourceId: f.sourceId, name: f.name, detail: t(`imports.crm.object.${f.object}` as MessageKey), action: act('field', f.sourceId, f.action), canMatch: f.key !== null, onChange: setAct('field', f.sourceId) }))}
          />
          <MapTable
            title={t('imports.crm.pipelines')}
            testId="import-crm-pipelines"
            rows={p.pipelines.map((x) => ({ sourceId: x.sourceId, name: x.name, detail: x.stages.map((s) => s.name).join(' · '), action: act('pipeline', x.sourceId, x.action), canMatch: x.pipelineId !== null, onChange: setAct('pipeline', x.sourceId) }))}
          />
          <MapTable
            title={t('imports.crm.calendars')}
            testId="import-crm-calendars"
            rows={p.calendars.map((x) => ({ sourceId: x.sourceId, name: x.name, detail: '', action: act('calendar', x.sourceId, x.action), canMatch: x.calendarId !== null, onChange: setAct('calendar', x.sourceId) }))}
          />
          <MapTable
            title={t('imports.crm.customValues')}
            testId="import-crm-values"
            rows={p.customValues.map((x) => ({ sourceId: x.sourceId, name: x.name, detail: x.value, action: act('value', x.sourceId, x.action), canMatch: x.customValueId !== null, matchLabel: t('imports.crm.keepOurs'), onChange: setAct('value', x.sourceId) }))}
          />
          {error ? <Notice tone="danger" title={t('account.refused')} description={error.message} data-testid="import-crm-start-refused" /> : null}
          <div>
            <Button variant="primary" disabled={busy || left.length === p.kinds.length} onClick={() => void start(p)} data-testid="import-crm-start">
              {t('imports.crm.start')}
            </Button>
          </div>
        </div>
      )}
    </Loaded>
  );
}

interface MapRow {
  sourceId: string;
  name: string;
  detail: string;
  action: Action;
  canMatch: boolean;
  matchLabel?: string;
  onChange: (a: Action) => void;
}

function MapTable({ title, rows, testId }: { title: string; rows: readonly MapRow[]; testId: string }) {
  const { t } = useApp();
  if (rows.length === 0) return null;
  return (
    <Table data-testid={testId}>
      <TableHeader>
        <TableRow>
          <TableHead>{title}</TableHead>
          <TableHead>{t('imports.crm.mapping')}</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {rows.map((r) => (
          <TableRow key={r.sourceId}>
            <TableCell>
              {r.name}
              {r.detail ? <span className="block text-small text-text-muted">{r.detail}</span> : null}
            </TableCell>
            <TableCell>
              <ActionPick id={`${testId}-${r.sourceId}`} value={r.action} onChange={r.onChange} canMatch={r.canMatch} matchLabel={r.matchLabel ?? t('imports.crm.match')} />
            </TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  );
}
