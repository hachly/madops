// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { dayRange } from '../../i18n/format.ts';
import {
  Badge,
  Button,
  BulkBar,
  Checkbox,
  cn,
  EmptyState,
  Icon,
  Input,
  Label,
  Menu,
  MenuContent,
  MenuItem,
  MenuSeparator,
  MenuTrigger,
  Mono,
  Notice,
  PageHeader,
  Popover,
  PopoverContent,
  PopoverTrigger,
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
  Tag,
  Tooltip,
} from '@mados/ui';
import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import {
  ArrowLeft,
  ChevronDown,
  ChevronRight,
  ExternalLink,
  Folder as FolderIcon,
  FolderInput,
  FolderPlus,
  FolderTree,
  LayoutTemplate,
  List,
  ListFilter,
  MoreVertical,
  Pause,
  Plus,
  Search,
  SearchX,
  Send,
  Sparkles,
  Trash2,
  Upload,
  FilePen,
  Workflow as WorkflowIcon,
  X,
} from 'lucide-react';
import { type ReactNode, useState } from 'react';
import { track } from '../../api/analytics.ts';
import { useApi, useOptionalApi, useSession, useToolQuery } from '../../api/api-context.tsx';
import { errorOf } from '../../api/tools.ts';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { saveBlob } from '../../money/common.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { mayShow, useMay } from '../../shared/may.tsx';
import { PersonName, PersonPicker } from '../../shared/people.tsx';
import { useOpenAssistant } from '../../shell/assistant-panel.tsx';
import { useUndo } from '../../shared/act.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { type WorkflowsSearch } from '../search.ts';
import { activeIn, insideWords, unpublishQuestion, useConfirm } from './confirm.tsx';
import { STATUS_TONE, type Definition, type Inside } from './types.ts';
import { withStepNames } from './forms/preset-problems.ts';
import { kindWords } from './steps.ts';
import { CopyToDialog, ImportDialog, MoveDialog, NameDialog, type Recipe, TemplateLibrary } from './list-dialogs.tsx';
import { usePagedList, useWholeList } from '../../shared/pages.tsx';
import { DateRange, ListTabs, ReviewTable, StatsStrip } from './list-parts.tsx';

type WorkflowRow = ToolOutput<'workflows.list'>['workflows'][number];
type FolderRow = ToolOutput<'workflows.list'>['folders'][number];
type Status = WorkflowRow['status'];
type BulkAction = 'publish' | 'pause' | 'draft' | 'delete';

const STATUSES = Object.keys(STATUS_TONE) as Status[];
const ALL = 'all';
const NO_SELECTION: ReadonlySet<string> = new Set();
const LIST_TOOLS = [
  'workflows.create',
  'workflows.import',
  'workflows.update',
  'workflows.publish',
  'workflows.pause',
  'workflows.resume',
  'workflows.unpublish',
  'workflows.move',
  'workflows.copy',
  'workflows.export',
  'workflows.delete',
  'workflows.restore',
  'workflows.bulk',
  'workflows.folders.create',
  'workflows.folders.update',
  'workflows.folders.delete',
] as const;
const LIST_PAGE = 50;

const CURRENT_MARK = 'relative before:absolute before:inset-y-0 before:start-0 before:w-0.75 before:bg-accent';

export function WorkflowsScreen() {
  const { subAccountId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId) return <ModulePage module="automation" />;
  return <WorkflowsList key={subAccountId} subAccountId={subAccountId} />;
}

