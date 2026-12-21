// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Checkbox, Icon, Input, Label, Notice, Popover, PopoverContent, PopoverTrigger, Skeleton, Switch } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { ArrowRight, ChevronDown, Copy, Plus, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { fromZonedInput, toZonedInput } from '../../i18n/format.ts';
import { useZone } from '../../marketing/common.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { ReadNotice } from '../../settings/access.tsx';
import { useAct } from '../../shared/act.tsx';
import { mayShow, useMay } from '../../shared/may.tsx';
import { PeoplePicker } from '../../shared/people.tsx';

const TOOLS = ['workflows.error-notifications.set', 'workflows.scheduled-pauses.update'] as const;

export function WorkflowsSettingsScreen() {
  const { subAccountId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId) return <ModulePage module="automation" />;
  return <GlobalSettings />;
}

function GlobalSettings() {
  const { t } = useApp();
  const act = useAct();
  const current = useToolQuery('workflows.error-notifications.get', {});
  const { may, probe } = useMay(TOOLS);
  const readOnly = !mayShow(may, 'workflows.error-notifications.set');
  const [busy, setBusy] = useState(false);
  const save = async (change: { enabled?: boolean; admins?: boolean; userIds?: string[] }) => {
    setBusy(true);
    await act({
      tool: 'workflows.error-notifications.set',
      input: change,
      done: (r) => t(r.enabled ? 'automation.globalSettings.saved' : 'automation.globalSettings.off'),
      refresh: ['workflows.error-notifications.get'],
    });
    setBusy(false);
  };
  const now = current.data;
  return (
    <div className="flex max-w-4xl flex-col gap-4 p-4 md:p-6" data-testid="workflows-settings">
      {probe}
      <h2 className="sr-only">{t('automation.tab.workflowSettings')}</h2>
      <Card title={t('automation.globalSettings.notifications')} data-testid="workflows-error-notifications">
        <div className="flex flex-col gap-4 px-4 pb-4">
          {current.error ? <ReadNotice title={t('automation.globalSettings.readError')} error={current.error} /> : null}
          {!now && !current.error ? <Skeleton className="h-24 w-full" /> : null}
          {now ? (
            <>
              <div className="flex items-center justify-between gap-4">
                <Label htmlFor="error-notifications-on">{t('automation.globalSettings.errors')}</Label>
                <Switch id="error-notifications-on" checked={now.enabled} disabled={readOnly || busy} onCheckedChange={(on) => void save({ enabled: on })} data-testid="error-notifications-on" />
              </div>
              {now.enabled ? (
                <div className="flex flex-col gap-3 border-t border-border pt-4">
                  <div className="flex items-center gap-2">
                    <Checkbox id="error-notifications-admins" checked={now.admins} disabled={readOnly || busy} onCheckedChange={(on) => void save({ admins: on === true })} data-testid="error-notifications-admins" />
                    <Label htmlFor="error-notifications-admins">{t('automation.globalSettings.admins')}</Label>
                  </div>
                  <div className="flex flex-col gap-1.5">
                    <Label htmlFor="error-notifications-users">{t('automation.globalSettings.users')}</Label>
                    <PeoplePicker id="error-notifications-users" value={now.userIds} disabled={readOnly || busy} label={t('automation.globalSettings.users')} onChange={(userIds) => void save({ userIds })} />
                  </div>
                </div>
              ) : null}
            </>
          ) : null}
        </div>
      </Card>
      <PausesCard readOnly={!mayShow(may, 'workflows.scheduled-pauses.update')} />
    </div>
  );
}

type Pause = ToolOutput<'workflows.scheduled-pauses.list'>['pauses'][number];

interface Row {
  key: string;
  id: string | null;
  name: string;
  from: string;
  to: string;
  yearly: boolean;
  timeZone: string;
  workflowIds: string[];
}

let newKeys = 0;
const rowOf = (p: Pause): Row => ({ key: p.id, id: p.id, name: p.name, from: toZonedInput(p.from, p.timeZone), to: toZonedInput(p.to, p.timeZone), yearly: p.yearly, timeZone: p.timeZone, workflowIds: p.workflowIds });
const FIELDS = ['from', 'to', 'workflowIds', 'id', 'name'] as const;

