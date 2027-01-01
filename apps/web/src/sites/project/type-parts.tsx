// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, EmptyState, Icon, Input, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sheet, SheetContent, Skeleton, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { Database, Pencil, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { DateTimeInput, ZoneNote } from '../../shared/date-input.tsx';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ContactLabel, useAct } from '../../money/common.tsx';
import { useContactPage } from '../../shared/contact-page.ts';
import { PROJECT_READS, PartHeader } from '../common.tsx';
import type { Project } from '../types.ts';
import { ReadNotice } from '../../settings/access.tsx';
import { usePagedList } from '../../shared/pages.tsx';

interface Session {
  id: string;
  startsAt: string | null;
  recurrence: { rule: string; timeZone?: string; startsAt: string } | null;
  mode: 'live' | 'recording';
  recordingVideoId: string | null;
  durationMinutes: number;
}

export function WebinarPart({ project }: { project: Project }) {
  const { t, format, prefs } = useApp();
  const act = useAct();
  const webinar = useToolQuery('sites.webinars.get', { webinarId: project.id });
  const [attendance, setAttendance] = useState<'all' | 'attended' | 'missed'>('all');
  const registrants = usePagedList('sites.webinars.registrants.list', { webinarId: project.id, limit: 100, ...(attendance === 'all' ? {} : { attendance }) });
  const contacts = useContactPage((registrants.data?.registrants ?? []).flatMap(r => r.contactId ? [r.contactId] : []));
  const [startsAt, setStartsAt] = useState<string | null>(null);
  const [editing, setEditing] = useState<Session | null>(null);
  const [mode, setMode] = useState<Session['mode']>('live');
  const [minutes, setMinutes] = useState('60');
  const [error, setError] = useState<ToolCallError | null>(null);
  const sessions = webinar.data?.sessions ?? [];
  const keep = (s: Session) => ({ id: s.id, startsAt: s.startsAt, recurrence: s.recurrence, mode: s.mode, recordingVideoId: s.recordingVideoId, durationMinutes: s.durationMinutes });
  const save = async (next: ToolInput<'sites.webinars.sessions.update'>['sessions'], done: string) => {
    const ok = await act({
      tool: 'sites.webinars.sessions.update',
      input: { webinarId: project.id, sessions: next },
      done: () => done,
      refresh: ['sites.webinars.get', ...PROJECT_READS],
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (ok) {
      setError(null);
      setStartsAt(null);
      setEditing(null);
    }
  };
  const replay = webinar.data?.replay;
  const setReplay = (change: Partial<NonNullable<typeof replay>>) => void act({ tool: 'sites.webinars.replay.update', input: { webinarId: project.id, ...change }, done: () => t('sites.webinar.replaySaved'), refresh: ['sites.webinars.get', ...PROJECT_READS] });
  const edit = (s: Session) => {
    setEditing(s);
    setStartsAt(s.startsAt);
    setMode(s.mode);
    setMinutes(String(s.durationMinutes));
  };
  const submit = () => {
    if (!startsAt) return;
    const given = { startsAt, mode, durationMinutes: Number(minutes) || 60 };
    if (editing) void save(sessions.map((s) => (s.id === editing.id ? { ...keep(s), ...given } : keep(s))), t('sites.webinar.sessionChanged'));
    else void save([...sessions.map(keep), given], t('sites.webinar.sessionAdded'));
  };
  const describe = (s: Session) => (s.startsAt ? format.dateTime(new Date(s.startsAt)) : s.recurrence ? t('sites.webinar.repeats', { rule: s.recurrence.rule, at: s.recurrence.startsAt, zone: s.recurrence.timeZone ?? '' }) : '—');
  return (
    <section className="flex flex-col gap-4" data-testid="part-webinar-view">
      <PartHeader title={t('sites.webinar.title')} />
      {webinar.error ? <ReadNotice title={t('sites.list.readError')} error={webinar.error} /> : null}
      <Card title={t('sites.webinar.sessions')}>
        <div className="flex flex-col divide-y divide-border">
          {sessions.map((s) => (
            <div key={s.id} className="flex items-center gap-3 px-3 py-2" data-testid="session-row">
              <Mono className="min-w-0 flex-1 truncate text-mono-meta">{describe(s)}</Mono>
              <Badge>{t(`sites.webinar.mode.${s.mode}` as MessageKey)}</Badge>
              <Mono className="text-mono-meta text-text-muted">{format.length(s.durationMinutes)}</Mono>
              {s.startsAt ? (
                <Button size="icon-sm" variant="ghost" aria-label={t('sites.webinar.changeSession')} aria-pressed={editing?.id === s.id} onClick={() => (editing?.id === s.id ? (setEditing(null), setStartsAt(null)) : edit(s))}>
                  <Icon icon={Pencil} size="sm" />
                </Button>
              ) : null}
              <Button size="icon-sm" variant="ghost" aria-label={t('sites.webinar.removeSession')} onClick={() => void save(sessions.filter((x) => x.id !== s.id).map(keep), t('sites.webinar.sessionRemoved'))}>
                <Icon icon={Trash2} size="sm" />
              </Button>
            </div>
          ))}
          <form
            className="flex flex-col gap-2 p-3 sm:flex-row sm:items-end"
            onSubmit={(e) => {
              e.preventDefault();
              submit();
            }}
          >
            <label className="flex flex-1 flex-col gap-1 text-small text-text-muted">
              <span className="flex items-baseline gap-2">
                {t('sites.webinar.startsAt')}
                <ZoneNote zone={prefs.timeZone} at={startsAt} />
              </span>
              <DateTimeInput zone={prefs.timeZone} value={startsAt} onChange={setStartsAt} note={false} data-testid="session-starts" />
            </label>
            <label className="flex flex-col gap-1 text-small text-text-muted">
              {t('sites.webinar.how')}
              <Select value={mode} onValueChange={(value) => setMode(value as Session['mode'])}>
                <SelectTrigger className="w-36">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="live">{t('sites.webinar.mode.live')}</SelectItem>
                  <SelectItem value="recording">{t('sites.webinar.mode.recording')}</SelectItem>
                </SelectContent>
              </Select>
            </label>
            <label className="flex flex-col gap-1 text-small text-text-muted">
              {t('sites.webinar.length')}
              <Input type="number" min={5} className="w-24" value={minutes} onChange={(e) => setMinutes(e.target.value)} />
            </label>
            <Button type="submit" disabled={!startsAt} data-testid="session-add">
              {editing ? t('sites.canvas.save') : t('sites.webinar.addSession')}
            </Button>
          </form>
          {error ? <Notice className="m-3" tone="danger" title={t('sites.page.notSaved')} description={error.message} /> : null}
        </div>
      </Card>
      {replay ? (
        <Card title={t('sites.webinar.replay')} data-testid="webinar-replay-card">
          <div className="flex flex-col divide-y divide-border">
            <label className="flex min-h-row items-center justify-between gap-3 px-3 py-2 text-body text-text">
              {t('sites.webinar.replayOn')}
              <Switch checked={replay.on} onCheckedChange={(on) => setReplay({ on })} data-testid="webinar-replay-on" />
            </label>
            {replay.on ? (
              <>
                <label className="flex min-h-row items-center justify-between gap-3 px-3 py-2 text-body text-text">
                  {t('sites.webinar.replayFor')}
                  <Select value={String(replay.days)} onValueChange={(days) => setReplay({ days: Number(days) })}>
                    <SelectTrigger className="w-36" data-testid="webinar-replay-days">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {[...new Set([1, 3, 7, 14, 30, 90, replay.days])].sort((a, b) => a - b).map((days) => (
                        <SelectItem key={days} value={String(days)}>
                          {t('sites.webinar.replayDays', { count: days })}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </label>
                <label className="flex min-h-row items-center justify-between gap-3 px-3 py-2 text-body text-text">
                  {t('sites.webinar.replayEmail')}
                  <Switch checked={replay.email} onCheckedChange={(email) => setReplay({ email })} data-testid="webinar-replay-email" />
                </label>
              </>
            ) : null}
          </div>
        </Card>
      ) : null}
      <div className="flex flex-col gap-2">
        <h3 className="text-heading text-text">{t('sites.webinar.registrants', { count: format.number(webinar.data?.registrants ?? 0) })}</h3>
        <div className="flex gap-1" role="group" aria-label={t('sites.webinar.registrantsTable')}>
          {(['all', 'attended', 'missed'] as const).map((which) => (
            <Button key={which} size="sm" variant={attendance === which ? 'secondary' : 'ghost'} aria-pressed={attendance === which} onClick={() => setAttendance(which)} data-testid={`registrants-${which}`}>
              {t(`sites.webinar.attendance.${which}`)}
              {registrants.data ? <Mono className="text-mono-meta text-text-muted">{format.number(registrants.data.counts[which])}</Mono> : null}
            </Button>
          ))}
        </div>
        {registrants.error ? <ReadNotice title={t('sites.list.readError')} error={registrants.error} /> : null}
        {registrants.data && registrants.data.registrants.length > 0 ? (
          <div className="overflow-x-auto">
            <Table aria-label={t('sites.webinar.registrantsTable')}>
              <TableHeader>
                <tr>
                  <TableHead>{t('sites.submissions.contact')}</TableHead>
                  <TableHead className="hidden sm:table-cell">{t('sites.webinar.email')}</TableHead>
                  <TableHead>{t('sites.webinar.occurrence')}</TableHead>
                  <TableHead>{t('sites.webinar.watched')}</TableHead>
                </tr>
              </TableHeader>
              <TableBody>
                {registrants.data.registrants.map((r) => (
                  <TableRow key={r.id} data-testid="registrant-row">
                    <TableCell>
                      <ContactLabel id={r.contactId} row={r.contactId ? contacts.rows.get(r.contactId) : undefined} loading={contacts.loading} />
                    </TableCell>
                    <TableCell className="hidden sm:table-cell">
                      <Mono className="text-mono-meta">{r.email ?? '—'}</Mono>
                    </TableCell>
                    <TableCell>
                      <Mono className="text-mono-meta">{format.dateTime(new Date(r.startsAt))}</Mono>
                    </TableCell>
                    <TableCell>{r.attendance !== 'registered' ? <Badge tone={r.attendance === 'attended' ? 'success' : 'neutral'}>{t(`sites.webinar.attendance.${r.attendance}`)}</Badge> : r.openedAt ? <Badge>{t('sites.webinar.opened')}</Badge> : null}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </div>
        ) : null}
        {registrants.pager}
      </div>
    </section>
  );
}

export function BackendPart({ project }: { project: Project }) {
  const { t, format } = useApp();
  const act = useAct();
  const backend = useToolQuery('sites.backend.get', { projectId: project.id });
  const users = usePagedList('sites.backend.users.list', backend.data?.appId ? { projectId: project.id, limit: 100 } : null);
  const [table, setTable] = useState<string | null>(null);
  const rows = usePagedList('sites.backend.rows.list', table ? { projectId: project.id, table, limit: 100 } : null);
  if (backend.error) return <ReadNotice title={t('sites.list.readError')} error={backend.error} />;
  if (!backend.data) return <Skeleton className="h-row w-full" />;
  const b = backend.data;
  const shown = b.tables.find((x) => x.name === table);
  return (
    <section className="flex flex-col gap-4" data-testid="part-backend-view">
      <PartHeader title={t('sites.backend.title')} />
      {b.tables.length === 0 && b.functions.length === 0 ? <EmptyState icon={Database} title={t('sites.backend.none')} /> : null}
      {b.tables.length > 0 ? (
        <Card title={t('sites.backend.tables')}>
          <ul className="flex flex-col divide-y divide-border">
            {b.tables.map((x) => (
              <li key={x.name}>
                <button type="button" className="flex w-full items-center gap-3 px-3 py-2 text-start hover:bg-hover" onClick={() => setTable(x.name)} data-testid="backend-table">
                  <Mono className="min-w-0 flex-1 truncate text-mono-meta text-text">{x.name}</Mono>
                  <Badge>{t(`sites.backend.access.${x.access}` as MessageKey)}</Badge>
                  <Mono className="text-mono-meta text-text-muted">{t('sites.backend.rows', { count: format.number(x.rows) })}</Mono>
                </button>
              </li>
            ))}
          </ul>
          {rows.pager}
        {users.pager}
        </Card>
      ) : null}
      {b.functions.length > 0 ? (
        <Card title={t('sites.backend.functions')}>
          <ul className="flex flex-col divide-y divide-border">
            {b.functions.map((f) => (
              <li key={f.name} className="flex items-center gap-3 px-3 py-2">
                <Mono className="min-w-0 flex-1 truncate text-mono-meta text-text">{f.name}</Mono>
                {f.live ? <Badge tone="success">{t('sites.backend.liveVersion', { version: f.live.version })}</Badge> : null}
                {f.live ? <Mono className="hidden text-mono-meta text-text-muted sm:inline">{format.dateTime(new Date(f.live.deployedAt))}</Mono> : null}
              </li>
            ))}
          </ul>
        </Card>
      ) : null}
      {b.appId ? <Card title={t('sites.backend.users')}>
        {users.error ? <Notice className="m-3" tone="danger" title={t('sites.list.readError')} description={users.error.message} /> : null}
        {users.data && users.data.users.length === 0 ? <p className="p-3 text-body text-text-muted">{t('sites.backend.noUsers')}</p> : null}
        <ul className="flex flex-col divide-y divide-border">
          {(users.data?.users ?? []).map((u) => (
            <li key={u.id} className="flex items-center gap-3 px-3 py-2" data-testid="backend-user">
              <Mono className="min-w-0 flex-1 truncate text-mono-meta">{u.email}</Mono>
              {u.confirmed ? <Badge tone="success">{t('sites.backend.confirmed')}</Badge> : null}
              <Button size="icon-sm" variant="ghost" aria-label={t('sites.backend.removeUser', { email: u.email })} onClick={() => void act({ tool: 'sites.backend.users.remove', input: { projectId: project.id, userId: u.id }, done: () => t('sites.backend.userRemoved', { email: u.email }), refresh: ['sites.backend.users.list'] })}>
                <Icon icon={Trash2} size="sm" />
              </Button>
            </li>
          ))}
        </ul>
      </Card> : null}
      <Sheet open={table !== null} onOpenChange={(next) => (next ? null : setTable(null))}>
        <SheetContent title={table ?? ''} description={shown ? t('sites.backend.rows', { count: format.number(shown.rows) }) : ''} closeLabel={t('shell.close')} className="w-full overflow-y-auto sm:w-120" data-testid="backend-rows">
          {rows.error ? <ReadNotice title={t('sites.list.readError')} error={rows.error} /> : null}
          <ul className="flex flex-col gap-2">
            {(rows.data?.rows ?? []).map((r) => (
              <li key={r.id} className="rounded-md border border-border p-2">
                <Mono className="block break-all text-mono-small">{JSON.stringify(r.values)}</Mono>
              </li>
            ))}
          </ul>
        </SheetContent>
      </Sheet>
    </section>
  );
}
