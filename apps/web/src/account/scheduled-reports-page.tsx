// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, EmptyState, Icon, Input, Label, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { CalendarClock, Settings2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ReadError, useSettingsChange } from '../settings/access.tsx';
import { Loaded, SkeletonRows } from './parts.tsx';
import { SellingFrame } from './selling-parts.tsx';

const TOOL = 'reports.schedules.list';
const REFRESH = [TOOL, 'reports.schedules.settings.get'] as const;
const FILTERS = ['all', 'active', 'paused'] as const;
type Filter = (typeof FILTERS)[number];
type Page = ToolOutput<typeof TOOL>;
type Row = Page['schedules'][number];
const COLUMNS = 8;

const inputOf = (filter: Filter, search: string, cursor: string | null): ToolInput<typeof TOOL> => ({
  wholeAccount: true,
  limit: 100,
  ...(filter === 'all' ? {} : { status: filter }),
  ...(search === '' ? {} : { search }),
  ...(cursor === null ? {} : { cursor }),
});

function useSettled(value: string): string {
  const [settled, setSettled] = useState(value);
  useEffect(() => {
    const timer = setTimeout(() => setSettled(value), 300);
    return () => clearTimeout(timer);
  }, [value]);
  return settled;
}

export function ScheduledReportsPage() {
  const { t } = useApp();
  const [filter, setFilter] = useState<Filter>('all');
  const [typed, setTyped] = useState('');
  const search = useSettled(typed.trim());
  const [settingsOpen, setSettingsOpen] = useState(false);
  const first = useToolQuery(TOOL, inputOf(filter, search, null));
  return (
    <SellingFrame
      testId="agency-scheduled-reports"
      title={t('agency.scheduledReports.title')}
      actions={
        <Button variant="secondary" onClick={() => setSettingsOpen(true)} data-testid="scheduled-reports-settings">
          <Icon icon={Settings2} size="sm" />
          {t('agency.scheduledReports.settings')}
        </Button>
      }
    >
      <div className="flex flex-wrap items-center gap-2">
        <Select value={filter} onValueChange={(v) => setFilter(v as Filter)}>
          <SelectTrigger className="w-40" aria-label={t('agency.scheduledReports.filter')} data-testid="scheduled-reports-status">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {FILTERS.map((f) => (
              <SelectItem key={f} value={f}>
                {t(`agency.scheduledReports.filter.${f}` as MessageKey)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Input
          type="search"
          className="w-72"
          aria-label={t('agency.scheduledReports.search')}
          placeholder={t('agency.scheduledReports.search')}
          value={typed}
          onChange={(e) => setTyped(e.target.value)}
          data-testid="scheduled-reports-search"
        />
      </div>
      <Loaded query={first}>
        {(data) =>
          data.schedules.length === 0 ? (
            <EmptyState icon={CalendarClock} title={t(search === '' && filter === 'all' ? 'agency.scheduledReports.empty' : 'agency.scheduledReports.noneMatch')} />
          ) : (
            <Table data-testid="scheduled-reports">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('agency.scheduledReports.subAccount')}</TableHead>
                  <TableHead>{t('agency.scheduledReports.subject')}</TableHead>
                  <TableHead>{t('agency.scheduledReports.sections')}</TableHead>
                  <TableHead>{t('agency.scheduledReports.frequency')}</TableHead>
                  <TableHead>{t('agency.scheduledReports.nextSend')}</TableHead>
                  <TableHead>{t('agency.scheduledReports.recipients')}</TableHead>
                  <TableHead>{t('agency.scheduledReports.status')}</TableHead>
                  <TableHead />
                </TableRow>
              </TableHeader>
              <TableBody>
                <Rows key={`${filter} ${search}`} page={data} filter={filter} search={search} />
              </TableBody>
            </Table>
          )
        }
      </Loaded>
      <SettingsDialog open={settingsOpen} onClose={() => setSettingsOpen(false)} />
    </SellingFrame>
  );
}

function Rows({ page, filter, search }: { page: Page; filter: Filter; search: string }) {
  const { t } = useApp();
  const [more, setMore] = useState(false);
  return (
    <>
      {page.schedules.map((row) => (
        <ScheduleRow key={row.id} row={row} />
      ))}
      {page.cursor === null || page.cursor === undefined ? null : more ? (
        <NextRows cursor={page.cursor} filter={filter} search={search} />
      ) : (
        <TableRow>
          <TableCell colSpan={COLUMNS}>
            <Button size="sm" variant="ghost" onClick={() => setMore(true)} data-testid="scheduled-reports-more">
              {t('agency.scheduledReports.more')}
            </Button>
          </TableCell>
        </TableRow>
      )}
    </>
  );
}

function NextRows({ cursor, filter, search }: { cursor: string; filter: Filter; search: string }) {
  const next = useToolQuery(TOOL, inputOf(filter, search, cursor));
  if (next.data) return <Rows page={next.data} filter={filter} search={search} />;
  return (
    <TableRow>
      <TableCell colSpan={COLUMNS}>{next.error ? <ReadError error={next.error} onRetry={() => void next.refresh()} /> : <SkeletonRows rows={2} />}</TableCell>
    </TableRow>
  );
}

function frequencyKey(rule: string): MessageKey {
  const freq = /^FREQ=([A-Z]+)/.exec(rule)?.[1]?.toLowerCase() ?? 'weekly';
  return `agency.scheduledReports.every.${['daily', 'weekly', 'monthly', 'yearly'].includes(freq) ? freq : 'weekly'}` as MessageKey;
}

function StatusBadge({ row }: { row: Row }) {
  const { t } = useApp();
  if (row.status === 'active') return null;
  if (row.status === 'paused') return <Badge tone="warning">{t('agency.scheduledReports.status.paused')}</Badge>;
  if (row.status === 'needs-owner') return <Badge tone="danger">{t('agency.scheduledReports.status.needsOwner')}</Badge>;
  return <Badge>{t('agency.scheduledReports.status.awaitingApproval')}</Badge>;
}

function ScheduleRow({ row }: { row: Row }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const [busy, setBusy] = useState(false);
  const clientId = row.clientId ?? '';
  const name = row.clientName ?? '';
  const recipients = row.recipientEmails ?? [];
  const mayChange = row.access !== 'view' && clientId !== '';
  const act = async (tool: 'reports.schedules.pause' | 'reports.schedules.resume') => {
    setBusy(true);
    await change({
      tool,
      input: { clientId, id: row.id },
      done: () => t(tool === 'reports.schedules.pause' ? 'agency.scheduledReports.paused' : 'agency.scheduledReports.resumed', { name }),
      refresh: REFRESH,
      manage: false,
    });
    setBusy(false);
  };
  return (
    <TableRow data-testid="scheduled-report" data-status={row.status} data-client={name}>
      <TableCell className="font-medium">
        {name}
        {row.clientPaused === true ? <Badge tone="warning">{t('agency.scheduledReports.clientPaused')}</Badge> : null}
      </TableCell>
      <TableCell className="whitespace-normal">{row.subject}</TableCell>
      <TableCell className="whitespace-normal">{(row.sections ?? []).join(', ')}</TableCell>
      <TableCell>{t(frequencyKey(row.rule.rule))}</TableCell>
      <TableCell>{row.status === 'active' && row.nextRunAt !== null ? format.dateTime(new Date(row.nextRunAt)) : t('agency.scheduledReports.noNextSend')}</TableCell>
      <TableCell className="whitespace-normal">
        {recipients.length > 0 ? recipients.join(', ') : row.recipients.admins === true ? t('agency.scheduledReports.adminsNone') : t('agency.scheduledReports.nobody')}
      </TableCell>
      <TableCell>
        <StatusBadge row={row} />
      </TableCell>
      <TableCell>
        {row.status === 'active' ? (
          <Button size="sm" variant="ghost" disabled={!mayChange || busy} onClick={() => void act('reports.schedules.pause')} aria-label={t('agency.scheduledReports.pauseOne', { name })} data-testid={`scheduled-report-pause-${row.id}`}>
            {t('agency.scheduledReports.pause')}
          </Button>
        ) : row.status === 'paused' ? (
          <Button size="sm" variant="ghost" disabled={!mayChange || busy} onClick={() => void act('reports.schedules.resume')} aria-label={t('agency.scheduledReports.resumeOne', { name })} data-testid={`scheduled-report-resume-${row.id}`}>
            {t('agency.scheduledReports.resume')}
          </Button>
        ) : null}
      </TableCell>
    </TableRow>
  );
}

function SettingsDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const settings = useToolQuery('reports.schedules.settings.get', open ? {} : null);
  const [busy, setBusy] = useState(false);
  const pauseAll = async () => {
    setBusy(true);
    const done = await change({
      tool: 'reports.schedules.pause',
      input: { all: true },
      done: (value) => (value.paused === 0 ? t('agency.scheduledReports.noneToPause') : t('agency.scheduledReports.pausedAll', { count: value.paused })),
      refresh: REFRESH,
      manage: false,
    });
    setBusy(false);
    if (done.ok) onClose();
  };
  const setAuto = async (autoCreate: boolean) => {
    setBusy(true);
    await change({
      tool: 'reports.schedules.settings.update',
      input: { autoCreate },
      done: () => t(autoCreate ? 'agency.scheduledReports.autoOn' : 'agency.scheduledReports.autoOff'),
      refresh: REFRESH,
      manage: false,
    });
    setBusy(false);
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('agency.scheduledReports.settings')} closeLabel={t('shell.close')} data-testid="scheduled-reports-settings-dialog">
        <div className="flex flex-col gap-4">
          <Button variant="secondary" className="w-fit" disabled={busy} onClick={() => void pauseAll()} data-testid="scheduled-reports-pause-all">
            {t('agency.scheduledReports.pauseAll')}
          </Button>
          <div className="flex items-start justify-between gap-4">
            <div className="flex flex-col gap-1">
              <Label htmlFor="scheduled-reports-auto">{t('agency.scheduledReports.auto')}</Label>
              <span className="text-text-secondary">{t('agency.scheduledReports.autoDescription')}</span>
            </div>
            {settings.data ? (
              <Switch id="scheduled-reports-auto" checked={settings.data.autoCreate} disabled={busy} onCheckedChange={(on) => void setAuto(on)} data-testid="scheduled-reports-auto" />
            ) : settings.error ? (
              <ReadError error={settings.error} onRetry={() => void settings.refresh()} />
            ) : (
              <SkeletonRows rows={1} />
            )}
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