function WorkflowsChoice({ value, onChange, disabled, testId }: { value: readonly string[]; onChange: (ids: string[]) => void; disabled: boolean; testId: string }) {
  const { t, format } = useApp();
  const names = useToolQuery('workflows.map.get', {});
  const all = names.data?.workflows ?? [];
  const label = value.length === 0 ? t('automation.globalSettings.pickWorkflows') : t('automation.globalSettings.workflowCount', { count: format.number(value.length) });
  return (
    <Popover>
      <PopoverTrigger asChild>
        <Button variant="secondary" disabled={disabled} data-testid={testId}>
          {label}
          <Icon icon={ChevronDown} size="sm" />
        </Button>
      </PopoverTrigger>
      <PopoverContent align="start" className="flex max-h-80 w-80 max-w-full flex-col gap-1 overflow-y-auto" aria-label={t('automation.globalSettings.workflows')}>
        {all.length === 0 ? <p className="text-body text-text-muted">{t('automation.globalSettings.noWorkflows')}</p> : null}
        {all.map((w) => {
          const id = `${testId}-${w.id}`;
          return (
            <div key={w.id} className="flex items-center gap-2 py-1">
              <Checkbox id={id} checked={value.includes(w.id)} onCheckedChange={(on) => onChange(on === true ? [...value, w.id] : value.filter((x) => x !== w.id))} />
              <Label htmlFor={id} className="min-w-0 truncate">
                {w.name}
              </Label>
            </div>
          );
        })}
      </PopoverContent>
    </Popover>
  );
}

