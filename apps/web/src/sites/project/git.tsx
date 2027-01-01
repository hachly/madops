// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, FieldRow, Input, Mono, Notice, Skeleton, Switch } from '@mados/ui';
import { GitBranch } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { base64ToBlob, errorOf, saveBlob, useAct } from '../../money/common.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { BusyIcon, CONNECTING, useSignInWait } from '../../shared/sign-in-wait.tsx';
import { PROJECT_READS } from '../common.tsx';
import type { Project } from '../types.ts';
import { ReadNotice } from '../../settings/access.tsx';

const READS = ['sites.git.get', ...PROJECT_READS];

export function useDownload(project: Project) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  return async (format: 'zip' | 'bundle') => {
    try {
      const out = await api.call('sites.git.export', { projectId: project.id, format });
      saveBlob(base64ToBlob(out.bundle ?? out.content ?? '', out.contentType), out.fileName);
      toast({ message: format === 'zip' ? t('sites.git.exportedCode', { file: out.fileName }) : t('sites.git.exported', { file: out.fileName, count: out.commits ?? 0 }) });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
}

export function GitPart({ project }: { project: Project }) {
  const { t, format } = useApp();
  const act = useAct();
  const read = useToolQuery('sites.git.get', { projectId: project.id });
  const [conflicts, setConflicts] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const link = read.data?.link?.status === 'linked' ? read.data.link : null;
  const held = link?.pending;
  const heldTitle = (pending: NonNullable<typeof held>) => t(pending.state === 'waiting' ? 'sites.git.waits' : 'sites.git.refused', { commit: pending.commit.slice(0, 12) });
  const sync = async () => {
    setBusy(true);
    const out = await act({ tool: 'sites.git.sync', input: { projectId: project.id }, done: (s) => (s.link.pending ? heldTitle(s.link.pending) : s.applied.length ? t('sites.git.synced', { count: s.applied.length }) : t('sites.git.upToDate')), refresh: READS });
    setBusy(false);
    if (out) setConflicts(out.conflicts);
  };
  const download = useDownload(project);
  return (
    <section className="flex max-w-3xl flex-col gap-4" data-testid="part-git-view">
      <div className="flex items-start justify-between gap-3">
        <h2 className="text-title-sm text-text">{t('sites.git.title')}</h2>
        <div className="flex shrink-0 gap-1">
          <Button variant="ghost" onClick={() => void download('zip')} data-testid="git-export-zip">
            {t('sites.git.exportCode')}
          </Button>
          <Button variant="ghost" onClick={() => void download('bundle')} data-testid="git-export">
            {t('sites.git.export')}
          </Button>
        </div>
      </div>
      {read.error && !read.data ? <ReadNotice title={t('sites.list.readError')} error={read.error} /> : null}
      {!read.data && !read.error ? <Skeleton className="h-24 w-full" /> : null}
      {read.data && !link ? <LinkCard project={project} /> : null}
      {link ? (
        <Card title={link.repository} data-testid="git-link">
          <dl className="grid grid-cols-1 gap-x-4 gap-y-2 p-3 sm:grid-cols-2">
            <div className="flex flex-col">
              <dt className="text-caption text-text-muted">{t('sites.git.branch')}</dt>
              <dd>
                <Mono className="text-mono-meta text-text">{link.branch}</Mono>
              </dd>
            </div>
            <div className="flex flex-col">
              <dt className="text-caption text-text-muted">{t('sites.git.provider')}</dt>
              <dd className="text-body text-text">{link.provider}</dd>
            </div>
            <div className="flex flex-col">
              <dt className="text-caption text-text-muted">{t('sites.git.lastCommit')}</dt>
              <dd>
                <Mono className="text-mono-meta text-text">{link.lastCommit ? link.lastCommit.slice(0, 12) : '—'}</Mono>
              </dd>
            </div>
            <div className="flex flex-col">
              <dt className="text-caption text-text-muted">{t('sites.git.lastSynced')}</dt>
              <dd>
                <Mono className="text-mono-meta text-text">{link.lastSyncedAt ? format.dateTime(new Date(link.lastSyncedAt)) : '—'}</Mono>
              </dd>
            </div>
          </dl>
          <div className="flex items-center justify-between gap-3 border-t border-border p-3">
            <label htmlFor="git-publish-on-push" className="text-body text-text">
              {t('sites.git.publishOnPush')}
            </label>
            <Switch
              id="git-publish-on-push"
              checked={link.publishOnPush}
              onCheckedChange={(on) => void act({ tool: 'sites.git.update', input: { projectId: project.id, publishOnPush: on }, done: () => t(on ? 'sites.git.publishOnPushOn' : 'sites.git.publishOnPushOff'), refresh: READS })}
              data-testid="git-publish-on-push"
            />
          </div>
          <div className="flex flex-wrap justify-end gap-2 border-t border-border p-3">
            <Button variant="ghost" onClick={() => void act({ tool: 'sites.git.disconnect', input: { projectId: project.id }, done: () => t('sites.git.unlinked'), refresh: READS })} data-testid="git-unlink">
              {t('sites.git.unlink')}
            </Button>
            <Button variant="primary" disabled={busy} onClick={() => void sync()} data-testid="git-sync">
              {t('sites.git.sync')}
            </Button>
          </div>
        </Card>
      ) : null}
      {held ? (
        <Notice
          tone="warning"
          title={heldTitle(held)}
          description={[...held.problems.map((p) => p.message), ...(held.state === 'refused' ? [t('sites.git.refusedFix')] : [])].map((line) => (
            <span key={line} className="block">
              {line}
            </span>
          ))}
          data-testid="git-refused"
        />
      ) : null}
      {conflicts.length > 0 ? <Notice tone="warning" title={t('sites.git.conflicts')} description={t('sites.git.conflictsDetail', { files: conflicts.join(', ') })} data-testid="git-conflicts" /> : null}
    </section>
  );
}

function LinkCard({ project }: { project: Project }) {
  const { t } = useApp();
  const api = useApi();
  const act = useAct();
  const [repository, setRepository] = useState('');
  const [branch, setBranch] = useState('main');
  const [create, setCreate] = useState(false);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const wait = useSignInWait();

  const start = async () => {
    setError(null);
    setFailed(null);
    const named = { repository: repository.trim(), branch: branch.trim() };
    let provider = '';
    const outcome = await wait.signIn({
      name: 'mados-git-approval',
      type: 'git-sign-in',
      ask: () => api.call('sites.git.approval', { projectId: project.id, ...named }),
      onAsked: (approval) => {
        provider = approval.provider;
      },
      onBlocked: (url) => void window.open(url, 'mados-git-approval', 'popup,width=640,height=760'),
    });
    if (outcome === null) return;
    if (outcome.kind === 'closed') return;
    if (outcome.kind === 'failed') return setError(errorOf(outcome.error));
    if (outcome.kind === 'refused') return setFailed(outcome.reason ?? t('sites.git.noCode'));
    const live = wait.connect();
    await act({
      tool: 'sites.git.connect',
      input: { projectId: project.id, provider, repository: named.repository, branch: named.branch, code: outcome.code, state: outcome.state, ...(create ? { create: true } : {}) },
      done: () => t('sites.git.linkedTo', { repository: named.repository }),
      refresh: READS,
      onError: (refused) => {
        if (live()) setError(refused);
        return live();
      },
    });
    if (live()) wait.rest();
  };
  const fieldError = (path: string) => error?.fieldMessage(path) ?? null;
  return (
    <Card title={t('sites.git.none')} data-testid="git-link-form">
      <form
        className="flex flex-col gap-1 p-3"
        onSubmit={(e) => {
          e.preventDefault();
          if (repository.trim() && branch.trim() && !wait.busy) void start();
        }}
      >
        {error && !fieldError('repository') && !fieldError('branch') ? <Notice tone="danger" title={t('sites.git.notLinked')} description={error.message} data-testid="git-error" /> : null}
        {failed ? <Notice tone="warning" title={t('sites.git.notLinked')} description={failed} /> : null}
        <FieldRow label={t('sites.git.repository')} htmlFor="git-repository" error={fieldError('repository')}>
          <Input id="git-repository" className="font-mono" placeholder={t('sites.git.repositoryHint')} value={repository} onChange={(e) => setRepository(e.target.value)} data-testid="git-repository" />
        </FieldRow>
        <FieldRow label={t('sites.git.branch')} htmlFor="git-branch" error={fieldError('branch')}>
          <Input id="git-branch" className="font-mono" value={branch} onChange={(e) => setBranch(e.target.value)} data-testid="git-branch" />
        </FieldRow>
        <div className="flex items-center justify-between gap-3 py-1">
          <label htmlFor="git-create" className="text-body text-text">
            {t('sites.git.create')}
          </label>
          <Switch id="git-create" checked={create} onCheckedChange={setCreate} data-testid="git-create" />
        </div>
        {wait.phase === 'connecting' || wait.phase === 'window' || wait.blocked ? <p className="text-small text-text-muted" role="status" data-testid="git-waiting">{t(wait.phase === 'connecting' ? CONNECTING : 'sites.git.waiting')}</p> : null}
        <div className="flex justify-end pt-1">
          <Button type="submit" variant="primary" disabled={!repository.trim() || !branch.trim() || wait.busy} aria-busy={wait.busy || undefined} data-testid="git-link-start">
            <BusyIcon busy={wait.busy} icon={GitBranch} />
            {create ? t('sites.git.createLink') : t('sites.git.link')}
          </Button>
        </div>
      </form>
    </Card>
  );
}
