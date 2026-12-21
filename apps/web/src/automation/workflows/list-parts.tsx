// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, cn, EmptyState, Icon, Input, Notice, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Tooltip } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { ArrowRight, ChevronLeft, ChevronRight, CircleCheck } from 'lucide-react';
import { type ReactNode, useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';

type WorkflowRow = ToolOutput<'workflows.list'>['workflows'][number];
type TriggerKind = ToolOutput<'workflows.triggers.list'>['triggers'][number];
export type Problem = ToolOutput<'workflows.problems.list'>['problems'][number];

export interface ListTab {
  id: string;
  label: string;
  count?: number;
  current: boolean;
  onSelect: () => void;
  testId: string;
}

export function ListTabs({ label, tabs }: { label: string; tabs: ListTab[] }) {
  const { format } = useApp();
  return (
    <nav aria-label={label} className="mx-4 flex min-h-10 items-end gap-6 border-b border-border md:mx-6">
      {tabs.map((tab) => (
        <button
          key={tab.id}
          type="button"
          aria-current={tab.current ? 'page' : undefined}
          onClick={tab.onSelect}
          className={cn(
            '-mb-px inline-flex h-control-lg items-center gap-2 border-b-2 px-1 text-body-medium whitespace-nowrap transition-colors',
            tab.current ? 'border-accent text-text-accent' : 'border-transparent text-text-secondary hover:text-text',
          )}
          data-testid={tab.testId}
        >
          {tab.label}
          {tab.count ? <Badge tone="warning">{format.number(tab.count)}</Badge> : null}
        </button>
      ))}
    </nav>
  );
}

function Figure({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col gap-1">
      <dt className="truncate text-small text-text-muted">{label}</dt>
      <dd className="font-mono text-heading text-text">{children}</dd>
    </div>
  );
}

function Untracked({ value, why }: { value: number | null; why: string }) {
  const { t, format } = useApp();
  if (value !== null) return <>{format.number(value)}</>;
  return (
    <Tooltip label={why}>
      <span tabIndex={0} aria-label={why} className="text-text-muted">
        {t('automation.history.none')}
      </span>
    </Tooltip>
  );
}

export function StatsStrip({ workflow, kinds }: { workflow: WorkflowRow; kinds: readonly TriggerKind[] }) {
  const { t, format } = useApp();
  const stats = useToolQuery('workflows.stats.get', { workflowId: workflow.id });
  const messages = useToolQuery('workflows.messages.stats', { workflowIds: [workflow.id] });
  const sent = messages.data?.workflows.find((m) => m.workflowId === workflow.id);
  const totals = stats.data?.totals;
  const figure = (value: number | undefined) => (value === undefined ? <Skeleton className="mt-1 h-4 w-10" /> : format.number(value));
  const triggers = stats.data?.triggers ?? [];
  return (
    <div className="flex flex-col gap-3 py-3 whitespace-normal" data-testid="workflow-stats">
      {stats.error ? <Notice tone="danger" title={t('automation.list.stats.readError')} description={stats.error.message} /> : null}
      <dl className="grid grid-cols-2 gap-x-6 gap-y-3 sm:grid-cols-5">
        <Figure label={t('automation.list.stats.version')}>{workflow.liveVersion !== null ? t('automation.editor.liveVersion', { number: workflow.liveVersion }) : <span className="font-sans text-body text-text-muted">{t('automation.list.noVersion')}</span>}</Figure>
        <Figure label={t('automation.list.stats.enrolled')}>{figure(totals?.enrolled)}</Figure>
        <Figure label={t('automation.list.stats.active')}>{figure(totals?.active)}</Figure>
        <Figure label={t('automation.list.stats.finished')}>{figure(totals?.finished)}</Figure>
        <Figure label={t('automation.list.stats.ended')}>{figure(totals?.ended)}</Figure>
      </dl>
      {messages.error ? <Notice tone="danger" title={t('automation.list.stats.readError')} description={messages.error.message} /> : null}
      {sent?.email ? (
        <div className="flex flex-col gap-2" data-testid="workflow-email-stats">
          <h3 className="text-small text-text-secondary">{t('automation.list.stats.email')}</h3>
          <dl className="grid grid-cols-2 gap-x-6 gap-y-3 sm:grid-cols-5">
            <Figure label={t('automation.list.stats.delivered')}>{format.number(sent.email.delivered)}</Figure>
            <Figure label={t('automation.list.stats.opened')}>
              <Untracked value={sent.email.opened} why={t('automation.list.stats.trackingOff')} />
            </Figure>
            <Figure label={t('automation.list.stats.clicked')}>
              <Untracked value={sent.email.clicked} why={t('automation.list.stats.trackingOff')} />
            </Figure>
            <Figure label={t('automation.list.stats.replied')}>{format.number(sent.email.replied)}</Figure>
            <Figure label={t('automation.list.stats.bounced')}>{format.number(sent.email.bounced)}</Figure>
          </dl>
        </div>
      ) : null}
      {sent?.sms ? (
        <div className="flex flex-col gap-2" data-testid="workflow-sms-stats">
          <h3 className="text-small text-text-secondary">{t('automation.list.stats.sms')}</h3>
          <dl className="grid grid-cols-2 gap-x-6 gap-y-3 sm:grid-cols-5">
            <Figure label={t('automation.list.stats.delivered')}>{format.number(sent.sms.delivered)}</Figure>
            <Figure label={t('automation.list.stats.clicked')}>
              <Untracked value={sent.sms.clicked} why={t('automation.list.stats.notTracked')} />
            </Figure>
            <Figure label={t('automation.list.stats.failed')}>{format.number(sent.sms.failed)}</Figure>
          </dl>
        </div>
      ) : null}
      {triggers.length > 1 ? (
        <p className="text-small text-text-secondary">
          {t('automation.list.stats.byTrigger', {
            list: format.list(triggers.map((tr) => t('automation.list.stats.trigger', { trigger: kinds.find((k) => k.kind === tr.kind)?.description ?? tr.kind, count: format.number(tr.enrolled) }))),
          })}
        </p>
      ) : null}
    </div>
  );
}

export function ReviewTable({ subAccountId, problems, loading, nameOf }: { subAccountId: string; problems: readonly Problem[]; loading: boolean; nameOf: (id: string) => string | null }) {
  const { t, format } = useApp();
  if (!loading && problems.length === 0) return <EmptyState icon={CircleCheck} title={t('automation.list.review.empty')} />;
  return (
    <div className="overflow-x-auto">
      <Table aria-label={t('automation.list.review.title')} aria-busy={loading}>
        <TableHeader>
          <tr>
            <TableHead>{t('automation.list.review.workflowName')}</TableHead>
            <TableHead>{t('automation.list.review.problem')}</TableHead>
            <TableHead className="w-44">{t('automation.list.review.lastOccurred')}</TableHead>
            <TableHead className="w-32 text-end">{t('automation.list.review.waiting')}</TableHead>
            <TableHead className="w-56">{t('automation.list.review.action')}</TableHead>
          </tr>
        </TableHeader>
        <TableBody>
          {loading
            ? Array.from({ length: 3 }, (_, i) => (
                <TableRow key={i}>
                  {Array.from({ length: 5 }, (__, j) => (
                    <TableCell key={j}>
                      <Skeleton className="w-24" />
                    </TableCell>
                  ))}
                </TableRow>
              ))
            : problems.map((p) => {
                const name = nameOf(p.workflowId) ?? t('automation.list.review.unnamed');
                return (
                  <TableRow key={p.id} data-testid="review-row">
                    <TableCell className="text-body-medium text-text">{name}</TableCell>
                    <TableCell className="max-w-none whitespace-normal">
                      <div className="flex flex-col gap-0.5">
                        <span className="text-text">{p.message}</span>
                        <span className="text-caption text-text-secondary">{p.fix}</span>
                      </div>
                    </TableCell>
                    <TableCell>{p.lastAt ? <span className="font-mono text-mono-meta text-text-secondary">{format.dateTime(new Date(p.lastAt))}</span> : null}</TableCell>
                    <TableCell className="text-end font-mono text-mono">{format.number(p.waiting)}</TableCell>
                    <TableCell>
                      <div className="flex flex-wrap gap-1">
                        <Button asChild size="sm" variant="secondary">
                          <Link
                            to="/s/$subAccountId/automation/workflows/$workflowId"
                            params={{ subAccountId, workflowId: p.workflowId }}
                            search={p.stepId ? { step: p.stepId } : {}}
                            aria-label={t('automation.list.review.openNamed', { name })}
                            data-testid="review-open"
                          >
                            {t(p.stepId ? 'automation.list.review.openStep' : 'automation.list.review.open')}
                          </Link>
                        </Button>
                        <Button asChild size="sm" variant="ghost">
                          <Link
                            to="/s/$subAccountId/automation/workflows/$workflowId"
                            params={{ subAccountId, workflowId: p.workflowId }}
                            search={p.stepId ? { tab: 'logs', step: p.stepId, outcome: 'waiting' } : { tab: 'logs' }}
                            aria-label={t('automation.list.review.logsNamed', { name })}
                            data-testid="review-logs"
                          >
                            {t('automation.list.review.logs')}
                          </Link>
                        </Button>
                      </div>
                    </TableCell>
                  </TableRow>
                );
              })}
        </TableBody>
      </Table>
    </div>
  );
}

export function useCursorPages(input: object) {
  const key = JSON.stringify(input);
  const [pages, setPages] = useState<{ key: string; cursors: string[] }>({ key, cursors: [] });
  const cursors = pages.key === key ? pages.cursors : [];
  const cursor = cursors.at(-1);
  return {
    cursorInput: cursor === undefined ? {} : { cursor },
    page: cursors.length + 1,
    next: (cursorAfter: string) => setPages({ key, cursors: [...cursors, cursorAfter] }),
    previous: () => setPages({ key, cursors: cursors.slice(0, -1) }),
  };
}

export function CursorPager({ pages, cursor, testId }: { pages: ReturnType<typeof useCursorPages>; cursor: string | null | undefined; testId: string }) {
  const { t, format } = useApp();
  if (pages.page === 1 && !cursor) return null;
  return (
    <nav className="flex items-center justify-end gap-2" aria-label={t('automation.list.pages')} data-testid={testId}>
      <Button size="sm" variant="ghost" disabled={pages.page === 1} onClick={pages.previous}>
        <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
        {t('automation.list.previousPage')}
      </Button>
      <span className="text-small text-text-secondary">{t('automation.list.page', { page: format.number(pages.page) })}</span>
      <Button size="sm" variant="ghost" disabled={!cursor} onClick={() => (cursor ? pages.next(cursor) : undefined)}>
        {t('automation.list.nextPage')}
        <Icon icon={ChevronRight} size="sm" className="rtl:-scale-x-100" />
      </Button>
    </nav>
  );
}

export function dayStart(day: string): string {
  return new Date(`${day}T00:00:00`).toISOString();
}
export function dayEnd(day: string): string {
  return new Date(`${day}T23:59:59.999`).toISOString();
}

export function DateRange({ from, to, onFrom, onTo, label, testId }: { from: string; to: string; onFrom: (day: string) => void; onTo: (day: string) => void; label: string; testId: string }) {
  const { t } = useApp();
  return (
    <div className="flex items-center gap-1 rounded-md border border-border-strong bg-surface ps-1" role="group" aria-label={label} data-testid={testId}>
      <Input className="w-36 border-0" type="date" aria-label={t('automation.history.from')} value={from} max={to || undefined} onChange={(e) => onFrom(e.target.value)} />
      <Icon icon={ArrowRight} size="sm" className="shrink-0 text-text-muted rtl:-scale-x-100" />
      <Input className="w-36 border-0" type="date" aria-label={t('automation.history.to')} value={to} min={from || undefined} onChange={(e) => onTo(e.target.value)} />
    </div>
  );
}
