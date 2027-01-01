// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Checkbox, Dialog, DialogContent, Icon, Input, Label, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { CalendarClock, Ellipsis, Plus, X } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { today } from '../../i18n/format.ts';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { PersonName, PersonPicker } from '../../shared/people.tsx';
import { newRepeat, RepeatEditor, useRepeatText, type Repeat } from '../../shared/repeat-editor.tsx';
import { useBusinessZone } from '../../shared/business-zone.ts';
import { useAct } from '../common.tsx';
import type { ReportScope } from './reports.tsx';
import { REPORTS_READS, type Recipients, type Report, type Schedule } from './types.ts';
import { ReadNotice } from '../../settings/access.tsx';

const STATUS_TONE = { active: 'success', paused: 'neutral', 'needs-owner': 'warning', 'awaiting-approval': 'warning' } as const;
type Mode = 'rollup' | 'each';

const emailsOf = (text: string): string[] => [...new Set(text.split(/[\s,;]+/).map((e) => e.trim()).filter(Boolean))];

type Listed = ToolOutput<'reports.schedules.list'>['schedules'][number];

const recipientsIn = (r: Listed['recipients']): Recipients => ({ userIds: r.userIds, emails: r.emails.filter((e): e is string => typeof e === 'string'), admins: r.admins === true });
const scheduleOf = (s: Listed): Schedule => ({ ...s, recipients: recipientsIn(s.recipients), clients: s.clients ? s.clients.map((c) => ({ clientId: c.clientId, recipients: recipientsIn(c.recipients) })) : null });

export function ReportSchedules({ report, scope }: { report: Report; scope: ReportScope }) {
  const { t } = useApp();
  const list = useToolQuery('reports.schedules.list', { reportId: report.id });
  const [editing, setEditing] = useState<Schedule | 'new' | null>(null);
  const [runsOf, setRunsOf] = useState<Schedule | null>(null);
  const schedules = (list.data?.schedules ?? []).map(scheduleOf);
  return (
    <Card
      title={t('money.schedules.title')}
      actions={
        report.access !== 'view' ? (
          <Button size="sm" onClick={() => setEditing('new')} data-testid="schedule-new">
            <Icon icon={Plus} size="sm" />
            {t('money.schedules.new')}
          </Button>
        ) : null
      }
      data-testid="report-schedules"
    >
      {list.error ? <ReadNotice className="m-3" title={t('money.readError')} error={list.error} /> : null}
      {!list.data && !list.error ? <Skeleton className="m-3 h-12" /> : null}
      {schedules.length > 0 ? (
        <ul className="flex flex-col divide-y divide-border">
          {schedules.map((s) => (
            <ScheduleRow key={s.id} schedule={s} scope={scope} onEdit={() => setEditing(s)} onRuns={() => setRunsOf(s)} />
          ))}
        </ul>
      ) : null}
      {editing ? <ScheduleDialog key={editing === 'new' ? 'new' : editing.id} report={report} schedule={editing === 'new' ? null : editing} scope={scope} onClose={() => setEditing(null)} /> : null}
      {runsOf ? <RunsDialog schedule={runsOf} onClose={() => setRunsOf(null)} /> : null}
    </Card>
  );
}

function useClientName(): (id: string) => string {
  const api = useApi();
  const names = new Map(api.session.subAccounts.map((c) => [c.id, c.name]));
  return (id) => names.get(id) ?? id;
}

function RecipientsLine({ schedule, scope }: { schedule: Schedule; scope: ReportScope }) {
  const { t } = useApp();
  const clientName = useClientName();
  const people: ReactNode[] = scope === 'account' ? (schedule.recipients.userIds.length ? [t('money.schedules.userCount', { count: schedule.recipients.userIds.length })] : []) : schedule.recipients.userIds.map((id) => <PersonName key={id} userId={id} />);
  const parts: ReactNode[] = [];
  if (schedule.recipients.admins) parts.push(<span key="admins">{t('money.schedules.admins')}</span>);
  if (people.length) parts.push(<span key="people" className="inline-flex flex-wrap gap-x-1">{people.flatMap((p, i) => (i ? [', ', p] : [p]))}</span>);
  if (schedule.recipients.emails.length) parts.push(<span key="emails">{schedule.recipients.emails.join(', ')}</span>);
  if (schedule.clientIds) parts.push(<span key="rollup">{t('money.schedules.rollupOf', { names: schedule.clientIds.map(clientName).join(', ') })}</span>);
  if (schedule.clients?.length) parts.push(<span key="each">{t('money.schedules.eachOf', { names: schedule.clients.map((c) => clientName(c.clientId)).join(', ') })}</span>);
  if (!parts.length) return <span>{t('money.schedules.nobody')}</span>;
  return <>{parts.flatMap((p, i) => (i ? [' · ', p] : [p]))}</>;
}