function PausesCard({ readOnly }: { readOnly: boolean }) {
  const { t, format } = useApp();
  const act = useAct();
  const zone = useZone();
  const list = useToolQuery('workflows.scheduled-pauses.list', {});
  const names = useToolQuery('workflows.map.get', {});
  const nameOf = (id: string) => names.data?.workflows.find((w) => w.id === id)?.name ?? t('automation.list.review.unnamed');
  const [rows, setRows] = useState<Row[] | null>(null);
  const [seen, setSeen] = useState(list.data);
  if (list.data !== seen) {
    setSeen(list.data);
    setRows(null);
  }
  const shown = rows ?? (list.data?.pauses ?? []).map(rowOf);
  const most = list.data?.most ?? 15;
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const live = new Map((list.data?.pauses ?? []).map((p) => [p.id, p]));
  const change = (key: string, patch: Partial<Row>) => setRows(shown.map((r) => (r.key === key ? { ...r, ...patch } : r)));
  const add = (like?: Row) => {
    newKeys += 1;
    const fresh: Row = like ? { ...like, id: null, key: `new-${newKeys}` } : { key: `new-${newKeys}`, id: null, name: '', from: '', to: '', yearly: false, timeZone: zone, workflowIds: [] };
    setRows([...shown, fresh]);
  };
  const save = async () => {
    setBusy(true);
    setError(null);
    const pauses = shown.map((r) => ({
      ...(r.id ? { id: r.id } : {}),
      ...(r.name.trim() ? { name: r.name.trim() } : {}),
      from: fromZonedInput(r.from, r.timeZone) ?? r.from,
      to: fromZonedInput(r.to, r.timeZone) ?? r.to,
      yearly: r.yearly,
      timeZone: r.timeZone,
      workflowIds: r.workflowIds,
    }));
    await act({
      tool: 'workflows.scheduled-pauses.update',
      input: { pauses },
      done: () => t('automation.globalSettings.pausesSaved'),
      refresh: ['workflows.scheduled-pauses.list'],
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
  };
  const atRow = (i: number) => FIELDS.map((f) => error?.fieldMessage(`pauses.${String(i)}.${f}`)).find((m) => m);
  return (
    <Card
      title={t('automation.globalSettings.pauses')}
      actions={
        readOnly ? null : (
          <Button size="sm" variant="primary" disabled={rows === null || busy} onClick={() => void save()} data-testid="pauses-save">
            {t('automation.globalSettings.save')}
          </Button>
        )
      }
      data-testid="workflows-pauses"
    >
      <div className="flex flex-col gap-3 px-4 pb-4">
        <p className="text-small text-text-muted">{t('automation.globalSettings.pausesDescription')}</p>
        {list.error ? <ReadNotice title={t('automation.globalSettings.readError')} error={list.error} /> : null}
        {!list.data && !list.error ? <Skeleton className="h-16 w-full" /> : null}
        {error && !shown.some((_, i) => atRow(i)) ? <Notice tone="danger" title={t('automation.globalSettings.notSaved')} description={error.message} /> : null}
        <ol className="flex flex-col gap-2">
          {shown.map((r, i) => {
            const running = r.id ? live.get(r.id) : undefined;
            const problem = atRow(i);
            return (
              <li key={r.key} className="flex flex-col gap-2 rounded-md border border-border p-3" data-testid="pause-row">
                <div className="flex flex-wrap items-center gap-2">
                  <Input className="w-44" aria-label={t('automation.globalSettings.pauseName')} placeholder={t('automation.globalSettings.pauseName')} value={r.name} disabled={readOnly} onChange={(e) => change(r.key, { name: e.target.value })} />
                  <div className="flex items-center gap-1">
                    <Input className="w-52" type="datetime-local" aria-label={t('automation.globalSettings.starts')} value={r.from} max={r.to || undefined} disabled={readOnly} onChange={(e) => change(r.key, { from: e.target.value })} data-testid="pause-from" />
                    <Icon icon={ArrowRight} size="sm" className="shrink-0 text-text-muted rtl:-scale-x-100" />
                    <Input className="w-52" type="datetime-local" aria-label={t('automation.globalSettings.ends')} value={r.to} min={r.from || undefined} disabled={readOnly} onChange={(e) => change(r.key, { to: e.target.value })} data-testid="pause-to" />
                  </div>
                  <WorkflowsChoice value={r.workflowIds} onChange={(ids) => change(r.key, { workflowIds: ids })} disabled={readOnly} testId={`pause-workflows-${String(i)}`} />
                  <div className="flex items-center gap-2">
                    <Checkbox id={`pause-yearly-${r.key}`} checked={r.yearly} disabled={readOnly} onCheckedChange={(on) => change(r.key, { yearly: on === true })} />
                    <Label htmlFor={`pause-yearly-${r.key}`}>{t('automation.globalSettings.yearly')}</Label>
                  </div>
                  {running?.active ? <Badge tone="warning">{t('automation.globalSettings.running')}</Badge> : null}
                  {readOnly ? null : (
                    <div className="ms-auto flex items-center gap-1">
                      <Button size="icon-sm" variant="ghost" aria-label={t('automation.globalSettings.copyPause')} disabled={shown.length >= most} onClick={() => add(r)} data-testid="pause-copy">
                        <Icon icon={Copy} size="sm" />
                      </Button>
                      <Button size="icon-sm" variant="ghost" aria-label={t('automation.globalSettings.deletePause')} onClick={() => setRows(shown.filter((x) => x.key !== r.key))} data-testid="pause-delete">
                        <Icon icon={Trash2} size="sm" />
                      </Button>
                    </div>
                  )}
                </div>
                {r.timeZone !== zone ? <p className="text-caption text-text-muted">{t('automation.globalSettings.inZone', { zone: r.timeZone.replace(/_/g, ' ') })}</p> : null}
                {running?.active && running.pausedWorkflowIds.length ? (
                  <p className="text-caption text-text-secondary">{t('automation.globalSettings.pausedNow', { list: format.list(running.pausedWorkflowIds.map(nameOf)) })}</p>
                ) : null}
                {problem ? (
                  <p className="text-caption text-danger" role="alert">
                    {problem}
                  </p>
                ) : null}
              </li>
            );
          })}
        </ol>
        {readOnly ? null : (
          <Button size="sm" variant="ghost" className="self-start" disabled={shown.length >= most} onClick={() => add()} data-testid="pause-add">
            <Icon icon={Plus} size="sm" />
            {t('automation.globalSettings.addDate')}
          </Button>
        )}
      </div>
    </Card>
  );
}
