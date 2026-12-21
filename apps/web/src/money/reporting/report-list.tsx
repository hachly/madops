// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, FieldRow, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { FileBarChart, Plus } from 'lucide-react';
import { Suspense, useState } from 'react';
import { useAllowed } from '../../api/boot.ts';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { LoadingRows, ReadState, useAct } from '../common.tsx';
import { LIBRARY, REPORTS_READS, type Report } from './types.ts';
import { CreateFooter } from '../../shared/create-dialog.tsx';
import { preloadable, usePrepareOnIntent } from '../../routes/intent.ts';
import { reportPage } from '../../routes/tabs.ts';
import type { ReportScope } from './reports.tsx';

const BLANK = 'blank';
const FROM_DASHBOARD = 'dashboard';

const { View: ReportPage, prepare: prepareReport } = preloadable(reportPage);

export function ReportsView({ scope, reportId, onOpen }: { scope: ReportScope; reportId: string | null; onOpen: (id: string | null) => void }) {
  if (!reportId) return <ReportList scope={scope} onOpen={onOpen} />;
  return (
    <Suspense fallback={<LoadingRows />}>
      <ReportPage key={reportId} id={reportId} scope={scope} onBack={() => onOpen(null)} />
    </Suspense>
  );
}

function periodWord(t: ReturnType<typeof useApp>['t'], report: Pick<Report, 'period'>): string {
  return 'preset' in report.period ? t(`money.report.preset.${report.period.preset}` as MessageKey) : t('money.reports.customPeriod');
}

function ReportList({ scope, onOpen }: { scope: ReportScope; onOpen: (id: string) => void }) {
  const { t } = useApp();
  const prepare = usePrepareOnIntent(prepareReport);
  const [creating, setCreating] = useState(false);
  const list = useToolQuery('reports.list', {});
  const { allowed } = useAllowed(['reports.create']);
  const canCreate = allowed?.has('reports.create') === true;
  return (
    <div className="flex flex-col gap-3" data-testid={`reports-${scope}`}>
      {!canCreate || list.data?.reports.length === 0 ? null : (
        <div className="flex flex-wrap items-center justify-end gap-2">
          <Button size="sm" variant="primary" onClick={() => setCreating(true)} data-testid="report-new">
            <Icon icon={Plus} size="sm" />
            {t('money.reports.new')}
          </Button>
        </div>
      )}
      <ReadState
        query={list}
        empty={(d) => d.reports.length === 0}
        icon={FileBarChart}
        emptyTitle={t('money.reports.empty')}
        emptyAction={canCreate ? (
          <Button variant="primary" onClick={() => setCreating(true)} data-testid="report-new">
            {t('money.reports.new')}
          </Button>
        ) : null}
        testId="reports"
      >
        {(d) => (
          <ul className="flex flex-col divide-y divide-border rounded-md border border-border bg-surface" aria-label={t('money.reports.title')}>
            {d.reports.map((r) => (
              <li key={r.id}>
                <button type="button" {...prepare} className="flex w-full items-center gap-3 px-3 py-2 text-start hover:bg-hover focus-visible:outline-2 focus-visible:outline-accent" onClick={() => onOpen(r.id)} data-testid="report-row" data-name={r.name}>
                  <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                    <span className="truncate text-body-medium text-text">{r.name}</span>
                    <span className="truncate text-small text-text-muted">{periodWord(t, r)}</span>
                  </span>
                  {r.access === 'view' ? <Badge tone="neutral">{t('money.reports.viewOnly')}</Badge> : null}
                </button>
              </li>
            ))}
          </ul>
        )}
      </ReadState>
      {creating && canCreate ? <NewReportDialog scope={scope} onClose={() => setCreating(false)} onMade={onOpen} /> : null}
    </div>
  );
}

function NewReportDialog({ scope, onClose, onMade }: { scope: ReportScope; onClose: () => void; onMade: (id: string) => void }) {
  const { t } = useApp();
  const act = useAct();
  const [name, setName] = useState('');
  const [from, setFrom] = useState<string>(BLANK);
  const [dashboardId, setDashboardId] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const dashboards = useToolQuery('dashboards.list', scope === 'sub-account' && from === FROM_DASHBOARD ? {} : null);
  const make = async () => {
    setError(null);
    const library = LIBRARY.find((l) => l === from);
    const made = await act({
      tool: 'reports.create',
      input: {
        name: name.trim(),
        ...(library ? { library } : {}),
        ...(from === FROM_DASHBOARD ? { dashboardId } : {}),
      },
      refresh: REPORTS_READS,
      done: (r) => t('money.reports.created', { name: r.name }),
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (made) {
      onClose();
      onMade(made.id);
    }
  };
  const ready = name.trim().length > 0 && (from !== FROM_DASHBOARD || dashboardId !== '');
  return (
    <Dialog open onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={t('money.reports.new')} closeLabel={t('shell.close')} data-testid="report-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void make();
          }}
        >
          {error ? <Notice tone="danger" title={t('money.report.refused')} description={error.message} /> : null}
          <FieldRow label={t('money.report.name')} htmlFor="report-name">
            <Input id="report-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} data-testid="report-name" />
          </FieldRow>
          <FieldRow label={t('money.reports.startFrom')} htmlFor="report-from">
            <Select value={from} onValueChange={setFrom}>
              <SelectTrigger id="report-from" data-testid="report-from">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={BLANK}>{t('money.reports.blank')}</SelectItem>
                {LIBRARY.map((l) => (
                  <SelectItem key={l} value={l} data-testid={`report-from-${l}`}>
                    {t(`money.reports.library.${l}` as MessageKey)}
                  </SelectItem>
                ))}
                {scope === 'sub-account' ? (
                  <SelectItem value={FROM_DASHBOARD} data-testid="report-from-dashboard">
                    {t('money.reports.fromDashboard')}
                  </SelectItem>
                ) : null}
              </SelectContent>
            </Select>
          </FieldRow>
          {from === FROM_DASHBOARD ? (
            <FieldRow label={t('money.report.dashboard')} htmlFor="report-dashboard">
              <Select value={dashboardId} onValueChange={setDashboardId}>
                <SelectTrigger id="report-dashboard" data-testid="report-dashboard">
                  <SelectValue placeholder={t('money.reports.chooseDashboard')} />
                </SelectTrigger>
                <SelectContent>
                  {(dashboards.data?.dashboards ?? []).map((d) => (
                    <SelectItem key={d.id} value={d.id}>
                      {d.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FieldRow>
          ) : null}
          <CreateFooter onCancel={onClose} action={t('money.report.create')} disabled={!ready} testId="report-create" />
        </form>
      </DialogContent>
    </Dialog>
  );
}