function WorkflowsList({ subAccountId }: { subAccountId: string }) {
  const { t, format, prefs } = useApp();
  const api = useApi();
  const toast = useToast();
  const confirm = useConfirm();
  const undo = useUndo();
  const navigate = useNavigate();
  const openAssistant = useOpenAssistant();
  const { session } = useSession();
  const { may, probe } = useMay(LIST_TOOLS);
  const can = (tool: (typeof LIST_TOOLS)[number]) => mayShow(may, tool);
  const search: WorkflowsSearch = useSearch({ strict: false });
  const folderId = search.folder ?? null;
  const trash = search.trash === true;
  const [review, setReview] = useState(false);
  const [q, setQ] = useState(search.q ?? '');
  const [seenQ, setSeenQ] = useState(search.q);
  if (search.q !== seenQ) {
    setSeenQ(search.q);
    setQ(search.q ?? '');
  }
  const [status, setStatus] = useState<Status | typeof ALL>(ALL);
  const [triggerKind, setTriggerKind] = useState<string>(ALL);
  const [stepKind, setStepKind] = useState<string>(ALL);
  const [updatedBy, setUpdatedBy] = useState<string | null>(null);
  const [createdFrom, setCreatedFrom] = useState('');
  const [createdTo, setCreatedTo] = useState('');
  const [flat, setFlat] = useState(false);
  const [opened, setOpened] = useState<string | null>(null);
  const [creating, setCreating] = useState<'scratch' | 'template' | null>(null);
  const [creatingFolder, setCreatingFolder] = useState(false);
  const [renamingFolder, setRenamingFolder] = useState<FolderRow | null>(null);
  const [renaming, setRenaming] = useState<WorkflowRow | null>(null);
  const [moving, setMoving] = useState<WorkflowRow[] | null>(null);
  const [movingFolder, setMovingFolder] = useState<FolderRow | null>(null);
  const [importing, setImporting] = useState(false);
  const [copyingTo, setCopyingTo] = useState<WorkflowRow | null>(null);

  const filterCount = Number(status !== ALL) + Number(triggerKind !== ALL) + Number(stepKind !== ALL) + Number(updatedBy !== null) + Number(createdFrom !== '' || createdTo !== '');
  const filtered = filterCount > 0;
  const searching = Boolean(search.q);
  const flatList = trash || searching || filtered || flat;
  const created = dayRange({ from: createdFrom, to: createdTo }, prefs.timeZone);
  const listInput = {
    limit: LIST_PAGE,
    ...(search.q ? { q: search.q } : {}),
    ...(trash ? { trash: true } : {}),
    ...(status !== ALL && !trash ? { status: [status] } : {}),
    ...(triggerKind !== ALL && !trash ? { triggerKind } : {}),
    ...(stepKind !== ALL && !trash ? { stepKind: [stepKind] } : {}),
    ...(updatedBy && !trash ? { updatedBy } : {}),
    ...(created.from && !trash ? { createdFrom: created.from } : {}),
    ...(created.to && !trash ? { createdTo: created.to } : {}),
    ...(folderId && !flatList ? { folderId } : {}),
    ...(!folderId && !flatList ? { topLevel: true } : {}),
  };
  const list = usePagedList('workflows.list', review ? null : listInput, 'workflow-pager');
  const everything = useWholeList('workflows.list', 'workflows', {});
  const problems = useToolQuery('workflows.problems.list', {});
  const kinds = useToolQuery('workflows.triggers.list', {});

  const folders = list.data?.folders ?? everything.data?.folders ?? [];
  const current = folders.find((f) => f.id === folderId) ?? null;
  const childFolders = flatList || list.page > 1 ? [] : folders.filter((f) => f.parentId === folderId);
  const rows = (list.data?.workflows ?? []).filter((w) => flatList || w.folderId === folderId);
  const allWorkflows = everything.rows;
  const byId = new Map(folders.map((f) => [f.id, f]));
  const trailOf = (id: string | null) => {
    const trail: FolderRow[] = [];
    for (let at = byId.get(id ?? ''); at && !trail.includes(at); at = byId.get(at.parentId ?? '')) trail.unshift(at);
    return trail;
  };
  const inFolder = (folder: FolderRow) => allWorkflows.filter((w) => trailOf(w.folderId).includes(folder)).length;
  const reviewWorkflows = new Set((problems.data?.problems ?? []).map((p) => p.workflowId)).size;
  const triggerChoices = [...new Set(allWorkflows.flatMap((w) => w.triggers.map((tr) => tr.kind)).filter(Boolean))];
  const kindName = (kind: string) => kinds.data?.triggers.find((k) => k.kind === kind)?.description ?? kind;
  const stepList = useToolQuery('workflows.steps.list', {});
  const stepKinds = (stepList.data?.steps ?? []).map((st) => st.kind);
  const stepKindName = (kind: string) => t(kindWords({ id: kind, kind }));

  const shownKey = JSON.stringify([folderId, trash, search.q, status, triggerKind, stepKind, updatedBy, createdFrom, createdTo, flat, list.page]);
  const [selection, setSelection] = useState<{ key: string; ids: ReadonlySet<string> }>({ key: shownKey, ids: NO_SELECTION });
  const selected = selection.key === shownKey ? new Set([...selection.ids].filter((id) => rows.some((w) => w.id === id))) : NO_SELECTION;
  const select = (ids: Iterable<string>) => setSelection({ key: shownKey, ids: new Set(ids) });
  const toggle = (id: string) => select(selected.has(id) ? [...selected].filter((x) => x !== id) : [...selected, id]);
  const allSelected = rows.length > 0 && selected.size === rows.length;
  const presentStatuses = STATUSES.filter((s) => rows.some((w) => w.status === s));

  const go = (next: WorkflowsSearch) => void navigate({ to: '/s/$subAccountId/automation', params: { subAccountId }, search: next });
  const refresh = () => {
    api.cache.invalidate('workflows.list');
    api.cache.invalidate('workflows.problems.list');
  };
  const editorLink = (id: string) => ({ to: '/s/$subAccountId/automation/workflows/$workflowId' as const, params: { subAccountId, workflowId: id } });
  const undoable = (entryId: string | null) =>
    entryId
      ? {
          actionLabel: t('records.undo'),
          onAction: () => void undo([entryId], ['workflows.list', 'workflows.problems.list']),
        }
      : {};

  const onlyDiscordPlace = async () => {
    const read = await api.call('discord.connections.list', {}).catch(() => null);
    const live = (read?.connections ?? []).filter((c) => c.status === 'connected');
    const channel = live[0]?.channels[0];
    return live.length === 1 && live[0] && channel ? { connectionId: live[0].id, channel } : null;
  };

  const create = async (name: string, recipe: Recipe | null) => {
    try {
      const place = recipe?.definition.steps.some((s) => s.kind === 'tool' && s.tool === 'discord.messages.post') ? await onlyDiscordPlace() : null;
      const ready = (s: Recipe['definition']['steps'][number]) =>
        s.kind === 'task' && s.assignee === 'owner' && !s.otherwise ? { ...s, otherwise: api.session.userId } : place && s.kind === 'tool' && s.tool === 'discord.messages.post' ? { ...s, input: { ...s.input, ...place } } : s;
      const from = recipe ? { ...recipe.definition, steps: recipe.definition.steps.map(ready) } : null;
      const { data } = await api.change('workflows.create', { name, type: recipe?.type ?? 'marketing', ...(from ? { from } : {}), ...(folderId && !trash ? { folderId } : {}) });
      refresh();
      void navigate(editorLink(data.id));
      return null;
    } catch (caught) {
      return errorOf(caught);
    }
  };

  const importFile = async (file: string, name: string) => {
    try {
      const { data, entryId } = await api.change('workflows.import', { file, ...(name ? { name } : {}), ...(folderId && !trash ? { folderId } : {}) });
      refresh();
      toast({ message: t('automation.list.imported', { name: data.name }), ...undoable(entryId) });
      void navigate(editorLink(data.id));
      return null;
    } catch (caught) {
      return errorOf(caught);
    }
  };

  const exportFile = async (w: WorkflowRow) => {
    try {
      const out = await api.call('workflows.export', { id: w.id });
      saveBlob(new Blob([out.file], { type: 'application/json' }), out.fileName);
      toast({ message: t('automation.list.exported', { name: w.name }) });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };

  const createFolder = async (name: string) => {
    try {
      await api.change('workflows.folders.create', { name, ...(folderId ? { parentId: folderId } : {}) });
      refresh();
      toast({ message: t('automation.list.folderMade', { name }) });
      return null;
    } catch (caught) {
      return errorOf(caught);
    }
  };

  const renameFolder = async (name: string) => {
    if (!renamingFolder) return null;
    try {
      const { entryId } = await api.change('workflows.folders.update', { id: renamingFolder.id, name });
      refresh();
      toast({ message: t('automation.list.renamed', { name }), ...undoable(entryId) });
      return null;
    } catch (caught) {
      return errorOf(caught);
    }
  };

  const renameWorkflow = async (name: string) => {
    if (!renaming) return null;
    try {
      const { entryId } = await api.change('workflows.update', { id: renaming.id, name });
      refresh();
      toast({ message: t('automation.list.renamed', { name }), ...undoable(entryId) });
      return null;
    } catch (caught) {
      return errorOf(caught);
    }
  };

  const act = async (tool: string, input: object, done: string | ((data: unknown) => string)): Promise<unknown> => {
    try {
      const { data, entryId } = await api.changeNamed<unknown>(tool, input);
      refresh();
      if (tool === 'workflows.publish') track('workflow.published', { from: 'list' });
      toast({ message: typeof done === 'string' ? done : done(data), ...undoable(entryId) });
      return data;
    } catch (caught) {
      const error = errorOf(caught);
      toast({ message: error.message, tone: 'danger' });
      return null;
    }
  };

  const publish = async (w: { id: string; name: string }) => {
    const checked = await api.call('workflows.validate', { id: w.id }).catch(() => null);
    const asks = checked?.problems.length === 0 ? checked.warnings.filter((warning) => warning.note !== true) : [];
    if (asks.length > 0) {
      const { draft } = await api.call('workflows.get', { id: w.id });
      const description = asks.map((warning) => withStepNames(draft as unknown as Definition, warning.message, t)).join(' ');
      if (!(await confirm.ask({ title: t('automation.editor.warnings'), description, confirm: t('shared.mergeFields.publishAnyway'), cancel: t('records.cancel') }))) return;
    }
    await act('workflows.publish', { id: w.id }, (data) => insideWords(t('automation.list.published', { name: w.name }), (data as { inside?: Inside }).inside, t));
  };

  const unpublish = async (w: WorkflowRow) => {
    const sure = await confirm.ask(unpublishQuestion(t('automation.confirm.unpublish.title', { name: w.name }), w.status === 'paused', w.counts.active, { t, format }));
    if (sure) await act('workflows.unpublish', { id: w.id, stop: sure === true }, t('automation.list.unpublished', { name: w.name }));
  };

  const remove = async (w: WorkflowRow) => {
    const active = w.counts.active;
    if (active > 0 && !(await confirm.ask({ title: t('automation.confirm.delete.title', { name: w.name }), description: activeIn(active, { t, format }), confirm: t('automation.list.deleteWorkflow') }))) return;
    await act('workflows.delete', { id: w.id, confirm: active > 0 }, t('automation.list.deleted', { name: w.name }));
  };

  const bulk = async (action: BulkAction) => {
    const ids = [...selected];
    const active = action === 'draft' ? rows.reduce((sum, w) => sum + (selected.has(w.id) && w.status === 'published' ? w.counts.active : 0), 0) : 0;
    const sure = active > 0 ? await confirm.ask(unpublishQuestion(t('automation.confirm.unpublish.many', { count: ids.length }), false, active, { t, format })) : 'other';
    if (!sure) return;
    try {
      const { data, entryId } = await api.change('workflows.bulk', { ids, action, ...(sure === true ? { stop: true } : {}) });
      refresh();
      const refused = data.results.filter((r) => !r.ok);
      if (action === 'delete' && (await deleteConfirmed(refused.filter((r) => r.error?.code === 'invalid_input').map((r) => r.id), data.results.length - refused.length))) return;
      const done = t(`automation.list.bulk.${action}` as MessageKey, { count: format.number(data.results.length - refused.length) });
      const why = refused.length ? ` ${t('automation.list.bulk.refused', { count: format.number(refused.length), reasons: refused.map((r) => r.error?.message ?? '').join(' ') })}` : '';
      toast({ message: `${done}${why}`, ...(refused.length ? { tone: 'danger' as const } : {}), ...undoable(entryId) });
      select([]);
    } catch (caught) {
      const error = errorOf(caught);
      if (action === 'delete' && error.code === 'invalid_input' && (await deleteConfirmed(ids, 0))) return;
      toast({ message: error.message, tone: 'danger' });
    }
  };

  const deleteConfirmed = async (refusedIds: string[], already: number): Promise<boolean> => {
    if (refusedIds.length === 0) return false;
    const count = refusedIds.length;
    if (!(await confirm.ask({ title: t('automation.confirm.deleteMany.title', { count }), description: t('automation.list.bulk.confirmDelete', { count }), confirm: t('automation.list.delete') }))) return false;
    let deleted = already;
    const reasons: string[] = [];
    for (const id of refusedIds) {
      try {
        await api.change('workflows.delete', { id, confirm: true });
        deleted++;
      } catch (caught) {
        reasons.push(errorOf(caught).message);
      }
    }
    refresh();
    const done = t('automation.list.bulk.delete', { count: format.number(deleted) });
    const why = reasons.length ? ` ${t('automation.list.bulk.refused', { count: format.number(reasons.length), reasons: reasons.join(' ') })}` : '';
    toast({ message: `${done}${why}`, ...(reasons.length ? { tone: 'danger' as const } : {}) });
    select([]);
    return true;
  };

  const move = async (folder: string | null) => {
    if (!moving) return;
    try {
      const { data, entryId } = await api.change('workflows.move', { ids: moving.map((w) => w.id), folderId: folder });
      refresh();
      const refused = data.results.filter((r) => !r.ok);
      const first = moving[0];
      const done = moving.length === 1 && first ? t('automation.list.moved', { name: first.name }) : t('automation.list.bulk.move', { count: format.number(data.results.length - refused.length) });
      const why = refused.length ? ` ${t('automation.list.bulk.refused', { count: format.number(refused.length), reasons: refused.map((r) => r.error?.message ?? '').join(' ') })}` : '';
      toast({ message: `${done}${why}`, ...(refused.length ? { tone: 'danger' as const } : {}), ...undoable(entryId) });
      select([]);
      setMoving(null);
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };

  const moveFolder = async (parentId: string | null) => {
    if (!movingFolder) return;
    const name = movingFolder.name;
    const moved = await act('workflows.folders.update', { id: movingFolder.id, parentId }, t('automation.list.moved', { name }));
    if (moved) setMovingFolder(null);
  };

  const crumbs = trailOf(current?.id ?? null);
  const parentOf = current?.parentId ?? null;
  const clearFilters = () => {
    setStatus(ALL);
    setTriggerKind(ALL);
    setStepKind(ALL);
    setUpdatedBy(null);
    setCreatedFrom('');
    setCreatedTo('');
  };
  const shownWorkflows = rows.length;
  const total = list.data?.count ?? 0;
  const columns = trash ? 6 : 9;

  const rowMenu = (w: WorkflowRow) => (
    <Menu>
      <MenuTrigger asChild>
        <Button size="icon-sm" variant="ghost" aria-label={t('automation.list.workflowActions', { name: w.name })} data-testid="workflow-actions">
          <Icon icon={MoreVertical} size="sm" />
        </Button>
      </MenuTrigger>
      <MenuContent>
        <MenuItem onSelect={() => void navigate(editorLink(w.id))}>{t('automation.list.edit')}</MenuItem>
        {can('workflows.update') ? <MenuItem onSelect={() => setRenaming(w)}>{t('automation.list.renameWorkflow')}</MenuItem> : null}
        <MenuItem onSelect={() => window.open(`/s/${subAccountId}/automation/workflows/${w.id}`, '_blank', 'noopener')}>{t('automation.list.openNewTab')}</MenuItem>
        <MenuSeparator />
        {(w.status === 'draft' || w.status === 'unpublished') && can('workflows.publish') ? <MenuItem onSelect={() => void publish(w)}>{t('automation.list.publishWorkflow')}</MenuItem> : null}
        {w.status === 'published' && can('workflows.pause') ? <MenuItem onSelect={() => void act('workflows.pause', { id: w.id }, t('automation.list.paused', { name: w.name }))}>{t('automation.list.pauseWorkflow')}</MenuItem> : null}
        {w.status === 'paused' && can('workflows.resume') ? <MenuItem onSelect={() => void act('workflows.resume', { id: w.id }, t('automation.list.resumed', { name: w.name }))}>{t('automation.list.resumeWorkflow')}</MenuItem> : null}
        {(w.status === 'published' || w.status === 'paused') && can('workflows.unpublish') ? (
          <MenuItem onSelect={() => void unpublish(w)}>{t('automation.list.unpublishWorkflow')}</MenuItem>
        ) : null}
        {can('workflows.move') ? <MenuItem onSelect={() => setMoving([w])}>{t('automation.list.moveTo')}</MenuItem> : null}
        {can('workflows.copy') ? <MenuItem onSelect={() => void act('workflows.copy', { id: w.id }, t('automation.list.copied', { name: w.name }))}>{t('automation.list.copy')}</MenuItem> : null}
        {can('workflows.copy') ? (
          <MenuItem onSelect={() => setCopyingTo(w)} data-testid="workflow-copy-to">
            {t('automation.list.copyTo')}
          </MenuItem>
        ) : null}
        {can('workflows.export') ? (
          <MenuItem onSelect={() => void exportFile(w)} data-testid="workflow-export">
            {t('automation.list.export')}
          </MenuItem>
        ) : null}
        {can('workflows.delete') ? (
          <>
            <MenuSeparator />
            <MenuItem className="text-danger" onSelect={() => void remove(w)}>
              {t('automation.list.deleteWorkflow')}
            </MenuItem>
          </>
        ) : null}
      </MenuContent>
    </Menu>
  );

  const toolbar = selected.size > 0 ? (
    <BulkBar
      data-testid="workflow-bulk-bar"
      aria-label={t('automation.list.bulk.label')}
      label={t('automation.list.selected', { count: format.number(selected.size) })}
      actions={
        <>
          {can('workflows.move') ? (
            <Button variant="ghost" size="sm" onClick={() => setMoving(rows.filter((w) => selected.has(w.id)))} data-testid="bulk-move">
              <Icon icon={FolderInput} size="sm" />
              {t('automation.list.move')}
            </Button>
          ) : null}
          {can('workflows.bulk') ? (
            <Button variant="ghost" size="sm" onClick={() => void bulk('publish')} data-testid="bulk-publish">
              <Icon icon={Send} size="sm" />
              {t('automation.list.publish')}
            </Button>
          ) : null}
          {can('workflows.bulk') ? (
            <Button variant="ghost" size="sm" onClick={() => void bulk('pause')} data-testid="bulk-pause">
              <Icon icon={Pause} size="sm" />
              {t('automation.list.pause')}
            </Button>
          ) : null}
          {can('workflows.bulk') ? (
            <Button variant="ghost" size="sm" onClick={() => void bulk('draft')} data-testid="bulk-draft">
              <Icon icon={FilePen} size="sm" />
              {t('automation.list.draftAll')}
            </Button>
          ) : null}
          {can('workflows.bulk') ? (
            <Button variant="ghost" size="sm" className="text-danger" onClick={() => void bulk('delete')} data-testid="bulk-delete">
              <Icon icon={Trash2} size="sm" />
              {t('automation.list.delete')}
            </Button>
          ) : null}
          <Button variant="ghost" size="icon-sm" aria-label={t('automation.list.clearSelection')} onClick={() => select([])}>
            <Icon icon={X} size="sm" />
          </Button>
        </>
      }
    >
      {!allSelected ? (
        <button type="button" className="text-body text-text-accent hover:underline" onClick={() => select(rows.map((w) => w.id))} data-testid="bulk-select-all">
          {t('automation.list.selectAllCount', { count: format.number(rows.length) })}
        </button>
      ) : null}
    </BulkBar>
  ) : (
    <div className="flex min-h-card-header flex-wrap items-center gap-2" role="toolbar" aria-label={t('automation.list.toolbar')}>
      {trash ? null : (
        <>
          <Popover>
            <PopoverTrigger asChild>
              <Button variant="secondary" data-testid="workflow-filters">
                <Icon icon={ListFilter} size="sm" />
                {t('automation.list.filters')}
                {filtered ? <Badge tone="accent">{format.number(filterCount)}</Badge> : null}
              </Button>
            </PopoverTrigger>
            <PopoverContent align="start" className="flex w-80 max-w-full flex-col gap-4" aria-label={t('automation.list.filters')}>
              <div className="flex flex-col gap-1.5">
                <Label htmlFor="workflow-status-filter">{t('automation.list.status')}</Label>
                <Select value={status} onValueChange={(v) => setStatus(v as Status | typeof ALL)}>
                  <SelectTrigger id="workflow-status-filter" data-testid="workflow-status-filter">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={ALL}>{t('automation.list.anyStatus')}</SelectItem>
                    {STATUSES.map((s) => (
                      <SelectItem key={s} value={s}>
                        {t(`automation.status.${s}` as MessageKey)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
              <div className="flex flex-col gap-1.5">
                <Label htmlFor="workflow-trigger-filter">{t('automation.list.trigger')}</Label>
                <Select value={triggerKind} onValueChange={setTriggerKind}>
                  <SelectTrigger id="workflow-trigger-filter" data-testid="workflow-trigger-filter">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={ALL}>{t('automation.list.anyTrigger')}</SelectItem>
                    {triggerChoices.map((kind) => (
                      <SelectItem key={kind} value={kind}>
                        {kindName(kind)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
              <div className="flex flex-col gap-1.5">
                <Label htmlFor="workflow-action-filter">{t('automation.list.actionType')}</Label>
                <Select value={stepKind} onValueChange={setStepKind}>
                  <SelectTrigger id="workflow-action-filter" data-testid="workflow-action-filter">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={ALL}>{t('automation.list.anyAction')}</SelectItem>
                    {stepKinds.map((kind) => (
                      <SelectItem key={kind} value={kind}>
                        {stepKindName(kind)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
              <div className="flex flex-col gap-1.5">
                <Label htmlFor="workflow-updated-by-filter">{t('automation.list.updatedBy')}</Label>
                <PersonPicker id="workflow-updated-by-filter" value={updatedBy} onChange={setUpdatedBy} label={t('automation.list.updatedBy')} placeholder={t('automation.list.anyone')} clearable />
              </div>
              <div className="flex flex-col gap-1.5">
                <span className="text-small text-text">{t('automation.list.createdOn')}</span>
                <DateRange from={createdFrom} to={createdTo} onFrom={setCreatedFrom} onTo={setCreatedTo} label={t('automation.list.createdOn')} testId="workflow-created-filter" />
              </div>
              {filtered ? (
                <Button variant="ghost" size="sm" className="self-start" onClick={clearFilters}>
                  {t('automation.list.clearFilters')}
                </Button>
              ) : null}
            </PopoverContent>
          </Popover>
          {status !== ALL ? (
            <Tag removeLabel={t('automation.list.removeFilter', { name: t(`automation.status.${status}` as MessageKey) })} onRemove={() => setStatus(ALL)}>
              {t('automation.list.statusIs', { status: t(`automation.status.${status}` as MessageKey) })}
            </Tag>
          ) : null}
          {triggerKind !== ALL ? (
            <Tag removeLabel={t('automation.list.removeFilter', { name: kindName(triggerKind) })} onRemove={() => setTriggerKind(ALL)}>
              {t('automation.list.triggerIs', { trigger: kindName(triggerKind) })}
            </Tag>
          ) : null}
          {stepKind !== ALL ? (
            <Tag removeLabel={t('automation.list.removeFilter', { name: stepKindName(stepKind) })} onRemove={() => setStepKind(ALL)}>
              {t('automation.list.actionIs', { action: stepKindName(stepKind) })}
            </Tag>
          ) : null}
          {updatedBy !== null ? (
            <Tag removeLabel={t('automation.list.removeFilter', { name: t('automation.list.updatedBy') })} onRemove={() => setUpdatedBy(null)}>
              {t('automation.list.updatedBy')}: <PersonName userId={updatedBy} />
            </Tag>
          ) : null}
          {createdFrom !== '' || createdTo !== '' ? (
            <Tag
              removeLabel={t('automation.list.removeFilter', { name: t('automation.list.createdOn') })}
              onRemove={() => {
                setCreatedFrom('');
                setCreatedTo('');
              }}
            >
              {t('automation.list.createdBetween', { from: createdFrom ? format.calendarDate(new Date(`${createdFrom}T12:00:00Z`)) : '…', to: createdTo ? format.calendarDate(new Date(`${createdTo}T12:00:00Z`)) : '…' })}
            </Tag>
          ) : null}
        </>
      )}
      <div className="flex flex-1 basis-40 items-center gap-2 sm:ms-auto sm:flex-none sm:basis-auto">
        {trash ? null : (
          <div role="group" aria-label={t('automation.list.view')} className="flex items-center gap-0.5 rounded-sm border border-border-strong p-0.5 shadow-xs max-sm:hidden">
            {(
              [
                { id: 'folders', on: !flat, icon: FolderTree, label: t('automation.list.viewFolders') },
                { id: 'list', on: flat, icon: List, label: t('automation.list.viewList') },
              ] as const
            ).map((v) => (
              <Tooltip key={v.id} label={v.label}>
                <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label={v.label}
                  aria-pressed={v.on}
                  className={cn(v.on && 'bg-hover text-text')}
                  onClick={() => setFlat(v.id === 'list')}
                  data-testid={`workflow-view-${v.id}`}
                >
                  <Icon icon={v.icon} size="sm" />
                </Button>
              </Tooltip>
            ))}
          </div>
        )}
        <form
          className="relative w-full sm:w-72"
          role="search"
          onSubmit={(e) => {
            e.preventDefault();
            go({ ...(folderId && !trash ? { folder: folderId } : {}), ...(q.trim() ? { q: q.trim() } : {}), ...(trash ? { trash: true } : {}) });
          }}
        >
          <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
          <Input className="ps-8 pe-8" aria-label={t('automation.list.search')} placeholder={t('automation.list.search')} value={q} onChange={(e) => setQ(e.target.value)} data-testid="workflow-search" />
          {q ? (
            <button
              type="button"
              aria-label={t('automation.list.clearSearch')}
              className="absolute end-2 top-1/2 inline-flex -translate-y-1/2 rounded-xs text-text-muted hover:text-text"
              onClick={() => {
                setQ('');
                go({ ...(folderId && !trash ? { folder: folderId } : {}), ...(trash ? { trash: true } : {}) });
              }}
            >
              <Icon icon={X} size="sm" />
            </button>
          ) : null}
        </form>
      </div>
    </div>
  );

  return (
    <div className="flex min-h-full flex-col" data-testid="workflows-list">
      {probe}
      <PageHeader
        title={t('automation.list.title')}
        actions={
          <>
            {can('workflows.folders.create') ? (
              <Button onClick={() => setCreatingFolder(true)} data-testid="create-folder" disabled={trash || review}>
                <Icon icon={FolderPlus} size="sm" />
                {t('automation.list.createFolder')}
              </Button>
            ) : null}
            {openAssistant && can('workflows.create') ? (
              <Button className="max-md:hidden" onClick={() => openAssistant()} data-testid="build-with-assistant">
                <Icon icon={Sparkles} size="sm" />
                {t('automation.list.buildWithAssistant')}
              </Button>
            ) : null}
            {can('workflows.create') || can('workflows.import') ? (
            <Menu>
              <MenuTrigger asChild>
                <Button variant="primary" data-testid="create-workflow">
                  <Icon icon={Plus} size="sm" />
                  {t('automation.list.create')}
                  <Icon icon={ChevronDown} size="sm" />
                </Button>
              </MenuTrigger>
              <MenuContent>
                {can('workflows.create') ? (
                  <>
                    <MenuItem onSelect={() => setCreating('scratch')} data-testid="create-from-scratch">
                      <Icon icon={Plus} size="sm" className="text-text-muted" />
                      {t('automation.list.fromScratch')}
                    </MenuItem>
                    <MenuItem onSelect={() => setCreating('template')} data-testid="create-from-template">
                      <Icon icon={LayoutTemplate} size="sm" className="text-text-muted" />
                      {t('automation.list.fromTemplate')}
                    </MenuItem>
                  </>
                ) : null}
                {openAssistant ? (
                  <MenuItem onSelect={() => openAssistant()}>
                    <Icon icon={Sparkles} size="sm" className="text-text-muted" />
                    {t('automation.list.buildWithAssistant')}
                  </MenuItem>
                ) : null}
                {can('workflows.import') ? (
                  <MenuItem onSelect={() => setImporting(true)} disabled={trash} data-testid="create-from-file">
                    <Icon icon={Upload} size="sm" className="text-text-muted" />
                    {t('automation.list.fromFile')}
                  </MenuItem>
                ) : null}
              </MenuContent>
            </Menu>
            ) : null}
          </>
        }
      />
      <ListTabs
        label={t('automation.list.tabs')}
        tabs={[
          {
            id: 'all',
            label: t('automation.list.all'),
            current: !trash && !review,
            onSelect: () => {
              setReview(false);
              if (trash) go({});
            },
            testId: 'workflows-tab-all',
          },
          {
            id: 'review',
            label: t('automation.list.review.title'),
            count: reviewWorkflows,
            current: review,
            onSelect: () => {
              setReview(true);
              if (trash) go({});
            },
            testId: 'workflows-tab-review',
          },
          {
            id: 'deleted',
            label: t('automation.list.trash'),
            current: trash && !review,
            onSelect: () => {
              setReview(false);
              if (!trash) go({ trash: true });
            },
            testId: 'trash-toggle',
          },
        ]}
      />

      <div className="flex flex-col md:mx-2 md:mb-6">
        {review ? (
          <div className="flex flex-col gap-3 p-4">
            {problems.error ? <Notice tone="danger" title={t('automation.list.review.readError')} description={problems.error.message} /> : null}
            <ReviewTable subAccountId={subAccountId} problems={problems.data?.problems ?? []} loading={problems.loading} nameOf={(id) => allWorkflows.find((w) => w.id === id)?.name ?? null} />
          </div>
        ) : (
          <>
            <div className="flex flex-col gap-3 p-4 pb-3">
              {toolbar}
              {current && !flatList ? (
                <nav className="flex min-w-0 items-center gap-1 text-body" aria-label={t('automation.list.folders')} data-testid="folder-path">
                  <Tooltip label={t('automation.list.up')}>
                    <Button variant="ghost" size="icon-sm" aria-label={t('automation.list.up')} onClick={() => go(parentOf ? { folder: parentOf } : {})}>
                      <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
                    </Button>
                  </Tooltip>
                  <button type="button" className="shrink-0 text-text-secondary hover:text-text hover:underline" onClick={() => go({})}>
                    {t('automation.list.all')}
                  </button>
                  {crumbs.map((c, i) => (
                    <span key={`${c.name}-${i}`} className="flex min-w-0 items-center gap-1">
                      <Icon icon={ChevronRight} size="xs" className="shrink-0 text-text-muted rtl:-scale-x-100" />
                      {i === crumbs.length - 1 ? (
                        <span className="truncate text-body-medium text-text" aria-current="page">
                          {c.name}
                        </span>
                      ) : (
                        <button type="button" className="truncate text-text-secondary hover:text-text hover:underline" onClick={() => go(c.id ? { folder: c.id } : {})}>
                          {c.name}
                        </button>
                      )}
                    </span>
                  ))}
                </nav>
              ) : null}
              {list.error ? (
                <Notice
                  tone="danger"
                  title={t('automation.list.readError')}
                  description={list.error.message}
                  action={
                    <Button size="sm" onClick={() => void list.refresh()}>
                      {t('records.retry')}
                    </Button>
                  }
                />
              ) : null}
            </div>

            <div className="px-4">
              <div className="overflow-x-auto">
                <Table aria-label={trash ? t('automation.list.trash') : t('automation.list.title')} aria-busy={list.loading}>
                  <TableHeader>
                    {trash ? (
                      <tr>
                        <TableHead>{t('automation.list.workflowName')}</TableHead>
                        <TableHead className="w-48">{t('automation.list.folder')}</TableHead>
                        <TableHead className="w-40">{t('automation.list.deletedBy')}</TableHead>
                        <TableHead className="w-32">{t('automation.list.createdOn')}</TableHead>
                        <TableHead className="w-48">{t('automation.list.deletedOn')}</TableHead>
                        <TableHead className="w-28">
                          <span className="sr-only">{t('automation.list.actions')}</span>
                        </TableHead>
                      </tr>
                    ) : (
                      <tr>
                        <TableHead className="w-16">
                          <span className="flex items-center gap-1">
                            <Checkbox
                              aria-label={t('automation.list.selectShown')}
                              disabled={rows.length === 0}
                              checked={allSelected ? true : selected.size > 0 ? 'indeterminate' : false}
                              onCheckedChange={(value) => select(value === true ? rows.map((w) => w.id) : [])}
                            />
                            <Menu>
                              <MenuTrigger asChild>
                                <Button variant="ghost" size="icon-sm" className="size-5 pointer-coarse:size-control-sm" aria-label={t('automation.list.selectBy')} disabled={rows.length === 0} data-testid="workflow-select-by">
                                  <Icon icon={ChevronDown} size="xs" />
                                </Button>
                              </MenuTrigger>
                              <MenuContent align="start">
                                <MenuItem onSelect={() => select(rows.map((w) => w.id))}>{t('automation.list.selectAll')}</MenuItem>
                                {presentStatuses.map((s) => (
                                  <MenuItem key={s} onSelect={() => select(rows.filter((w) => w.status === s).map((w) => w.id))}>
                                    {t(`automation.list.selectStatus.${s}` as MessageKey)}
                                  </MenuItem>
                                ))}
                                {selected.size > 0 ? (
                                  <>
                                    <MenuSeparator />
                                    <MenuItem onSelect={() => select([])}>{t('automation.list.clearSelection')}</MenuItem>
                                  </>
                                ) : null}
                              </MenuContent>
                            </Menu>
                          </span>
                        </TableHead>
                        <TableHead>{t('automation.list.name')}</TableHead>
                        <TableHead className="w-32">{t('automation.list.status')}</TableHead>
                        <TableHead className="w-36 text-end">{t('automation.list.totalEnrolled')}</TableHead>
                        <TableHead className="w-36 text-end">{t('automation.list.activeEnrolled')}</TableHead>
                        <TableHead className="w-48">{t('automation.list.lastUpdated')}</TableHead>
                        <TableHead className="w-32">{t('automation.list.createdOn')}</TableHead>
                        <TableHead className="w-16 text-center">{t('automation.list.stats')}</TableHead>
                        <TableHead className="w-12">
                          <span className="sr-only">{t('automation.list.actions')}</span>
                        </TableHead>
                      </tr>
                    )}
                  </TableHeader>
                  <TableBody>
                    {list.loading
                      ? Array.from({ length: 5 }, (_, i) => (
                          <TableRow key={i}>
                            {Array.from({ length: columns }, (__, j) => (
                              <TableCell key={j}>
                                <Skeleton className={j === (trash ? 0 : 1) ? 'w-48' : 'w-12'} />
                              </TableCell>
                            ))}
                          </TableRow>
                        ))
                      : null}
                    {childFolders.map((folder) => (
                      <TableRow key={folder.id} data-testid="folder-row">
                        <TableCell />
                        <TableCell>
                          <button type="button" className="flex min-w-0 items-center gap-2 text-body-medium text-text hover:underline" onClick={() => go({ folder: folder.id })}>
                            <Icon icon={FolderIcon} size="sm" className="shrink-0 text-text-muted" />
                            <span className="truncate">{folder.name}</span>
                            {everything.complete ? <Mono className="shrink-0 text-mono-small text-text-muted">{t('automation.list.folderCount', { count: format.number(inFolder(folder)) })}</Mono> : null}
                          </button>
                        </TableCell>
                        <TableCell />
                        <TableCell />
                        <TableCell />
                        <TableCell />
                        <TableCell />
                        <TableCell />
                        <TableCell>
                          <Menu>
                            <MenuTrigger asChild>
                              <Button size="icon-sm" variant="ghost" aria-label={t('automation.list.folderActions', { name: folder.name })}>
                                <Icon icon={MoreVertical} size="sm" />
                              </Button>
                            </MenuTrigger>
                            <MenuContent>
                              <MenuItem onSelect={() => go({ folder: folder.id })}>{t('automation.list.openFolder')}</MenuItem>
                              {can('workflows.folders.update') ? <MenuItem onSelect={() => setRenamingFolder(folder)}>{t('automation.list.rename')}</MenuItem> : null}
                              {can('workflows.folders.update') ? (
                                <MenuItem onSelect={() => setMovingFolder(folder)} data-testid="folder-move">
                                  {t('automation.list.moveTo')}
                                </MenuItem>
                              ) : null}
                              {can('workflows.folders.delete') ? (
                                <>
                                  <MenuSeparator />
                                  <MenuItem className="text-danger" onSelect={() => void act('workflows.folders.delete', { id: folder.id }, t('automation.list.folderDeleted', { name: folder.name }))}>
                                    {t('automation.list.deleteFolder')}
                                  </MenuItem>
                                </>
                              ) : null}
                            </MenuContent>
                          </Menu>
                        </TableCell>
                      </TableRow>
                    ))}
                    {rows.map((w) =>
                      trash ? (
                        <TableRow key={w.id} data-testid="workflow-row">
                          <TableCell className="text-body-medium text-text">{w.name}</TableCell>
                          <TableCell className="text-text-secondary">{w.folderPath.length ? w.folderPath.join(' / ') : <span className="text-text-muted">{t('automation.list.topLevel')}</span>}</TableCell>
                          <TableCell className="text-text-secondary">{w.deletedBy ? <ByWhom principal={w.deletedBy} /> : null}</TableCell>
                          <TableCell>
                            <Mono className="text-mono-meta text-text-secondary">{format.date(new Date(w.createdAt))}</Mono>
                          </TableCell>
                          <TableCell>{w.deletedAt ? <Mono className="text-mono-meta text-text-secondary">{format.dateTime(new Date(w.deletedAt))}</Mono> : null}</TableCell>
                          <TableCell>
                            {can('workflows.restore') ? (
                            <Button size="sm" variant="secondary" onClick={() => void act('workflows.restore', { id: w.id }, t('automation.list.restored', { name: w.name }))} data-testid="workflow-restore" aria-label={t('automation.list.restoreNamed', { name: w.name })}>
                              {t('automation.list.restore')}
                            </Button>
                            ) : null}
                          </TableCell>
                        </TableRow>
                      ) : (
                        <WorkflowRows
                          key={w.id}
                          workflow={w}
                          subAccountId={subAccountId}
                          selected={selected.has(w.id)}
                          onToggle={() => toggle(w.id)}
                          opened={opened === w.id}
                          onOpen={() => setOpened(opened === w.id ? null : w.id)}
                          showPath={flatList}
                          kinds={kinds.data?.triggers ?? []}
                          menu={rowMenu(w)}
                        />
                      ),
                    )}
                  </TableBody>
                </Table>
                {list.data && childFolders.length === 0 && rows.length === 0 ? (
                  trash ? (
                    <EmptyState icon={Trash2} title={t('automation.list.trashEmpty')} />
                  ) : searching || filtered ? (
                    <EmptyState
                      icon={SearchX}
                      title={t('automation.list.noMatch')}
                      action={
                        <Button
                          onClick={() => {
                            clearFilters();
                            setQ('');
                            go(folderId ? { folder: folderId } : {});
                          }}
                        >
                          {t('automation.list.clearAll')}
                        </Button>
                      }
                    />
                  ) : current ? (
                    <EmptyState icon={FolderIcon} title={t('automation.list.folderEmpty')} />
                  ) : (
                    <EmptyState
                      icon={WorkflowIcon}
                      title={t('automation.list.empty')}
                      action={
                        can('workflows.create') ? (
                          <Button variant="primary" onClick={() => setCreating('template')}>
                            {t('automation.list.fromTemplate')}
                          </Button>
                        ) : undefined
                      }
                    />
                  )
                ) : null}
              </div>
            </div>
            <div className="flex flex-wrap items-center justify-between gap-2 px-4">
              <p className="flex h-12 items-center text-small text-text-muted" data-testid="workflow-count">
                {list.data
                  ? total > list.data.workflows.length
                    ? t('automation.list.countOf', { shown: format.number(list.data.workflows.length), count: format.number(total) })
                    : format.list([...(childFolders.length ? [t('automation.list.folderTotal', { count: format.number(childFolders.length) })] : []), t('automation.list.count', { count: format.number(shownWorkflows) })])
                  : null}
              </p>
              {list.pager}
            </div>
          </>
        )}
      </div>

      <NameDialog
        open={creating === 'scratch'}
        title={t('automation.list.createTitle')}
        label={t('automation.list.name')}
        initial=""
        submit={t('automation.list.createSubmit')}
        onClose={() => setCreating(null)}
        onDone={(name) => create(name, null)}
        testId="new-workflow-dialog"
      />
      <TemplateLibrary open={creating === 'template'} onClose={() => setCreating(null)} onDone={create} />
      <NameDialog
        open={creatingFolder}
        title={t('automation.list.createFolder')}
        label={t('automation.list.folderName')}
        initial=""
        submit={t('automation.list.createSubmit')}
        onClose={() => setCreatingFolder(false)}
        onDone={createFolder}
        testId="create-folder-dialog"
      />
      <NameDialog
        open={renamingFolder !== null}
        title={t('automation.list.rename')}
        label={t('automation.list.folderName')}
        initial={renamingFolder?.name ?? ''}
        submit={t('records.save')}
        onClose={() => setRenamingFolder(null)}
        onDone={renameFolder}
        testId="rename-folder-dialog"
      />
      <NameDialog
        open={renaming !== null}
        title={t('automation.list.renameWorkflow')}
        label={t('automation.list.name')}
        initial={renaming?.name ?? ''}
        submit={t('records.save')}
        onClose={() => setRenaming(null)}
        onDone={renameWorkflow}
        testId="rename-workflow-dialog"
      />
      <MoveDialog names={moving ? moving.map((w) => w.name) : null} folders={folders} onClose={() => setMoving(null)} onMove={move} />
      <MoveDialog names={movingFolder ? [movingFolder.name] : null} folders={folders} moving={movingFolder} onClose={() => setMovingFolder(null)} onMove={moveFolder} />
      <ImportDialog open={importing} onClose={() => setImporting(false)} onDone={importFile} />
      <CopyToDialog
        workflow={copyingTo}
        onClose={() => setCopyingTo(null)}
        onCopied={(copy, to) =>
          toast({
            message: to === subAccountId ? t('automation.list.copied', { name: copyingTo?.name ?? copy.name }) : t('automation.list.copiedTo', { name: copy.name, place: session?.subAccounts.find((p) => p.id === to)?.name ?? '' }),
            actionLabel: t('automation.list.review.open'),
            onAction: () => void navigate({ to: '/s/$subAccountId/automation/workflows/$workflowId', params: { subAccountId: to, workflowId: copy.id } }),
          })
        }
      />
      {confirm.dialog}
    </div>
  );
}

function ByWhom({ principal }: { principal: { kind: string; id: string } }) {
  const { t } = useApp();
  if (principal.kind === 'user') return <PersonName userId={principal.id} />;
  return <span>{t('automation.list.byOther')}</span>;
}

function WorkflowRows({
  workflow: w,
  subAccountId,
  selected,
  onToggle,
  opened,
  onOpen,
  showPath,
  kinds,
  menu,
}: {
  workflow: WorkflowRow;
  subAccountId: string;
  selected: boolean;
  onToggle: () => void;
  opened: boolean;
  onOpen: () => void;
  showPath: boolean;
  kinds: ToolOutput<'workflows.triggers.list'>['triggers'];
  menu: ReactNode;
}) {
  const { t, format } = useApp();
  const link = { to: '/s/$subAccountId/automation/workflows/$workflowId' as const, params: { subAccountId, workflowId: w.id } };
  return (
    <>
      <TableRow selected={selected} data-testid="workflow-row">
        <TableCell className={cn(opened && CURRENT_MARK)}>
          <Checkbox checked={selected} onCheckedChange={onToggle} aria-label={t('automation.list.selectOne', { name: w.name })} />
        </TableCell>
        <TableCell>
          <span className="flex min-w-0 items-center gap-2">
            <Link {...link} className="truncate text-body-medium text-text hover:text-text-accent hover:underline pointer-coarse:-my-3 pointer-coarse:py-3">
              {w.name}
            </Link>
            <Link {...link} target="_blank" aria-label={t('automation.list.openNamedNewTab', { name: w.name })} className="tap-area inline-flex shrink-0 rounded-xs text-text-muted hover:text-text pointer-coarse:relative pointer-coarse:ms-2">
              <Icon icon={ExternalLink} size="xs" />
            </Link>
            {showPath && w.folderPath.length ? (
              <span className="flex min-w-0 items-center gap-1 text-small text-text-muted">
                <Icon icon={FolderIcon} size="xs" className="shrink-0" />
                <span className="truncate">{w.folderPath.join(' / ')}</span>
              </span>
            ) : null}
          </span>
        </TableCell>
        <TableCell>
          <Badge tone={STATUS_TONE[w.status]}>{t(`automation.status.${w.status}` as MessageKey)}</Badge>
        </TableCell>
        <TableCell className="text-end">
          <Mono>{format.number(w.counts.active + w.counts.finished)}</Mono>
        </TableCell>
        <TableCell className="text-end">
          <Mono>{format.number(w.counts.active)}</Mono>
        </TableCell>
        <TableCell>
          <span className="flex flex-col py-1.5">
            <Mono className="text-mono-meta text-text-secondary">{format.dateTime(new Date(w.updatedAt))}</Mono>
            {w.updatedBy ? <span className="truncate text-caption text-text-muted"><ByWhom principal={w.updatedBy} /></span> : null}
          </span>
        </TableCell>
        <TableCell>
          <Mono className="text-mono-meta text-text-secondary">{format.date(new Date(w.createdAt))}</Mono>
        </TableCell>
        <TableCell className="text-center">
          <Button variant="ghost" size="icon-sm" aria-expanded={opened} aria-label={t('automation.list.statsFor', { name: w.name })} onClick={onOpen} data-testid="workflow-stats-toggle">
            <Icon icon={opened ? ChevronDown : ChevronRight} size="sm" className={cn(!opened && 'rtl:-scale-x-100')} />
          </Button>
        </TableCell>
        <TableCell>{menu}</TableCell>
      </TableRow>
      {opened ? (
        <TableRow className="hover:bg-surface">
          <TableCell colSpan={9} className={cn('h-auto max-w-none bg-surface-subtle ps-19', CURRENT_MARK)}>
            <StatsStrip workflow={w} kinds={kinds} />
          </TableCell>
        </TableRow>
      ) : null}
    </>
  );
}
