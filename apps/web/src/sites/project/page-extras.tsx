// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, FieldRow, Icon, Input, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Stat, Textarea } from '@mados/ui';
import { FlaskConical, Sparkles } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import { PROJECT_READS } from '../common.tsx';
import { usePublish } from '../publish.tsx';
import type { Project, SiteNode, SitePage } from '../types.ts';

const SCHEMA_TYPES = ['Organization', 'LocalBusiness', 'Product', 'Article', 'Event', 'FAQPage'] as const;

interface PageFile {
  body: SiteNode[];
  schema?: Record<string, unknown>[];
}

export function usePageFile(project: Project, pageId: string) {
  const read = useToolQuery('sites.files.read', { projectId: project.id, paths: [`pages/${pageId}.json`] });
  let file: PageFile | null = null;
  try {
    const content = read.data?.files[0]?.content;
    if (content !== undefined) file = JSON.parse(content) as PageFile;
  } catch {
    file = null;
  }
  return { read, file };
}

const onErrorInto = (set: (e: ToolCallError) => void) => (e: ToolCallError) => {
  set(e);
  return true;
};

export function SchemaCard({ project, page }: { project: Project; page: SitePage }) {
  const { read, file } = usePageFile(project, page.id);
  if (read.error && !read.data) return <Notice tone="danger" title={read.error.message} />;
  if (!read.data) return <Skeleton className="h-24 w-full" />;
  const text = file?.schema && file.schema.length > 0 ? JSON.stringify(file.schema.length === 1 ? file.schema[0] : file.schema, null, 2) : '';
  return <SchemaForm key={`${read.data.version}-${text}`} project={project} page={page} saved={text} />;
}