function ScheduleRow({ schedule, scope, onEdit, onRuns }: { schedule: Schedule; scope: ReportScope; onEdit: () => void; onRuns: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const act = useAct();
  const repeatText = useRepeatText();
  const mine = schedule.requesterId === api.session.userId;
  const next = schedule.status === 'active' ? schedule.nextRunAt : null;
  const otherRequester = schedule.requesterId && !mine ? schedule.requesterId : null;
  const editable = schedule.access !== 'view';
  const quick = (input: Pick<ToolInput<'reports.schedules.update'>, 'paused' | 'takeOver'>, done: string) => void act({ tool: 'reports.schedules.update', input: { id: schedule.id, ...input }, refresh: REPORTS_READS, done: () => done });
  return (
    <li className="flex items-start gap-3 px-3 py-2" data-testid="schedule-row" data-status={schedule.status}>
      <Icon icon={CalendarClock} size="sm" className="mt-1 shrink-0 text-text-muted" />
      <span className="flex min-w-0 flex-1 flex-col gap-0.5">
        <span className="flex flex-wrap items-center gap-2">
          <span className="text-body-medium text-text">{repeatText(schedule.rule)}</span>
          {schedule.status === 'active' ? null : <Badge tone={STATUS_TONE[schedule.status]}>{t(`money.schedules.status.${schedule.status}` as MessageKey)}</Badge>}
        </span>
        <span className="text-small text-text-secondary">
          <RecipientsLine schedule={schedule} scope={scope} />
        </span>
        {next || otherRequester ? (
          <span className="text-small text-text-muted">
            {next ? t('money.schedules.next', { when: format.dateTime(new Date(next)) }) : null}
            {otherRequester ? (
              <>
                {next ? ' · ' : ''}
                {scope === 'account' ? (
                  t('money.schedules.runsAsOther')
                ) : (
                  <>
                    {t('money.schedules.runsAs')} <PersonName userId={otherRequester} />
                  </>
                )}
              </>
            ) : null}
          </span>
        ) : null}
        {schedule.status === 'needs-owner' ? <span className="text-small text-warning">{t('money.schedules.needsOwner')}</span> : null}
      </span>
      <Menu>
        <MenuTrigger asChild>
          <Button size="icon-sm" variant="ghost" aria-label={t('money.schedules.menu')} data-testid="schedule-menu">
            <Icon icon={Ellipsis} size="sm" />
          </Button>
        </MenuTrigger>
        <MenuContent align="end">
          <MenuItem onSelect={onRuns} data-testid="schedule-runs">
            {t('money.schedules.runs')}
          </MenuItem>
          {editable ? (
            <>
              <MenuItem onSelect={onEdit} data-testid="schedule-edit">
                {t('money.schedules.change')}
              </MenuItem>
              {schedule.status === 'paused' ? (
                <MenuItem onSelect={() => quick({ paused: false }, t('money.schedules.resumed'))} data-testid="schedule-resume">
                  {t('money.schedules.resume')}
                </MenuItem>
              ) : schedule.status === 'active' ? (
                <MenuItem onSelect={() => quick({ paused: true }, t('money.schedules.paused'))} data-testid="schedule-pause">
                  {t('money.schedules.pause')}
                </MenuItem>
              ) : null}
              {!mine ? (
                <MenuItem onSelect={() => quick({ takeOver: true }, t('money.schedules.takenOver'))} data-testid="schedule-take-over">
                  {t('money.schedules.takeOver')}
                </MenuItem>
              ) : null}
              <MenuSeparator />
              <MenuItem onSelect={() => void act({ tool: 'reports.schedules.delete', input: { id: schedule.id }, refresh: REPORTS_READS, done: () => t('money.schedules.deleted') })} data-testid="schedule-delete">
                {t('money.schedules.delete')}
              </MenuItem>
            </>
          ) : null}
        </MenuContent>
      </Menu>
    </li>
  );
}

interface RecipientsDraft {
  userIds: string[];
  emails: string;
  admins: boolean;
}

function RecipientsEditor({ value, onChange, idPrefix, people = true }: { value: RecipientsDraft; onChange: (next: RecipientsDraft) => void; idPrefix: string; people?: boolean }) {
  const { t } = useApp();
  return (
    <div className="flex flex-col gap-2">
      {people ? (
        <label className="flex items-center gap-1.5 text-body text-text">
          <Checkbox checked={value.admins} onCheckedChange={(on) => onChange({ ...value, admins: on === true })} data-testid={`${idPrefix}-admins`} />
          {t('money.schedules.admins')}
        </label>
      ) : null}
      {people ? (
        <div className="flex flex-col gap-1">
          <span className="text-small-medium text-text-secondary">{t('money.schedules.users')}</span>
          {value.userIds.length ? (
            <ul className="flex flex-wrap gap-1">
              {value.userIds.map((id) => (
                <li key={id} className="flex items-center gap-1 rounded-sm border border-border px-1.5 py-0.5 text-small text-text" data-testid={`${idPrefix}-user`}>
                  <PersonName userId={id} />
                  <Button size="icon-sm" variant="ghost" aria-label={t('money.schedules.removeUser')} onClick={() => onChange({ ...value, userIds: value.userIds.filter((u) => u !== id) })}>
                    <Icon icon={X} size="sm" />
                  </Button>
                </li>
              ))}
            </ul>
          ) : null}
          <PersonPicker id={`${idPrefix}-add-user`} label={t('money.schedules.addUser')} value={null} onChange={(id) => (id && !value.userIds.includes(id) ? onChange({ ...value, userIds: [...value.userIds, id] }) : null)} />
        </div>
      ) : null}
      <div className="flex flex-col gap-1">
        <Label htmlFor={`${idPrefix}-emails`} className="text-small-medium text-text-secondary">
          {t('money.schedules.emails')}
        </Label>
        <Textarea id={`${idPrefix}-emails`} rows={2} value={value.emails} placeholder={t('money.schedules.emailsPlaceholder')} onChange={(e) => onChange({ ...value, emails: e.target.value })} data-testid={`${idPrefix}-emails`} />
      </div>
    </div>
  );
}

const draftOf = (r: Recipients | undefined): RecipientsDraft => ({ userIds: r?.userIds ?? [], emails: (r?.emails ?? []).join(', '), admins: r?.admins === true });
const recipientsOf = (d: RecipientsDraft): Recipients => ({ userIds: d.userIds, emails: emailsOf(d.emails), ...(d.admins ? { admins: true } : {}) });
const sameSet = (a: readonly string[], b: readonly string[]) => a.length === b.length && a.every((x) => b.includes(x));
const sameRecipients = (a: Recipients, b: Recipients) => sameSet(a.userIds, b.userIds) && sameSet(a.emails, b.emails) && (a.admins === true) === (b.admins === true);

const MONTHS: readonly unknown[] = ['last-month', 'this-month'];

function firstRepeat(report: Report, zone: string): Repeat {
  const repeat = newRepeat(zone, today(zone), '08:00');
  return 'preset' in report.period && MONTHS.includes(report.period.preset) ? { ...repeat, rule: 'FREQ=MONTHLY;BYMONTHDAY=1' } : repeat;
}

function ScheduleDialog({ report, schedule, scope, onClose }: { report: Report; schedule: Schedule | null; scope: ReportScope; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const act = useAct();
  const clients = api.session.subAccounts;
  const { zone } = useBusinessZone();
  const [chosenRepeat, setRepeat] = useState<Repeat | null>(schedule?.rule ?? null);
  const repeat = chosenRepeat ?? firstRepeat(report, zone);
  const [recipients, setRecipients] = useState(draftOf(schedule?.recipients));
  const [mode, setMode] = useState<Mode>(!schedule || schedule.clients?.length ? 'each' : 'rollup');
  const [admins, setAdmins] = useState(schedule?.clients ? schedule.clients.some((c) => c.recipients.admins === true) : true);
  const [chosen, setChosen] = useState<string[]>(schedule?.clientIds ?? schedule?.clients?.map((c) => c.clientId) ?? clients.map((c) => c.id));
  const [perClient, setPerClient] = useState<Record<string, string>>(() => Object.fromEntries((schedule?.clients ?? []).map((c) => [c.clientId, c.recipients.emails.join(', ')])));
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const account = scope === 'account';
  const save = async () => {
    setError(null);
    setBusy(true);
    const to = recipientsOf(recipients);
    const who: Pick<ToolInput<'reports.schedules.create'>, 'recipients' | 'clientIds' | 'clients'> = {};
    if (!account || mode === 'rollup') {
      if (!schedule || !sameRecipients(to, schedule.recipients)) who.recipients = to;
    }
    if (account && mode === 'rollup') who.clientIds = chosen;
    if (account && mode === 'each') {
      const before = schedule?.clients ?? [];
      const each = chosen.map((clientId) => ({ clientId, recipients: recipientsOf({ ...draftOf(before.find((c) => c.clientId === clientId)?.recipients), emails: perClient[clientId] ?? '', admins }) }));
      const same = before.length === each.length && each.every((c) => before.some((b) => b.clientId === c.clientId && sameRecipients(b.recipients, c.recipients)));
      if (!schedule || !same) who.clients = each;
    }
    const after = {
      refresh: REPORTS_READS,
      done: () => (schedule ? t('money.schedules.saved') : t('money.schedules.created', { name: report.name })),
      onError: (refused: ToolCallError) => {
        setError(refused);
        return true;
      },
    };
    const takeOver = schedule !== null && schedule.requesterId !== api.session.userId && (who.recipients !== undefined || who.clients !== undefined);
    const done = schedule
      ? await act({ tool: 'reports.schedules.update', input: { id: schedule.id, rule: repeat, ...who, ...(takeOver ? { takeOver: true } : {}) }, ...after })
      : await act({ tool: 'reports.schedules.create', input: { reportId: report.id, rule: repeat, ...who }, ...after });
    setBusy(false);
    if (done) onClose();
  };
  const ready = account ? chosen.length > 0 : true;
  return (
    <Dialog open onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={schedule ? t('money.schedules.changeTitle') : t('money.schedules.newTitle', { name: report.name })} closeLabel={t('shell.close')} data-testid="schedule-dialog">
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {error ? <Notice tone="danger" title={t('money.report.refused')} description={error.message} /> : null}
          <RepeatEditor idPrefix="schedule" value={repeat} onChange={(next) => (next ? setRepeat(next) : null)} fallback={repeat} />
          {account ? (
            <div className="flex flex-col gap-2">
              <Label htmlFor="schedule-mode" className="text-small-medium text-text-secondary">
                {t('money.schedules.mode')}
              </Label>
              <Select value={mode} disabled={schedule !== null} onValueChange={(v) => setMode(v as Mode)}>
                <SelectTrigger id="schedule-mode" className="sm:w-80" data-testid="schedule-mode">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="rollup" data-testid="schedule-mode-rollup">
                    {t('money.schedules.mode.rollup')}
                  </SelectItem>
                  <SelectItem value="each" data-testid="schedule-mode-each">
                    {t('money.schedules.mode.each')}
                  </SelectItem>
                </SelectContent>
              </Select>
              {mode === 'each' ? (
                <label className="flex items-center gap-1.5 text-body text-text">
                  <Checkbox checked={admins} onCheckedChange={(on) => setAdmins(on === true)} data-testid="schedule-each-admins" />
                  {t('money.schedules.eachAdmins')}
                </label>
              ) : null}
              <fieldset className="flex flex-col gap-2">
                <legend className="text-small-medium text-text-secondary">{t('money.schedules.clients')}</legend>
                <label className="flex items-center gap-1.5 text-body text-text">
                  <Checkbox checked={clients.every((c) => chosen.includes(c.id))} onCheckedChange={(on) => setChosen(on === true ? clients.map((c) => c.id) : [])} data-testid="schedule-client-all" />
                  {t('money.schedules.allClients')}
                </label>
                {clients.map((c) => (
                  <div key={c.id} className="flex flex-col gap-1">
                    <label className="flex items-center gap-1.5 text-body text-text">
                      <Checkbox checked={chosen.includes(c.id)} onCheckedChange={(on) => setChosen(on === true ? [...chosen, c.id] : chosen.filter((x) => x !== c.id))} data-testid={`schedule-client-${c.name}`} />
                      {c.name}
                    </label>
                    {mode === 'each' && chosen.includes(c.id) ? (
                      <Input
                        aria-label={t('money.schedules.clientEmails', { name: c.name })}
                        placeholder={t(admins ? 'money.schedules.moreEmails' : 'money.schedules.emailsPlaceholder')}
                        value={perClient[c.id] ?? ''}
                        onChange={(e) => setPerClient({ ...perClient, [c.id]: e.target.value })}
                        data-testid={`schedule-client-emails-${c.name}`}
                      />
                    ) : null}
                  </div>
                ))}
              </fieldset>
            </div>
          ) : null}
          {!account || mode === 'rollup' ? (
            <div className="flex flex-col gap-1">
              <span className="text-small-medium text-text-secondary">{t('money.schedules.to')}</span>
              <RecipientsEditor idPrefix="schedule" value={recipients} onChange={setRecipients} people={!account} />
            </div>
          ) : null}
          {schedule && schedule.requesterId !== api.session.userId ? <p className="text-small text-text-muted">{t('money.schedules.takeOverHint')}</p> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={busy || !ready} data-testid="schedule-save">
              {schedule ? t('money.report.save') : t('money.schedules.create')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function RunsDialog({ schedule, onClose }: { schedule: Schedule; onClose: () => void }) {
  const { t, format } = useApp();
  const clientName = useClientName();
  const runs = useToolQuery('reports.schedules.runs.list', { id: schedule.id, limit: 20 });
  return (
    <Dialog open onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={t('money.schedules.runs')} closeLabel={t('shell.close')} data-testid="runs-dialog">
        {runs.error ? <ReadNotice title={t('money.readError')} error={runs.error} /> : null}
        {!runs.data && !runs.error ? <Skeleton className="h-16 w-full" /> : null}
        {runs.data && runs.data.runs.length === 0 ? <p className="text-body text-text-muted">{t('money.schedules.noRuns')}</p> : null}
        {runs.data && runs.data.runs.length > 0 ? (
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t('money.schedules.due')}</TableHead>
                <TableHead>{t('money.schedules.outcome')}</TableHead>
                <TableHead className="text-end">{t('money.schedules.sent')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {runs.data.runs.map((r) => (
                <TableRow key={r.dueAt} data-testid="run-row" data-outcome={r.outcome}>
                  <TableCell>
                    <Mono className="text-mono-meta">{format.dateTime(new Date(r.dueAt))}</Mono>
                  </TableCell>
                  <TableCell>
                    <span className="flex flex-col gap-0.5">
                      <Badge tone={r.outcome === 'sent' ? 'success' : 'warning'}>{t(`money.schedules.outcome.${r.outcome}` as MessageKey)}</Badge>
                      {r.reason ? <span className="text-small text-text-muted">{r.reason}</span> : null}
                      {r.clients.map((c) => (
                        <span key={c.clientId} className="text-small text-text-muted">
                          {t('money.schedules.clientRun', { name: clientName(c.clientId), outcome: t(`money.schedules.outcome.${c.outcome}` as MessageKey), count: c.sent })}
                          {c.reason ? ` (${c.reason})` : ''}
                        </span>
                      ))}
                    </span>
                  </TableCell>
                  <TableCell className="text-end">
                    <Mono>{r.sent}</Mono>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        ) : null}
      </DialogContent>
    </Dialog>
  );
}
