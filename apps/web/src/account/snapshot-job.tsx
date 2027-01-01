// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Notice } from '@mados/ui';
import { useState } from 'react';
import { useApi, useEvery, useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { useSettingsChange } from '../settings/access.tsx';
import { useToast } from '../shell/toasts.tsx';
import { errorOf } from './parts.tsx';

export type Job = ToolOutput<'snapshots.jobs.pause'>;
type Result = Job['results'][number];

export const JOB_TOOLS = ['snapshots.jobs.pause', 'snapshots.jobs.switch-on'] as const;
type Allowed = (tool: (typeof JOB_TOOLS)[number]) => boolean;

const NAMED_AT_MOST = 8;
const offIn = (result: Result) => result.copied.filter((c) => c.canSwitchOn);

export function PauseButton({ job, allowed }: { job: Job; allowed: Allowed }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [busy, setBusy] = useState(false);
  if (!allowed('snapshots.jobs.pause') || (job.status !== 'running' && job.status !== 'paused')) return null;
  const resume = job.status === 'paused';
  return (
    <Button
      size="sm"
      variant="secondary"
      disabled={busy}
      data-testid={resume ? 'snapshot-job-resume' : 'snapshot-job-pause'}
      onClick={() => {
        setBusy(true);
        void change({
          tool: 'snapshots.jobs.pause',
          input: { jobId: job.jobId, ...(resume ? { resume: true } : {}) },
          done: () => (resume ? t('snapshots.job.resumed') : t('snapshots.job.paused')),
          refresh: ['snapshots.history.get'],
          manage: false,
        }).finally(() => setBusy(false));
      }}
    >
      {resume ? t('snapshots.job.resume') : t('snapshots.job.pause')}
    </Button>
  );
}

function SwitchOnButton({ job, allowed }: { job: Job; allowed: Allowed }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const off = job.results.filter((r) => offIn(r).length > 0);
  if (!allowed('snapshots.jobs.switch-on') || job.status === 'running' || job.status === 'paused' || off.length === 0) return null;
  const switchOn = async () => {
    setBusy(true);
    let left = 0;
    try {
      for (const { subAccountId } of off) {
        const { data } = await api.change('snapshots.jobs.switch-on', { jobId: job.jobId, subAccountId });
        left += offIn(data).length;
        api.cache.invalidate('snapshots.history.get');
      }
      toast({ message: left === 0 ? t('snapshots.switchedOn') : t('snapshots.stillOff', { count: left }) });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Button size="sm" variant="secondary" disabled={busy} onClick={() => void switchOn()} data-testid="snapshot-job-switch-on">
      {off.length > 1 ? t('snapshots.switchOnEverywhere') : t('snapshots.switchOn')}
    </Button>
  );
}

function ResultLines({ result }: { result: Result }) {
  const { t, format } = useApp();
  const list = (items: readonly { name: string }[]) =>
    items.length > NAMED_AT_MOST ? t('snapshots.result.items', { count: items.length }) : format.list([...new Set(items.map((i) => i.name))]);
  const lines = [
    { id: 'copied', items: result.copied, said: t('snapshots.result.copied', { list: list(result.copied) }) },
    { id: 'kept', items: result.kept, said: t('snapshots.result.kept', { list: list(result.kept) }) },
    { id: 'off', items: offIn(result), said: t('snapshots.result.off', { list: list(offIn(result)) }) },
  ].filter((line) => line.items.length > 0);
  return lines.map((line) => (
    <span key={line.id} className={line.id === 'off' ? 'text-small text-warning' : 'text-small text-text-muted'} data-testid={`snapshot-result-${line.id}`}>
      {line.said}
    </span>
  ));
}

export function JobView({ started, name, allowed, testId, title }: { started: Job; name: (id: string) => string; allowed: Allowed; testId: string; title?: (status: Job['status']) => string }) {
  const { t } = useApp();
  const read = useToolQuery('snapshots.history.get', { jobId: started.jobId });
  const job = read.data?.jobs[0] ?? started;
  const going = job.status === 'running';
  useEvery(going, read.refresh);
  return (
    <>
      <Notice tone={job.status === 'failed' ? 'danger' : 'success'} title={title?.(job.status) ?? t('snapshots.jobStatus', { status: t(`snapshots.status.${job.status}`) })} data-testid={testId} />
      <div className="flex justify-end empty:hidden">
        <PauseButton job={job} allowed={allowed} />
        <SwitchOnButton job={job} allowed={allowed} />
      </div>
      <ul className="flex flex-col divide-y divide-border">
        {job.results.map((r) => (
          <li key={r.subAccountId} className="flex flex-col gap-0.5 py-2">
            <span className="flex items-center gap-2 text-body-medium text-text">
              {name(r.subAccountId)}
              {r.status === 'done' ? null : <Badge tone={r.status === 'failed' ? 'danger' : 'neutral'}>{t(`agency.client.snapshot.result.${r.status}`)}</Badge>}
            </span>
            <ResultLines result={r} />
            {r.warnings.map((w) => (
              <span key={w} className="text-small text-text-muted">
                {w}
              </span>
            ))}
            {r.error ? <span className="text-small text-danger">{r.error}</span> : null}
          </li>
        ))}
      </ul>
    </>
  );
}
