// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, EmptyState, Mono, Notice, PageHeader, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { ListChecks } from 'lucide-react';
import { useApi, useOptionalApi, useToolQuery, useEvery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { mayShow, useMay } from '../shared/may.tsx';
import type { Translate } from '../i18n/translator.ts';
import { ModulePage } from '../pages/module-page.tsx';
import { PersonName } from '../shared/people.tsx';
import { NotDone } from '../records/list/not-done.tsx';
import { useToast } from '../shell/toasts.tsx';
import { errorOf } from '../api/tools.ts';
import { contactKind, opportunityKind } from '../records/kinds.ts';

type Job = ToolOutput<'records.bulk.list'>['jobs'][number];

const GOING = new Set(['scheduled', 'queued', 'running', 'waiting']);

export function BulkHistoryScreen() {
  const { subAccountId } = useParams({ from: '/s/$subAccountId/contacts/bulk-actions' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="contacts" />;
  return <BulkHistory key={subAccountId} kind="contact" />;
}

export function OpportunitiesBulkHistoryScreen() {
  const { subAccountId } = useParams({ from: '/s/$subAccountId/opportunities/bulk-actions' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="opportunities" />;
  return <BulkHistory key={subAccountId} kind="opportunity" />;
}

function fieldName(t: Translate, kind: string, field: unknown): string {
  if (typeof field !== 'string') return '';
  const standard = (kind === 'opportunity' ? opportunityKind([]) : contactKind).standardFields.find((f) => f.key === field);
  return standard ? t(standard.label) : field;
}

function actionText(t: Translate, job: Job): string {
  const a = job.action as { type: string; tags?: unknown; field?: unknown; value?: unknown; channel?: unknown };
  const tags = Array.isArray(a.tags) ? a.tags.filter((x): x is string => typeof x === 'string').join(', ') : '';
  switch (a.type) {
    case 'tags.add':
      return t('crm.bulkHistory.action.tagsAdd', { tags });
    case 'tags.remove':
      return t('crm.bulkHistory.action.tagsRemove', { tags });
    case 'update':
      return a.field === 'ownerId' ? (a.value === null ? t('crm.bulkHistory.action.ownerClear') : t('crm.bulkHistory.action.owner')) : t('crm.bulkHistory.action.field', { field: fieldName(t, job.kind, a.field) });
    case 'delete':
      return t('crm.bulkHistory.action.delete');
    case 'enrol':
      return t('crm.bulkHistory.action.enrol');
    case 'send':
      return a.channel === 'email' ? t('crm.bulkHistory.action.sendEmail') : t('crm.bulkHistory.action.sendSms');
    case 'review-request':
      return t('crm.bulkHistory.action.review');
    default:
      return a.type;
  }
}

function tone(status: Job['status']): 'neutral' | 'accent' | 'success' | 'warning' {
  if (status === 'finished') return 'success';
  if (status === 'cancelled') return 'neutral';
  if (status === 'waiting' || status === 'scheduled') return 'warning';
  return 'accent';
}

function StatusBadge({ job }: { job: Job }) {
  const { t } = useApp();
  if (job.status !== 'finished' || job.failed === 0) return <Badge tone={tone(job.status)}>{t(`crm.bulkHistory.status.${job.status}`)}</Badge>;
  return job.done === 0 ? <Badge tone="danger">{t('crm.bulkHistory.status.failed')}</Badge> : <Badge tone="warning">{t('crm.bulkHistory.status.finished')}</Badge>;
}

function BulkHistory({ kind }: { kind: 'contact' | 'opportunity' }) {
  const { t, format } = useApp();
  const api = useApi();
  const { may, probe } = useMay(['records.bulk.cancel'], { failedIsNone: true });
  const toast = useToast();
  const list = useToolQuery('records.bulk.list', {});
  const jobs = (list.data?.jobs ?? []).filter((j) => kind === 'contact' || j.kind === kind);
  const going = jobs.some((j) => GOING.has(j.status));

  useEvery(going, list.refresh);

  const stop = (job: Job) => void api.call('records.bulk.cancel', { id: job.id }).then(() => api.cache.invalidate('records.bulk.list'), (caught) => toast({ message: errorOf(caught).message, tone: 'danger' }));
  const when = (at: string | null | undefined) => (at ? format.dateTime(new Date(at)) : '–');

  return (
    <div className="flex min-h-full flex-col" data-testid="bulk-history">
      {probe}
      <PageHeader title={t('crm.bulkHistory.title')} />
      <div className="px-4 pb-6 md:px-6">
        {list.error ? <Notice tone="danger" title={list.error.message} /> : null}
        {list.loading ? (
          <div className="flex flex-col gap-2 rounded-md border border-border p-3" aria-busy>
            {Array.from({ length: 4 }, (_, i) => (
              <Skeleton key={i} className="w-1/2" />
            ))}
          </div>
        ) : jobs.length === 0 && !list.error ? (
          <EmptyState icon={ListChecks} title={t('crm.bulkHistory.empty')} />
        ) : jobs.length ? (
          <div className="overflow-x-auto">
            <Table data-testid="bulk-history-table">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('crm.bulkHistory.col.action')}</TableHead>
                  <TableHead>{t('crm.bulkHistory.col.status')}</TableHead>
                  <TableHead>{t('crm.bulkHistory.col.by')}</TableHead>
                  <TableHead>{t('crm.bulkHistory.col.created')}</TableHead>
                  <TableHead>{t('crm.bulkHistory.col.completed')}</TableHead>
                  <TableHead>{t('crm.bulkHistory.col.results')}</TableHead>
                  <TableHead>
                    <span className="sr-only">{t('crm.bulkHistory.col.actions')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {jobs.map((job) => (
                  <TableRow key={job.id} data-testid="bulk-history-row">
                    <TableCell className="text-body-medium text-text">{actionText(t, job)}</TableCell>
                    <TableCell className="min-w-56 py-2 whitespace-normal">
                      <StatusBadge job={job} />
                      {job.waitingFor ? <p className="mt-1 text-small text-text-muted">{job.waitingFor.detail}</p> : null}
                      {job.reasons?.map((r) => (
                        <p key={r.reason} className="mt-1 text-small text-text-muted">
                          {format.number(r.count)} × {r.reason}
                        </p>
                      ))}
                    </TableCell>
                    <TableCell className="text-text-secondary">{job.createdBy.kind === 'user' ? <PersonName userId={job.createdBy.id} /> : t('crm.bulkHistory.byAgent')}</TableCell>
                    <TableCell>
                      <Mono className="text-text-secondary">{when(job.createdAt)}</Mono>
                    </TableCell>
                    <TableCell>
                      <Mono className="text-text-secondary">{when(job.finishedAt)}</Mono>
                    </TableCell>
                    <TableCell>
                      <Mono className="text-text-secondary">
                        {t('records.bulk.results', { done: format.number(job.done), skipped: format.number(job.skipped), failed: format.number(job.failed), total: format.number(job.total) })}
                      </Mono>
                      {job.kind === 'contact' ? <NotDone jobId={job.id} count={job.skipped + job.failed} /> : null}
                    </TableCell>
                    <TableCell className="text-end">
                      {GOING.has(job.status) && mayShow(may, 'records.bulk.cancel') ? (
                        <Button variant="ghost" size="sm" onClick={() => stop(job)} data-testid="bulk-history-stop">
                          {t('records.bulk.cancelJob')}
                        </Button>
                      ) : null}
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </div>
        ) : null}
      </div>
    </div>
  );
}
