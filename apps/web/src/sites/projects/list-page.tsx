// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Button,
  Dialog,
  DialogContent,
  EmptyState,
  Icon,
  Input,
  Menu,
  MenuContent,
  MenuItem,
  MenuSeparator,
  MenuTrigger,
  Mono,
  Notice,
  PageHeader,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Skeleton,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from '@mados/ui';
import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { ExternalLink, Globe, MoreHorizontal, Plus, Search, Sparkles, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useApi, useLiveChange, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import { GenerationsStrip } from './generations.tsx';
import { useApp } from '../../app-context.tsx';
import { errorOf, useAct } from '../../money/common.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { PROJECT_READS, StatusBadge, TYPE_ICONS, typeKey, typesKey } from '../common.tsx';
import { usePublish } from '../publish.tsx';
import { isListType, isProjectType, LIST_TYPES, opensInEditor, PROJECT_TYPES, type ListItem, type ProjectType } from '../types.ts';
import { QrCodes } from '../widgets/qr-codes.tsx';
import { ChatWidgets } from '../widgets/widgets.tsx';
import { Studio } from '../studio/studio-page.tsx';
import { CreateProjectDialog } from './create-dialog.tsx';
import { UploadSite } from './upload.tsx';
import { useTakeDown } from './take-down.tsx';
import { RenameDialog } from './rename.tsx';
import { canSaveTemplate, SaveTemplateDialog, useMaySaveTemplate, type TemplateSource } from '../project/save-template.tsx';
import { isStudioType, type SitesSearch } from '../search.ts';
import { ReadNotice } from '../../settings/access.tsx';
import { IfMay } from '../../shared/may.tsx';

export function SitesScreen() {
  const { subAccountId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId) return <ModulePage module="sites" />;
  return <ProjectsList key={subAccountId} subAccountId={subAccountId} />;
}

const PAGE = 100;

function without(filters: SitesSearch, key: keyof SitesSearch): SitesSearch {
  const next = { ...filters };
  delete next[key];
  return next;
}
const ALL = 'all';

function ProjectsList({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const search: SitesSearch = useSearch({ strict: false });
  const [q, setQ] = useState(search.q ?? '');
  const [creating, setCreating] = useState<'choose' | 'webinar-ai' | 'brief' | null>(null);
  const [creatingWidget, setCreatingWidget] = useState(false);
  const [creatingQr, setCreatingQr] = useState(false);
  const [emptying, setEmptying] = useState(false);
  const go = (next: SitesSearch) => void navigate({ to: '/s/$subAccountId/sites', params: { subAccountId }, search: next });
  const filters = { ...(search.type ? { type: search.type } : {}), ...(search.status ? { status: search.status } : {}), ...(search.q ? { q: search.q } : {}), ...(search.trash ? { trash: true } : {}) };
  const createType: ProjectType | null = search.type && (PROJECT_TYPES as readonly string[]).includes(search.type) ? (search.type as ProjectType) : null;
  const aiDoor = search.type !== 'chat-widget' && search.type !== 'qr-code';
  const buildWithAi = () => {
    if (search.type === 'webinar') setCreating('webinar-ai');
    else setCreating('brief');
  };

  return (
    <div className="flex min-h-full flex-col" data-testid="sites-list">
      <PageHeader
        title={t('sites.list.title')}
        actions={
          <>
            <IfMay tool="sites.projects.create">
              {aiDoor ? <UploadSite subAccountId={subAccountId} /> : null}
              {aiDoor ? (
                <Button variant="secondary" onClick={buildWithAi} data-testid="build-with-ai">
                  <Icon icon={Sparkles} size="sm" />
                  {t('sites.studio.buildWithAi')}
                </Button>
              ) : null}
              <Button variant="primary" onClick={() => (search.type === 'chat-widget' ? setCreatingWidget(true) : search.type === 'qr-code' ? setCreatingQr(true) : setCreating('choose'))} data-testid="create-project">
                <Icon icon={Plus} size="sm" />
                {t('sites.list.create')}
              </Button>
            </IfMay>
          </>
        }
      />
      <GenerationsStrip run={search.run} onOpen={(projectId, type) => void navigate({ to: opensInEditor(type) ? '/s/$subAccountId/sites/$projectId/editor' : '/s/$subAccountId/sites/$projectId', params: { subAccountId, projectId } })} />
      <div className="flex flex-wrap items-center gap-2 px-4 py-3 md:px-6" role="toolbar" aria-label={t('sites.list.toolbar')}>
        <form
          className="relative w-full sm:w-64"
          role="search"
          onSubmit={(e) => {
            e.preventDefault();
            go({ ...without(filters, 'q'), ...(q.trim() ? { q: q.trim() } : {}) });
          }}
        >
          <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2 top-1/2 -translate-y-1/2 text-text-muted" />
          <Input className="ps-8" aria-label={t('sites.list.search')} placeholder={t('sites.list.search')} value={q} onChange={(e) => setQ(e.target.value)} data-testid="sites-search" />
        </form>
        <Select
          value={search.type ?? ALL}
          onValueChange={(value) => {
            go({ ...without(filters, 'type'), ...(isListType(value) ? { type: value } : {}) });
          }}
        >
          <SelectTrigger className="w-40" aria-label={t('sites.list.type')} data-testid="sites-type-filter">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>{t('sites.list.allTypes')}</SelectItem>
            {LIST_TYPES.map((type) => (
              <SelectItem key={type} value={type}>
                {t(typesKey(type))}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {search.type !== 'qr-code' && search.type !== 'chat-widget' && !search.trash ? (
          <Select
            value={search.status ?? ALL}
            onValueChange={(value) => {
              go({ ...without(filters, 'status'), ...(value === 'draft' || value === 'published' ? { status: value } : {}) });
            }}
          >
            <SelectTrigger className="w-36" aria-label={t('sites.list.status')} data-testid="sites-status-filter">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={ALL}>{t('sites.list.allStatuses')}</SelectItem>
              <SelectItem value="published">{t('sites.status.published')}</SelectItem>
              <SelectItem value="draft">{t('sites.status.draft')}</SelectItem>
            </SelectContent>
          </Select>
        ) : null}
        <div className="ms-auto flex items-center gap-2">
          {search.trash && search.type !== 'chat-widget' && search.type !== 'qr-code' ? (
            <Button size="sm" variant="danger" onClick={() => setEmptying(true)} data-testid="empty-trash">
              {t('sites.trash.empty')}
            </Button>
          ) : null}
          {search.type === 'qr-code' ? null : (
          <Button size="sm" variant={search.trash ? 'secondary' : 'ghost'} aria-pressed={search.trash === true} onClick={() => go(search.trash ? {} : { trash: true })} data-testid="trash-toggle">
            <Icon icon={Trash2} size="sm" />
            {t('sites.list.trash')}
          </Button>
          )}
        </div>
      </div>
      <div className="px-4 pb-6 md:px-6">
        {search.type === 'qr-code' ? (
          <QrCodes creating={creatingQr} onCloseCreate={() => setCreatingQr(false)} />
        ) : search.type === 'chat-widget' ? (
          <ChatWidgets trash={search.trash === true} query={search.q} creating={creatingWidget} onCreated={() => undefined} onCloseCreate={() => setCreatingWidget(false)} />
        ) : (
          <Projects subAccountId={subAccountId} search={search} onCreate={() => setCreating('choose')} onBuildWithAi={buildWithAi} />
        )}
      </div>
      <Dialog open={creating === 'brief'} onOpenChange={(open) => { if (!open) setCreating(null); }}>
        <DialogContent title={t('sites.studio.buildWithAi')} closeLabel={t('shell.close')} className="sm:max-w-3xl">
          {creating === 'brief' ? <Studio embedded subAccountId={subAccountId} /> : null}
        </DialogContent>
      </Dialog>
      <CreateProjectDialog onBrief={buildWithAi} open={creating === 'choose' || creating === 'webinar-ai'} startWithWebinarAi={creating === 'webinar-ai'} initialType={createType} subAccountId={subAccountId} onClose={() => setCreating(null)} />
      <EmptyTrashDialog open={emptying} onClose={() => setEmptying(false)} />
    </div>
  );
}

function Projects({ subAccountId, search, onCreate, onBuildWithAi }: { subAccountId: string; search: SitesSearch; onCreate: () => void; onBuildWithAi: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const act = useAct();
  const { publish, dialog: blanks } = usePublish();
  const toast = useToast();
  const navigate = useNavigate();
  const takeDown = useTakeDown();
  const input = { limit: PAGE, ...(search.type ? { type: search.type } : {}), ...(search.status ? { status: search.status } : {}), ...(search.q ? { query: search.q } : {}), ...(search.trash ? { trash: true } : {}) };
  const list = useToolQuery('sites.projects.list', input);
  const [more, setMore] = useState<{ key: string; rows: ListItem[]; cursor: string | null }>({ key: '', rows: [], cursor: null });
  const key = JSON.stringify(input);
  useLiveChange(() => setMore({ key: '', rows: [], cursor: null }));
  const extra = more.key === key ? more.rows : [];
  const cursor = more.key === key ? more.cursor : (list.data?.cursor ?? null);
  const rows = [...(list.data?.projects ?? []), ...extra.filter((row) => !list.data?.projects.some((p) => p.id === row.id))];
  const filtered = search.q !== undefined || search.type !== undefined || search.status !== undefined;
  const [renaming, setRenaming] = useState<ListItem | null>(null);
  const saveTemplate = useMaySaveTemplate();
  const [templating, setTemplating] = useState<TemplateSource | null>(null);
  const templateSource = (row: ListItem): TemplateSource | null => {
    if (!isProjectType(row.type)) return null;
    const source = { id: row.id, type: row.type, name: row.name, formId: row.formId };
    return canSaveTemplate(source) ? source : null;
  };

  const loadMore = async () => {
    if (!cursor) return;
    try {
      const page = await api.call('sites.projects.list', { ...input, cursor });
      setMore({ key, rows: [...extra, ...page.projects], cursor: page.cursor });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };

  const open = (row: ListItem) =>
    void navigate(row.source !== 'static' && opensInEditor(row.type) ? { to: '/s/$subAccountId/sites/$projectId/editor', params: { subAccountId, projectId: row.id } } : { to: '/s/$subAccountId/sites/$projectId', params: { subAccountId, projectId: row.id } });
  const settings = (row: ListItem) => void navigate({ to: '/s/$subAccountId/sites/$projectId', params: { subAccountId, projectId: row.id } });
  const preview = async (row: ListItem) => {
    const tab = window.open('', '_blank');
    try {
      const made = await api.call('sites.previews.create', { projectId: row.id });
      if (tab) tab.location.href = made.url;
      else window.open(made.url, '_blank', 'noopener');
    } catch (caught) {
      tab?.close();
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };

  if (list.error && !list.data)
    return (
      <Notice
        tone="danger"
        title={t('sites.list.readError')}
        description={list.error.message}
        action={
          <Button size="sm" onClick={() => void list.refresh()}>
            {t('records.retry')}
          </Button>
        }
        data-testid="sites-read-error"
      />
    );
  if (list.loading)
    return (
      <div className="flex flex-col gap-2" aria-busy="true">
        <Skeleton className="h-row w-full" />
        <Skeleton className="h-row w-full" />
        <Skeleton className="h-row w-full" />
      </div>
    );
  if (rows.length === 0)
    return search.trash ? (
      <EmptyState icon={Trash2} title={t('sites.trash.nothing')} />
    ) : filtered ? (
      <EmptyState
        icon={search.type ? TYPE_ICONS[search.type] : Search}
        title={t('sites.list.noMatch')}
        action={
          isStudioType(search.type) && search.q === undefined && search.status === undefined ? (
            <Button variant="secondary" onClick={onBuildWithAi} data-testid="empty-build-with-ai">
              <Icon icon={Sparkles} size="sm" />
              {t('sites.studio.buildWithAi')}
            </Button>
          ) : undefined
        }
      />
    ) : (
      <EmptyState
        icon={Globe}
        title={t('sites.list.empty')}
        action={
          <IfMay tool="sites.projects.create">
            <div className="flex flex-wrap justify-center gap-2">
              <Button variant="secondary" onClick={onBuildWithAi} data-testid="empty-build-with-ai">
                <Icon icon={Sparkles} size="sm" />
                {t('sites.studio.buildWithAi')}
              </Button>
              <Button variant="primary" onClick={onCreate}>
                {t('sites.list.create')}
              </Button>
            </div>
          </IfMay>
        }
      />
    );

  return (
    <div className="flex flex-col gap-3">
      {blanks}
      <div className="overflow-x-auto">
        <Table aria-label={t('sites.list.title')}>
          <TableHeader>
            <tr>
              <TableHead>{t('sites.list.name')}</TableHead>
              <TableHead className="hidden md:table-cell">{t('sites.list.type')}</TableHead>
              <TableHead className="w-px whitespace-nowrap">{t('sites.list.status')}</TableHead>
              <TableHead className="hidden lg:table-cell">{t('sites.list.address')}</TableHead>
              <TableHead className="hidden sm:table-cell">{search.trash ? t('sites.trash.deleted') : t('sites.list.updated')}</TableHead>
              <TableHead>
                <span className="sr-only">{t('sites.list.actions')}</span>
              </TableHead>
            </tr>
          </TableHeader>
          <TableBody>
            {rows.map((row) => (
              <TableRow key={row.id} data-testid="project-row" data-project-id={row.id}>
                <TableCell className="max-w-0 md:max-w-none">
                  <div className="flex min-w-0 items-center gap-2">
                    <Icon icon={TYPE_ICONS[row.type]} size="sm" className="shrink-0 text-text-muted" />
                    {search.trash ? (
                      <span className="truncate text-text">{row.name}</span>
                    ) : (
                      <Link
                        to={row.source !== 'static' && opensInEditor(row.type) ? '/s/$subAccountId/sites/$projectId/editor' : '/s/$subAccountId/sites/$projectId'}
                        params={{ subAccountId, projectId: row.id }}
                        className="truncate text-body-medium text-text hover:underline"
                        data-testid="project-name"
                      >
                        {row.name}
                      </Link>
                    )}
                  </div>
                </TableCell>
                <TableCell className="hidden text-text-secondary md:table-cell">{t(typeKey(row.type))}</TableCell>
                <TableCell className="w-px whitespace-nowrap">
                  <StatusBadge status={row.status} />
                </TableCell>
                <TableCell className="hidden lg:table-cell">
                  {row.url && row.status === 'published' && !search.trash ? (
                    <a href={row.url} target="_blank" rel="noopener noreferrer" className="inline-flex items-center gap-1 text-text-secondary hover:text-text hover:underline">
                      <Mono className="block max-w-60 truncate text-mono-meta">{row.domain ?? new URL(row.url).host}</Mono>
                      <Icon icon={ExternalLink} size="xs" className="shrink-0" />
                    </a>
                  ) : (
                    <Mono className="text-mono-meta text-text-muted">{row.domain ?? '—'}</Mono>
                  )}
                </TableCell>
                <TableCell className="hidden sm:table-cell">
                  <Mono className="text-mono-meta">{format.dateTime(new Date(search.trash && row.deletedAt ? row.deletedAt : row.updatedAt))}</Mono>
                </TableCell>
                <TableCell className="w-10">
                  <Menu>
                    <MenuTrigger asChild>
                      <Button size="icon-sm" variant="ghost" aria-label={t('sites.list.projectActions', { name: row.name })} data-testid="project-actions">
                        <Icon icon={MoreHorizontal} size="sm" />
                      </Button>
                    </MenuTrigger>
                    <MenuContent>
                      {search.trash ? (
                        <MenuItem onSelect={() => void act({ tool: 'sites.projects.restore', input: { id: row.id }, done: (back) => t(back.status === 'published' ? 'sites.list.restoredLive' : 'sites.list.restored', { name: row.name }), refresh: PROJECT_READS })} data-testid="project-restore">
                          {t('sites.list.restore')}
                        </MenuItem>
                      ) : (
                        <>
                          <MenuItem onSelect={() => open(row)}>{t(row.source !== 'static' && opensInEditor(row.type) ? 'sites.list.edit' : 'sites.list.open')}</MenuItem>
                          {row.source !== 'static' && opensInEditor(row.type) ? (
                            <MenuItem onSelect={() => settings(row)} data-testid="project-settings">
                              {t('sites.list.settings')}
                            </MenuItem>
                          ) : null}
                          <MenuItem onSelect={() => void preview(row)}>{t('sites.list.preview')}</MenuItem>
                          {row.status === 'published' ? (
                            <MenuItem onSelect={() => void takeDown.unpublish(row)} data-testid="project-unpublish">
                              {t('sites.list.unpublish')}
                            </MenuItem>
                          ) : (
                            <MenuItem onSelect={() => void publish({ tool: 'sites.projects.publish', input: { id: row.id }, done: () => t('sites.list.published', { name: row.name }), refresh: PROJECT_READS })} data-testid="project-publish">
                              {t('sites.list.publish')}
                            </MenuItem>
                          )}
                          {isProjectType(row.type) ? (
                            <MenuItem onSelect={() => setRenaming(row)} data-testid="project-rename">
                              {t('sites.rename.title')}
                            </MenuItem>
                          ) : null}
                          {saveTemplate.may && templateSource(row) ? (
                            <MenuItem onSelect={() => setTemplating(templateSource(row))} data-testid="project-save-template">
                              {t('templates.save.title')}
                            </MenuItem>
                          ) : null}
                          <MenuSeparator />
                          <MenuItem className="text-danger" onSelect={() => void takeDown.remove(row)} data-testid="project-delete">
                            {t('sites.list.delete')}
                          </MenuItem>
                        </>
                      )}
                    </MenuContent>
                  </Menu>
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </div>
      {renaming ? <RenameDialog project={renaming} open onClose={() => setRenaming(null)} /> : null}
      {takeDown.dialog}
      {saveTemplate.probe}
      {saveTemplate.may && templating ? <SaveTemplateDialog project={templating} subAccountId={subAccountId} open onClose={() => setTemplating(null)} /> : null}
      {cursor ? (
        <div className="flex justify-center">
          <Button onClick={() => void loadMore()} data-testid="sites-more">
            {t('sites.list.more')}
          </Button>
        </div>
      ) : null}
    </div>
  );
}

function EmptyTrashDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const preview = useToolQuery('sites.trash.empty.preview', open ? {} : null);
  const purge = async () => {
    setBusy(true);
    try {
      const { data } = await api.change('sites.trash.empty', {});
      api.cache.invalidate(...PROJECT_READS);
      toast({ message: t('sites.trash.emptied', { count: format.number(data.purged) }) });
      onClose();
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    } finally {
      setBusy(false);
    }
  };
  const projects = preview.data?.projects ?? [];
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('sites.trash.emptyTitle')} description={t('sites.trash.emptyDescription')} closeLabel={t('shell.close')} data-testid="empty-trash-dialog">
        {preview.error ? <ReadNotice title={t('sites.list.readError')} error={preview.error} /> : null}
        {preview.data && projects.length === 0 ? <p className="text-body text-text-muted">{t('sites.trash.nothing')}</p> : null}
        {projects.length > 0 ? (
          <ul className="flex max-h-60 flex-col gap-1 overflow-y-auto rounded-md border border-border p-2" data-testid="empty-trash-names">
            {projects.map((p) => (
              <li key={p.id} className="flex items-center justify-between gap-2 text-body">
                <span className="truncate text-text">{p.name}</span>
                <Mono className="shrink-0 text-mono-meta text-text-muted">{format.date(new Date(p.deletedAt))}</Mono>
              </li>
            ))}
          </ul>
        ) : null}
        <div className="flex justify-end gap-2">
          <Button variant="ghost" onClick={onClose}>
            {t('records.cancel')}
          </Button>
          <Button variant="danger" disabled={busy || projects.length === 0} onClick={() => void purge()} data-testid="empty-trash-confirm">
            {t('sites.trash.emptyConfirm', { count: format.number(projects.length) })}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