function SchemaForm({ project, page, saved }: { project: Project; page: SitePage; saved: string }) {
  const { t, format } = useApp();
  const act = useAct();
  const [markup, setMarkup] = useState(saved);
  const [type, setType] = useState<(typeof SCHEMA_TYPES)[number]>('LocalBusiness');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const refresh = [...PROJECT_READS, 'sites.files.read'];
  const save = async () => {
    const done = await act({ tool: 'sites.schema.set', input: { projectId: project.id, pageId: page.id, markup }, done: () => t('sites.schema.saved'), refresh, onError: onErrorInto(setError) });
    if (done) setError(null);
  };
  const remove = async () => {
    const done = await act({ tool: 'sites.schema.delete', input: { projectId: project.id, pageId: page.id }, done: () => t('sites.schema.removed'), refresh, onError: onErrorInto(setError) });
    if (done) setError(null);
  };
  const draft = async () => {
    setBusy(true);
    const done = await act({
      tool: 'sites.schema.generate',
      input: { projectId: project.id, pageId: page.id, type },
      done: (out) => t('sites.schema.drafted', { cost: format.micros(out.cost.amountMicros, out.cost.currency) }),
      refresh,
      onError: onErrorInto(setError),
    });
    setBusy(false);
    if (done) setError(null);
  };
  return (
    <Card title={t('sites.schema.title')} data-testid="schema-card">
      <div className="flex flex-col gap-2 p-3">
        {error && !error.fieldMessage('markup') ? <Notice tone="danger" title={t('sites.page.notSaved')} description={error.message} data-testid="schema-error" /> : null}
        <Textarea aria-label={t('sites.schema.title')} rows={8} className="font-mono" value={markup} onChange={(e) => setMarkup(e.target.value)} placeholder={t('sites.schema.hint')} aria-invalid={error?.fieldMessage('markup') ? true : undefined} data-testid="schema-markup" />
        {error?.fieldMessage('markup') ? <p className="text-small text-danger" data-testid="schema-markup-error">{error.fieldMessage('markup')}</p> : null}
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2">
            <Select value={type} onValueChange={(v) => setType(v as (typeof SCHEMA_TYPES)[number])}>
              <SelectTrigger className="w-44" aria-label={t('sites.schema.type')} data-testid="schema-type">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {SCHEMA_TYPES.map((s) => (
                  <SelectItem key={s} value={s}>
                    {t(`sites.schema.types.${s}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Button disabled={busy} onClick={() => void draft()} data-testid="schema-generate">
              <Icon icon={Sparkles} size="sm" />
              {t('sites.schema.generate')}
            </Button>
          </div>
          <div className="flex gap-2">
            {saved ? (
              <Button variant="ghost" onClick={() => void remove()} data-testid="schema-remove">
                {t('sites.schema.remove')}
              </Button>
            ) : null}
            <Button variant="primary" disabled={markup.trim() === '' || markup === saved} onClick={() => void save()} data-testid="schema-save">
              {t('records.save')}
            </Button>
          </div>
        </div>
        <p className="text-caption text-text-muted">{t('sites.schema.generateNote')}</p>
      </div>
    </Card>
  );
}

const DRAFT = 'draft';

export function SplitTestCard({ project, page }: { project: Project; page: SitePage }) {
  const { t, format } = useApp();
  const act = useAct();
  const { publish, dialog: blanks } = usePublish();
  const tests = useToolQuery('sites.split-tests.list', { projectId: project.id, pageId: page.id });
  const running = tests.data?.tests.find((x) => x.status === 'running') ?? null;
  const [to] = useState(() => new Date().toISOString());
  const from = new Date(Date.parse(to) - 90 * 86_400_000).toISOString();
  const figures = useToolQuery('sites.analytics.query', running ? { projectId: project.id, pageId: page.id, from, to, by: ['version'] } : null);
  const [source, setSource] = useState(DRAFT);
  const [shareB, setShareB] = useState('50');
  const [error, setError] = useState<ToolCallError | null>(null);
  const others = project.pages.filter((p) => p.id !== page.id);
  const { file: own } = usePageFile(project, page.id);
  const { file: other } = usePageFile(project, source === DRAFT ? page.id : source);
  const refresh = ['sites.split-tests.list', 'sites.analytics.query', ...PROJECT_READS];
  const start = async () => {
    const body = (source === DRAFT ? own : other)?.body;
    if (!body) return;
    const b = Math.min(100, Math.max(0, Math.round(Number(shareB) || 0)));
    const done = await publish({
      tool: 'sites.split-tests.start',
      input: { projectId: project.id, pageId: page.id, variant: { format: 1, kind: 'web', body }, shares: [100 - b, b] },
      done: () => t('sites.split.started'),
      refresh,
      onError: onErrorInto(setError),
    });
    if (done) setError(null);
  };
  const end = (keep: 'a' | 'b') => void act({ tool: 'sites.split-tests.end', input: { id: running?.id ?? '', keep }, done: () => (keep === 'a' ? t('sites.split.keptA') : t('sites.split.keptB')), refresh, onError: onErrorInto(setError) });
  const row = (key: string) => figures.data?.rows.find((r) => r.key['version'] === key)?.values ?? {};
  return (
    <Card title={t('sites.split.title')} data-testid="split-card">
      <div className="flex flex-col gap-3 p-3">
        {blanks}
        {error ? <Notice tone="danger" title={t('sites.split.refused')} description={error.message} data-testid="split-error" /> : null}
        {tests.loading && !tests.data ? <Skeleton className="h-row w-full" /> : null}
        {running ? (
          <>
            <div className="flex flex-wrap items-center gap-2">
              <Badge tone="accent" data-testid="split-running">
                {t('sites.split.running')}
              </Badge>
              <span className="text-small text-text-muted">{t('sites.split.shares', { a: running.versions[0]?.share ?? 0, b: running.versions[1]?.share ?? 0 })}</span>
            </div>
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2" data-testid="split-figures">
              {(['a', 'b'] as const).map((key) => (
                <div key={key} className="flex flex-col gap-2 rounded-md border border-border p-3">
                  <span className="text-body-medium text-text">{t(`sites.split.version.${key}` as MessageKey)}</span>
                  <div className="grid grid-cols-2 gap-4">
                    <Stat label={t('sites.split.views')} value={format.number(row(key)['views'] ?? 0)} />
                    <Stat label={t('sites.split.conversions')} value={format.number(row(key)['conversions'] ?? 0)} />
                  </div>
                  <Button size="sm" onClick={() => end(key)} data-testid={`split-keep-${key}`}>
                    {t(`sites.split.keep.${key}` as MessageKey)}
                  </Button>
                </div>
              ))}
            </div>
          </>
        ) : tests.data ? (
          <>
            {project.live ? null : <p className="text-small text-text-muted">{t('sites.split.publishFirst')}</p>}
            <FieldRow label={t('sites.split.secondVersion')} htmlFor="split-source">
              <Select value={source} onValueChange={setSource}>
                <SelectTrigger id="split-source" data-testid="split-source">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={DRAFT}>{t('sites.split.fromDraft')}</SelectItem>
                  {others.map((p) => (
                    <SelectItem key={p.id} value={p.id}>
                      {t('sites.split.fromPage', { name: p.name })}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FieldRow>
            <FieldRow label={t('sites.split.shareB')} htmlFor="split-share">
              <div className="flex items-center gap-2">
                <Input id="split-share" type="number" min={1} max={99} className="w-24" value={shareB} onChange={(e) => setShareB(e.target.value)} data-testid="split-share" />
                <Mono className="text-mono-meta text-text-muted">%</Mono>
              </div>
            </FieldRow>
            <div className="flex justify-end">
              <Button variant="primary" disabled={!project.live} onClick={() => void start()} data-testid="split-start">
                <Icon icon={FlaskConical} size="sm" />
                {t('sites.split.start')}
              </Button>
            </div>
          </>
        ) : null}
      </div>
    </Card>
  );
}
