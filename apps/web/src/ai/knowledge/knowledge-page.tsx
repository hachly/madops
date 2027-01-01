// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, EmptyState, FileDrop, Icon, Input, Mono, Notice, PageHeader, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sheet, SheetContent, Skeleton, Switch, Textarea } from '@mados/ui';
import { Link, useNavigate, useParams } from '@tanstack/react-router';
import { ArrowLeft, BookOpen, FileText, Globe, List, MessageCircleQuestion, Package, Pencil, Table2, Trash2, Type } from 'lucide-react';
import { useState } from 'react';
import { ReadCache, useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput, ToolName, ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { fileToBase64, useAct } from '../../money/common.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { CheckList, Field, Refusal } from '../common.tsx';
import type { KnowledgeBase, KnowledgeSource, Refresh, SitePage, SourceKind } from '../types.ts';
import { SourceEditor } from './source-editor.tsx';
import { TableEditor } from './table-editor.tsx';
import { csvText } from '../../shared/csv-text.ts';
import { usePagedList } from '../../shared/pages.tsx';

const KB_READS = ['knowledge-bases.get', 'knowledge-bases.list'] as const;
const REFRESHES: readonly Refresh[] = ['daily', 'weekly', 'monthly', 'never'];
const KIND_ICON = { document: FileText, text: Type, qa: MessageCircleQuestion, site: Globe, table: Table2, products: Package, records: List } as const;
const ADD_KINDS = ['document', 'text', 'qa', 'site', 'products', 'records', 'table'] as const satisfies readonly SourceKind[];
type NewSource = ToolInput<'knowledge-bases.sources.add'>['sources'][number];
const DOCUMENT_TYPES = '.pdf,.docx,.xlsx,.pptx,.doc,.xls,.ppt,.odt,.ods,.odp,.txt,.md,.markdown,.html,.htm,.csv,application/pdf,text/plain,text/markdown,text/html,text/csv,image/*';

export function KnowledgeBaseScreen() {
  const { subAccountId, knowledgeBaseId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !knowledgeBaseId) return <ModulePage module="ai-agents" />;
  return <KnowledgeBasePage key={knowledgeBaseId} subAccountId={subAccountId} id={knowledgeBaseId} />;
}

function KnowledgeBasePage({ subAccountId, id }: { subAccountId: string; id: string }) {
  const { t, format } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const found = useToolQuery('knowledge-bases.get', { id });
  const [pagesOf, setPagesOf] = useState<KnowledgeSource | null>(null);
  const [tableOf, setTableOf] = useState<KnowledgeSource | null>(null);
  const [editing, setEditing] = useState<KnowledgeSource | null>(null);
  const [sourceDirty, setSourceDirty] = useState(false);
  const guard = useLeaveGuard(() => sourceDirty);
  const base = found.data;
  const back = (
    <Button size="sm" variant="ghost" asChild>
      <Link to="/s/$subAccountId/ai-agents" params={{ subAccountId }} search={{ type: 'knowledge' }}>
        <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
        {t('module.ai-agents')}
      </Link>
    </Button>
  );
  if (!base) {
    return (
      <div className="flex flex-col gap-3 p-4 md:p-6">
        {back}
        {found.error ? <EmptyState icon={BookOpen} title={found.error.code === 'not_found' ? t('ai.kb.notFound') : t('ai.readError')} description={found.error.message} /> : <Skeleton className="h-row w-full" />}
      </div>
    );
  }
  return (
    <div className="flex min-h-full flex-col" data-testid="knowledge-base">
      {guard.question}
      <PageHeader
        title={base.name}
        description={base.usedBy.length ? t('ai.list.usedBy', { names: base.usedBy.map((a) => a.name).join(', ') }) : t('ai.list.unused')}
        actions={
          <>
            <span className="max-md:hidden">{back}</span>
            <Button
              variant="danger"
              onClick={() =>
                void act({ tool: 'knowledge-bases.delete', input: { id: base.id }, done: () => t('ai.list.deleted', { name: base.name }), refresh: KB_READS }).then(
                  (gone) => gone && void navigate({ to: '/s/$subAccountId/ai-agents', params: { subAccountId }, search: { type: 'knowledge' } }),
                )
              }
              data-testid="delete-kb"
            >
              <Icon icon={Trash2} size="sm" />
              {t('ai.list.delete')}
            </Button>
          </>
        }
      />
      <div className="flex max-w-180 flex-col gap-4 px-4 py-4 md:px-6">
        <AddSource base={base} />
        <Card title={t('ai.kb.sources', { count: format.number(base.sources.length) })} data-testid="kb-sources">
          {base.sources.length === 0 ? <p className="p-3 text-body text-text-muted">{t('ai.kb.empty')}</p> : null}
          <ul className="flex flex-col divide-y divide-border">
            {base.sources.map((source) => (
              <SourceRow key={source.id} base={base} source={source} onPages={() => setPagesOf(source)} onTable={() => setTableOf(source)} onEdit={() => setEditing(source)} />
            ))}
          </ul>
        </Card>
      </div>
      <Sheet open={pagesOf !== null} onOpenChange={(next) => (next ? null : setPagesOf(null))}>
        <SheetContent title={t('ai.kb.pages.title')} description={pagesOf?.site?.url} closeLabel={t('shell.close')} className="max-sm:w-full sm:w-140" data-testid="site-pages">
          {pagesOf ? <SitePages sourceId={pagesOf.id} /> : null}
        </SheetContent>
      </Sheet>
      <Sheet open={tableOf !== null} onOpenChange={(next) => (next ? null : setTableOf(null))}>
        <SheetContent title={tableOf?.name ?? ''} closeLabel={t('shell.close')} className="max-sm:w-full sm:w-180" data-testid="table-editor">
          {tableOf?.tableId ? <TableEditor tableId={tableOf.tableId} onDone={() => setTableOf(null)} /> : null}
        </SheetContent>
      </Sheet>
      <Sheet open={editing !== null} onOpenChange={(next) => (next ? null : guard.ask(() => setEditing(null)))}>
        <SheetContent title={t(editing?.kind === 'qa' ? 'ai.kb.addKind.qa' : 'ai.kb.addKind.text')} closeLabel={t('shell.close')} className="max-sm:w-full sm:w-140" data-testid="source-editor">
          {editing ? <SourceEditor sourceId={editing.id} onDone={() => setEditing(null)} onDirty={setSourceDirty} /> : null}
        </SheetContent>
      </Sheet>
    </div>
  );
}

const STATUS_TONE = { processing: 'accent', ready: 'success', failed: 'danger' } as const;

function SourceRow({ base, source, onPages, onTable, onEdit }: { base: KnowledgeBase; source: KnowledgeSource; onPages: () => void; onTable: () => void; onEdit: () => void }) {
  const { t, format } = useApp();
  const act = useAct();
  return (
    <li className="flex flex-col gap-1.5 px-3 py-2.5" data-testid="kb-source">
      <div className="flex flex-wrap items-center gap-2">
        <Icon icon={KIND_ICON[source.kind]} size="sm" className="text-text-muted" />
        <span className="min-w-0 flex-1 truncate text-body text-text">{source.kind === 'qa' ? (source.question ?? source.name) : source.name}</span>
        {source.status === 'ready' ? null : <Badge tone={STATUS_TONE[source.status]}>{t(`ai.kb.status.${source.status}` as MessageKey)}</Badge>}
        <Button
          size="icon-sm"
          variant="ghost"
          aria-label={t('ai.kb.remove', { name: source.name })}
          onClick={() => void act({ tool: 'knowledge-bases.sources.remove', input: { id: base.id, sourceIds: [source.id] }, done: () => t('ai.kb.removed', { name: source.name }), refresh: KB_READS })}
          data-testid="remove-source"
        >
          <Icon icon={Trash2} size="sm" />
        </Button>
      </div>
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 ps-6 text-small text-text-muted">
        {source.kind === 'qa' && source.answer ? <span className="line-clamp-1 min-w-0 flex-1">{source.answer}</span> : null}
        {source.kind === 'products' || source.kind === 'records' ? (
          source.status === 'ready' ? (
            <span>{t('ai.kb.list.live')}</span>
          ) : null
        ) : source.kind === 'table' ? (
          <span>{t('ai.kb.table.copied', { at: format.dateTime(new Date(source.updatedAt)) })}</span>
        ) : (
          <Mono className="text-mono-meta">{format.dateTime(new Date(source.updatedAt))}</Mono>
        )}
        {source.statusDetail ? <span className={source.status === 'failed' ? 'text-danger' : ''}>{source.statusDetail}</span> : null}
      </div>
      {source.site ? (
        <div className="flex flex-wrap items-center gap-2 ps-6">
          <span className="min-w-0 truncate font-mono text-mono-meta text-text-secondary">{source.site.url}</span>
          <span className="text-small text-text-muted">{t('ai.kb.site.pages', { count: format.number(source.site.pages) })}</span>
          {source.site.lastCrawledAt ? <span className="text-small text-text-muted">{t('ai.kb.site.lastRead', { at: format.dateTime(new Date(source.site.lastCrawledAt)) })}</span> : null}
          <Select
            value={source.site.refresh}
            onValueChange={(next) => {
              const refresh = REFRESHES.find((r) => r === next);
              if (refresh) void act({ tool: 'knowledge-bases.crawl.schedule', input: { sourceId: source.id, refresh }, done: () => t('ai.kb.site.refreshSet'), refresh: KB_READS });
            }}
          >
            <SelectTrigger className="h-control-sm w-36" aria-label={t('ai.kb.site.refresh')}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {REFRESHES.map((r) => (
                <SelectItem key={r} value={r}>
                  {t(`ai.kb.refresh.${r}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Button size="sm" variant="ghost" onClick={onPages} data-testid="site-pages-open">
            {t('ai.kb.pages.open')}
          </Button>
        </div>
      ) : null}
      {source.site?.lastError ? <Notice tone="warning" className="ms-6" title={t('ai.kb.site.error')} description={source.site.lastError} /> : null}
      {source.tableId ? (
        <div className="ps-6">
          <Button size="sm" variant="ghost" onClick={onTable} data-testid="table-open">
            <Icon icon={Table2} size="sm" />
            {t('ai.kb.table.open')}
          </Button>
        </div>
      ) : null}
      {source.kind === 'text' || source.kind === 'qa' ? (
        <div className="ps-6">
          <Button size="sm" variant="ghost" onClick={onEdit} data-testid="source-open">
            <Icon icon={Pencil} size="sm" />
            {t('ai.kb.source.open')}
          </Button>
        </div>
      ) : null}
    </li>
  );
}

function AddSource({ base }: { base: KnowledgeBase }) {
  const { t } = useApp();
  const api = useApi();
  const act = useAct();
  const [kind, setKind] = useState<(typeof ADD_KINDS)[number]>('document');
  const [files, setFiles] = useState<File[]>([]);
  const [name, setName] = useState('');
  const [text, setText] = useState('');
  const [answer, setAnswer] = useState('');
  const [url, setUrl] = useState('');
  const [pageLimit, setPageLimit] = useState(50);
  const [refresh, setRefresh] = useState<Refresh>('weekly');
  const [objectKey, setObjectKey] = useState('');
  const [leftOut, setLeftOut] = useState<string[]>([]);
  const objects = useToolQuery('custom-objects.list', {}).data?.objects ?? [];
  const list = objects.find((o) => o.key === objectKey);
  const listFields = list?.fields.map((f) => f.key).filter((key) => !leftOut.includes(key)) ?? [];
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ToolCallError | null>(null);
  const clear = () => {
    setFiles([]);
    setName('');
    setText('');
    setAnswer('');
    setUrl('');
    setObjectKey('');
    setLeftOut([]);
    setError(null);
  };
  const run = async <N extends ToolName>(tool: N, input: ToolInput<N>, done: string, baseOf: (answer: ToolOutput<N>) => KnowledgeBase | null) => {
    setBusy(true);
    setError(null);
    const answered = await act({
      tool,
      input,
      done: () => done,
      refresh: KB_READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (answered) {
      const next = baseOf(answered);
      if (next) api.cache.set(ReadCache.key('knowledge-bases.get', { id: base.id }), next);
      clear();
    }
    setBusy(false);
  };
  const submit = async () => {
    if (kind === 'document') {
      const sources = await Promise.all(files.map(async (file): Promise<NewSource> => ({ kind: 'document', fileName: file.name, contentType: file.type || 'application/octet-stream', contentBase64: await fileToBase64(file) })));
      return run('knowledge-bases.sources.add', { id: base.id, sources }, t('ai.kb.added'), (kb) => kb);
    }
    if (kind === 'text') return run('knowledge-bases.sources.add', { id: base.id, sources: [{ kind: 'text', name, text }] }, t('ai.kb.added'), (kb) => kb);
    if (kind === 'qa') return run('knowledge-bases.sources.add', { id: base.id, sources: [{ kind: 'qa', question: text, answer }] }, t('ai.kb.added'), (kb) => kb);
    if (kind === 'products') return run('knowledge-bases.sources.add', { id: base.id, sources: [{ kind: 'products' }] }, t('ai.kb.added'), (kb) => kb);
    if (kind === 'records') return run('knowledge-bases.sources.add', { id: base.id, sources: [{ kind: 'records', object: objectKey, fields: listFields }] }, t('ai.kb.added'), (kb) => kb);
    if (kind === 'site') return run('knowledge-bases.crawl.start', { id: base.id, url, pageLimit, refresh }, t('ai.kb.site.started'), (started) => started.knowledgeBase);
    const csv = files[0] ? await csvText(files[0]) : text;
    return run('knowledge-bases.tables.import', { id: base.id, name, csv }, t('ai.kb.table.imported'), () => null);
  };
  const ready =
    kind === 'products' || (kind === 'records' ? listFields.length > 0 : kind === 'document' ? files.length > 0 : kind === 'text' ? name.trim() !== '' && text.trim() !== '' : kind === 'qa' ? text.trim() !== '' && answer.trim() !== '' : kind === 'site' ? url.trim() !== '' : name.trim() !== '' && (files.length > 0 || text.trim() !== ''));
  return (
    <Card title={t('ai.kb.add')} data-testid="kb-add">
      <form
        className="flex flex-col gap-3 p-3"
        onSubmit={(e) => {
          e.preventDefault();
          if (ready && !busy) void submit();
        }}
      >
        <Field label={t('ai.kb.addWhat')} htmlFor="kb-add-kind">
          <Select
            value={kind}
            onValueChange={(next) => {
              setKind(next as typeof kind);
              clear();
            }}
          >
            <SelectTrigger id="kb-add-kind" className="sm:w-72" data-testid="kb-add-kind">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {ADD_KINDS.filter((k) => (k === 'records' ? objects.length > 0 : k !== 'products' || !base.sources.some((source) => source.kind === 'products'))).map((k) => (
                <SelectItem key={k} value={k}>
                  {t(`ai.kb.addKind.${k}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
        <Refusal error={error} />
        {kind === 'records' ? (
          <Field label={t('ai.kb.list.which')} htmlFor="kb-add-list">
            <Select
              value={objectKey}
              onValueChange={(next) => {
                setObjectKey(next);
                setLeftOut([]);
              }}
            >
              <SelectTrigger id="kb-add-list" className="sm:w-72" data-testid="kb-add-list">
                <SelectValue placeholder={t('ai.kb.list.choose')} />
              </SelectTrigger>
              <SelectContent>
                {objects.map((o) => (
                  <SelectItem key={o.key} value={o.key}>
                    {o.plural}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
        ) : null}
        {list ? (
          <fieldset className="flex flex-col gap-1.5">
            <legend className="mb-1.5 text-body-medium text-text">{t('ai.kb.list.fields')}</legend>
            <CheckList columns idPrefix="kb-list-field" options={list.fields.map((f) => ({ id: f.key, label: f.name }))} value={listFields} onChange={(next) => setLeftOut(list.fields.map((f) => f.key).filter((key) => !next.includes(key)))} />
          </fieldset>
        ) : null}
        {kind === 'products' || list ? <p className="text-small text-text-muted">{t('ai.kb.list.told')}</p> : null}
        {kind === 'document' ? (
          <FileDrop multiple accept={DOCUMENT_TYPES} onFiles={setFiles} text={{ choose: t('ai.kb.document.choose'), hint: t('ai.kb.document.hint') }}>
            {files.length ? <p className="text-small text-text-secondary">{files.map((f) => f.name).join(', ')}</p> : null}
          </FileDrop>
        ) : null}
        {kind === 'text' || kind === 'table' ? (
          <Field label={t(kind === 'table' ? 'ai.kb.table.name' : 'ai.kb.text.name')} htmlFor="kb-add-name" error={error?.fieldMessage('name') ?? null}>
            <Input id="kb-add-name" value={name} onChange={(e) => setName(e.target.value)} />
          </Field>
        ) : null}
        {kind === 'text' ? (
          <Field label={t('ai.kb.text.body')} htmlFor="kb-add-text">
            <Textarea id="kb-add-text" rows={8} value={text} onChange={(e) => setText(e.target.value)} />
          </Field>
        ) : null}
        {kind === 'qa' ? (
          <>
            <Field label={t('ai.kb.qa.question')} htmlFor="kb-add-question">
              <Input id="kb-add-question" value={text} onChange={(e) => setText(e.target.value)} data-testid="kb-question" />
            </Field>
            <Field label={t('ai.kb.qa.answer')} htmlFor="kb-add-answer">
              <Textarea id="kb-add-answer" rows={4} value={answer} onChange={(e) => setAnswer(e.target.value)} data-testid="kb-answer" />
            </Field>
          </>
        ) : null}
        {kind === 'site' ? (
          <>
            <Field label={t('ai.kb.site.url')} htmlFor="kb-add-url" error={error?.fieldMessage('url') ?? null}>
              <Input id="kb-add-url" inputMode="url" placeholder={t('ai.kb.site.urlPlaceholder')} className="font-mono text-mono" value={url} onChange={(e) => setUrl(e.target.value)} />
            </Field>
            <div className="flex flex-wrap gap-3">
              <Field label={t('ai.kb.site.pageLimit')} htmlFor="kb-add-limit" error={error?.fieldMessage('pageLimit') ?? null}>
                <Input id="kb-add-limit" type="number" min={1} className="w-28 font-mono text-mono" value={pageLimit} onChange={(e) => setPageLimit(Math.max(1, Number(e.target.value) || 1))} />
              </Field>
              <Field label={t('ai.kb.site.refresh')} htmlFor="kb-add-refresh">
                <Select value={refresh} onValueChange={(next) => setRefresh(next as Refresh)}>
                  <SelectTrigger id="kb-add-refresh" className="w-40">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {REFRESHES.map((r) => (
                      <SelectItem key={r} value={r}>
                        {t(`ai.kb.refresh.${r}` as MessageKey)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </Field>
            </div>
          </>
        ) : null}
        {kind === 'table' ? (
          <>
            <FileDrop accept=".csv,text/csv" onFiles={setFiles} text={{ choose: t('ai.kb.table.choose'), hint: t('ai.kb.table.hint') }}>
              {files[0] ? <p className="text-small text-text-secondary">{files[0].name}</p> : null}
            </FileDrop>
            {files.length === 0 ? (
              <Field label={t('ai.kb.table.paste')} htmlFor="kb-add-csv" error={error?.fieldMessage('csv') ?? null}>
                <Textarea id="kb-add-csv" rows={5} className="font-mono text-mono" value={text} onChange={(e) => setText(e.target.value)} />
              </Field>
            ) : null}
          </>
        ) : null}
        <div className="flex justify-end">
          <Button type="submit" variant="primary" disabled={!ready || busy} data-testid="kb-add-submit">
            {t(kind === 'site' ? 'ai.kb.site.start' : kind === 'table' ? 'ai.kb.table.import' : 'ai.kb.addSubmit')}
          </Button>
        </div>
      </form>
    </Card>
  );
}

function SitePages({ sourceId }: { sourceId: string }) {
  const { t, format } = useApp();
  const act = useAct();
  const pages = usePagedList('knowledge-bases.pages.list', { sourceId, limit: 50 });
  const [editing, setEditing] = useState<SitePage | null>(null);
  const [text, setText] = useState('');
  if (!pages.data) return pages.error ? <Refusal error={pages.error} /> : <Skeleton className="h-row w-full" />;
  if (pages.data.pages.length === 0) return <p className="text-body text-text-muted">{t('ai.kb.pages.none')}</p>;
  return (
    <div className="flex min-h-0 flex-col">
      <ul className="flex min-h-0 flex-col divide-y divide-border overflow-y-auto">
        {pages.data.pages.map((page) => (
          <li key={page.id} className="flex flex-col gap-1 py-2" data-testid="site-page">
            <div className="flex items-center gap-2">
              <span className="min-w-0 flex-1 truncate text-body text-text">{page.title || page.url}</span>
              {page.edited ? <Badge>{t('ai.kb.pages.edited')}</Badge> : null}
              <label className="flex items-center gap-1.5 text-small text-text-secondary">
                <Switch
                  checked={!page.excluded}
                  onCheckedChange={(on) => void act({ tool: 'knowledge-bases.pages.update', input: { id: page.id, excluded: !on }, done: () => t(on ? 'ai.kb.pages.included' : 'ai.kb.pages.excluded'), refresh: ['knowledge-bases.pages.list'] })}
                  aria-label={t('ai.kb.pages.use', { title: page.title || page.url })}
                />
                {t('ai.kb.pages.used')}
              </label>
            </div>
            <span className="truncate font-mono text-mono-meta text-text-muted">{page.url}</span>
            <span className="text-small text-text-muted">{t('ai.kb.site.lastRead', { at: format.dateTime(new Date(page.fetchedAt)) })}</span>
            {editing?.id === page.id ? (
              <div className="flex flex-col gap-2">
                <Textarea rows={8} aria-label={t('ai.kb.pages.text')} value={text} onChange={(e) => setText(e.target.value)} />
                <div className="flex justify-end gap-2">
                  <Button size="sm" variant="ghost" onClick={() => setEditing(null)}>
                    {t('records.cancel')}
                  </Button>
                  <Button
                    size="sm"
                    variant="primary"
                    onClick={() => void act({ tool: 'knowledge-bases.pages.update', input: { id: page.id, text }, done: () => t('ai.kb.pages.saved'), refresh: ['knowledge-bases.pages.list'] }).then((ok) => ok && setEditing(null))}
                  >
                    {t('ai.save')}
                  </Button>
                </div>
              </div>
            ) : (
              <div>
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() => {
                    setEditing(page);
                    setText(page.text);
                  }}
                >
                  {t('ai.kb.pages.edit')}
                </Button>
              </div>
            )}
          </li>
        ))}
      </ul>
      {pages.pager}
    </div>
  );
}
