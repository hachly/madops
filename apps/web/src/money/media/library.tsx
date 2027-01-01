// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Button,
  cn,
  EmptyState,
  Icon,
  Input,
  Menu,
  MenuContent,
  MenuItem,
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
  Tooltip,
  TooltipProvider,
} from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import {
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Download,
  EllipsisVertical,
  FileUp,
  Folder,
  FolderInput,
  FolderPlus,
  FolderUp,
  Images,
  LayoutGrid,
  List,
  RotateCcw,
  Search,
  SearchX,
  Sparkles,
  Trash2,
  Upload,
  X,
} from 'lucide-react';
import { useEffect, useId, useRef, useState, type CSSProperties, type DragEvent, type ReactNode } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import type { PickedMedia } from '../../shared/media.ts';
import { mayShow, useMay } from '../../shared/may.tsx';
import { useToast } from '../../shell/toasts.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { errorOf, useAct } from '../common.tsx';
import { ConfirmDialog } from '../payments/list-parts.tsx';
import { AiImageDialog } from './ai-image.tsx';
import { MoveDialog, NameDialog, type Naming } from './dialogs.tsx';
import { FileDetails } from './file-details.tsx';
import { downloadFile, FileMenu, FileMeta, FileTable, FileTile, FolderChip, GRID, KIND_ICONS, type FileActions, type Pointer } from './parts.tsx';
import { accepts, MEDIA_KINDS, MEDIA_READS, SORTS, sortFiles, sortFolders, type MediaFile, type MediaFolder, type MediaKind, type SortKey } from './types.ts';
import { useUpload } from './upload.ts';
import { useWholeList } from '../../shared/pages.tsx';

export function useSize(): (bytes: number) => string {
  const { prefs } = useApp();
  return (bytes) => {
    const [unit, by] = bytes >= 1_000_000_000 ? ['gigabyte', 1e9] : bytes >= 1_000_000 ? ['megabyte', 1e6] : bytes >= 1_000 ? ['kilobyte', 1e3] : ['byte', 1];
    return new Intl.NumberFormat(prefs.locale, { style: 'unit', unit, unitDisplay: unit === 'byte' ? 'long' : 'short', maximumFractionDigits: 1 }).format(bytes / by);
  };
}

export function MediaScreen() {
  const { subAccountId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId) return <ModulePage module="sites" />;
  return (
    <div className="flex min-h-full flex-col" data-testid="media-page">
      <MediaBrowser key={subAccountId} />
    </div>
  );
}

export interface MediaBrowserProps {
  onPick?: (files: PickedMedia[]) => void;
  accept?: string;
  multiple?: boolean;
}

const PAGE = 60;
const MOST_PAGES = 10;

type View = 'grid' | 'list';

function useKept<T extends string>(key: string, initial: T, allowed: readonly T[]): [T, (value: T) => void] {
  const [value, setValue] = useState<T>(() => {
    try {
      const saved = window.localStorage.getItem(key);
      return allowed.find((a) => a === saved) ?? initial;
    } catch {
      return initial;
    }
  });
  return [
    value,
    (next) => {
      setValue(next);
      try {
        window.localStorage.setItem(key, next);
      } catch {
      }
    },
  ];
}

function useSettled(text: string, ms = 250): string {
  const [settled, setSettled] = useState(text);
  useEffect(() => {
    const timer = setTimeout(() => setSettled(text), text === '' ? 0 : ms);
    return () => clearTimeout(timer);
  }, [text, ms]);
  return settled;
}

function useRestOfFolder(input: { folderId?: string | null; trash?: boolean } | null, first: { cursor: string | null } | undefined) {
  const api = useApi();
  const [rest, setRest] = useState<{ of: unknown; files: MediaFile[]; capped: boolean } | null>(null);
  const folderId = input?.folderId ?? null;
  const trash = input?.trash === true;
  useEffect(() => {
    const cursor = first?.cursor ?? null;
    if (!input || !cursor) return;
    let live = true;
    void (async () => {
      const files: MediaFile[] = [];
      let next: string | null = cursor;
      for (let page = 1; next && page < MOST_PAGES; page++) {
        const data: { files: MediaFile[]; cursor: string | null } = await api.call('media.files.list', { limit: 200, cursor: next, ...(trash ? { trash: true } : { folderId }) });
        for (const f of data.files) files.push(f);
        next = data.cursor;
      }
      if (live) setRest({ of: first, files, capped: next !== null });
    })().catch(() => undefined);
    return () => {
      live = false;
    };
  }, [api, first, folderId, trash]);
  return first?.cursor && rest?.of === first ? rest : null;
}

export function MediaBrowser({ onPick, accept, multiple = false }: MediaBrowserProps) {
  const { t, format } = useApp();
  const api = useApi();
  const act = useAct();
  const toast = useToast();
  const size = useSize();
  const picking = onPick !== undefined;
  const foldersId = useId();
  const fileInput = useRef<HTMLInputElement>(null);
  const folderInput = useRef<HTMLInputElement>(null);
  const [path, setPath] = useState<MediaFolder[]>([]);
  const [trash, setTrash] = useState(false);
  const [typed, setTyped] = useState('');
  const query = useSettled(typed.trim());
  const [sort, setSort] = useState<SortKey>('newest');
  const [kind, setKind] = useState<MediaKind | 'all'>('all');
  const [view, setView] = useKept<View>('madops.media.view', 'grid', ['grid', 'list']);
  const [foldersShown, setFoldersShown] = useKept('madops.media.folders', 'open', ['open', 'folded'] as const);
  const [page, setPage] = useState(0);
  const [selected, setSelected] = useState<string[]>([]);
  const anchor = useRef<number | null>(null);
  const [naming, setNaming] = useState<Naming>(null);
  const [moving, setMoving] = useState<string[] | null>(null);
  const [open, setOpen] = useState<{ id: string; edit: boolean } | null>(null);
  const [making, setMaking] = useState(false);
  const [inUse, setInUse] = useState<{ places: string[]; go: () => void } | null>(null);
  const [dragging, setDragging] = useState(0);
  const folder = path.at(-1) ?? null;
  const searching = query !== '' && !trash;
  const { may, probe } = useMay(['ai.media.generate']);

  const listInput = searching ? null : trash ? { limit: 200, trash: true } : { limit: 200, folderId: folder?.id ?? null };
  const listed = useToolQuery('media.files.list', listInput);
  const rest = useRestOfFolder(listInput, listed.data);
  const found = useWholeList('media.files.search', 'files', searching ? { query, ...(kind === 'all' ? {} : { kind }) } : null);
  const source = searching ? found : listed;
  const loaded: MediaFile[] | undefined = searching ? found.data?.files : listed.data ? [...listed.data.files, ...(rest?.files ?? [])] : undefined;
  const files = sortFiles((loaded ?? []).filter((f) => (kind === 'all' || f.kind === kind) && (!picking || accepts(accept, f))), sort);
  const folders = searching || trash ? [] : sortFolders(listed.data?.folders ?? [], sort);
  const pages = Math.max(1, Math.ceil(files.length / PAGE));
  const at = Math.min(page, pages - 1);
  const shown = files.slice(at * PAGE, (at + 1) * PAGE);
  const chosen = new Set(selected);
  const selectedFiles = files.filter((f) => chosen.has(f.id));

  const go = (change: () => void) => {
    change();
    setPage(0);
    setSelected([]);
    anchor.current = null;
  };
  const openFolder = (f: MediaFolder) => go(() => setPath([...path, f]));
  const openTrash = (on: boolean) => go(() => (setTrash(on), setPath([]), setTyped('')));

  const { progress, problems, clearProblems, upload } = useUpload({
    accept,
    folderId: folder?.id ?? null,
    onUploaded: (made) => {
      toast({ message: t('money.media.uploaded', { count: made.length }) });
      if (picking) setSelected(multiple ? [...selected, ...made.map((m) => m.id)] : made.slice(0, 1).map((m) => m.id));
    },
  });

  const toggle = (id: string, index: number, range: boolean) => {
    if (picking && !multiple) setSelected(chosen.has(id) ? [] : [id]);
    else if (range && anchor.current !== null) {
      const from = Math.min(anchor.current, index);
      const to = Math.max(anchor.current, index);
      setSelected([...new Set([...selected, ...shown.slice(from, to + 1).map((f) => f.id)])]);
    } else setSelected(chosen.has(id) ? selected.filter((x) => x !== id) : [...selected, id]);
    anchor.current = index;
  };
  const activate = (f: MediaFile, index: number, pointer: Pointer) => {
    if (picking || trash || selected.length > 0 || pointer.shiftKey || pointer.metaKey || pointer.ctrlKey) toggle(f.id, index, pointer.shiftKey);
    else setOpen({ id: f.id, edit: false });
  };

  const askFirst = (go: () => void) => (error: ToolCallError) => {
    const places = (error.body.fields ?? []).filter((f) => f.path === 'evenIfUsed').map((f) => f.message);
    if (places.length > 0) setInUse({ places, go });
    return places.length > 0;
  };
  const remove = (ids: string[], evenIfUsed = false) =>
    void act({ tool: 'media.files.delete', input: { ids, evenIfUsed }, done: () => t('money.media.deleted', { count: ids.length }), refresh: MEDIA_READS, onError: askFirst(() => remove(ids, true)) }).then((gone) => (gone ? setSelected([]) : undefined));
  const restore = (ids: string[]) => {
    void act({ tool: 'media.files.restore', input: { ids }, done: () => t('money.media.restored', { count: ids.length }), refresh: MEDIA_READS });
    setSelected([]);
  };
  const removeFolder = (f: MediaFolder, evenIfUsed = false) =>
    void act({ tool: 'media.folders.delete', input: { id: f.id, evenIfUsed }, done: () => t('money.media.folderDeleted', { name: f.name }), refresh: MEDIA_READS, onError: askFirst(() => removeFolder(f, true)) });
  const emptyTrash = () => void act({ tool: 'media.trash.empty', input: {}, done: (r) => t('money.media.purged', { count: r.purged }), refresh: MEDIA_READS, undoable: false });
  const download = (list: MediaFile[]) =>
    void (async () => {
      for (const f of list) await downloadFile(f.publicUrl, f.name).catch(() => toast({ message: t('money.media.downloadFailed', { name: f.name }), tone: 'danger' }));
    })();
  const actions: FileActions = {
    open: (f, edit = false) => setOpen({ id: f.id, edit }),
    download,
    copyLink: (f) =>
      void navigator.clipboard.writeText(f.publicUrl).then(
        () => toast({ message: t('money.media.copied') }),
        () => toast({ message: t('money.media.copyFailed'), tone: 'danger' }),
      ),
    move: (ids) => setMoving(ids),
    rename: (f) => setNaming({ kind: 'rename', file: f }),
    remove,
    restore,
  };

  const pickedOf = (list: MediaFile[]): PickedMedia[] => list.map((f) => ({ id: f.id, name: f.name, contentType: f.contentType, url: f.publicUrl, sizeBytes: f.size }));
  const pick = () => onPick?.(pickedOf(selectedFiles));

  const draggingFiles = (e: DragEvent) => !trash && e.dataTransfer.types.includes('Files');
  const drop = {
    onDragEnter: (e: DragEvent) => (draggingFiles(e) ? (e.preventDefault(), setDragging((n) => n + 1)) : undefined),
    onDragOver: (e: DragEvent) => (draggingFiles(e) ? e.preventDefault() : undefined),
    onDragLeave: (e: DragEvent) => (draggingFiles(e) ? setDragging((n) => Math.max(0, n - 1)) : undefined),
    onDrop: (e: DragEvent) => {
      if (!draggingFiles(e)) return;
      e.preventDefault();
      setDragging(0);
      const list = Array.from(e.dataTransfer.files);
      if (list.length && !progress) upload(multiple || !picking ? list : list.slice(0, 1));
    },
  };

  const uploadMenu = (
    <Menu modal={false}>
      <MenuTrigger asChild>
        <Button variant="primary" disabled={progress !== null} data-testid="media-upload">
          <Icon icon={Upload} size="sm" />
          {t('money.media.uploadMenu')}
          <Icon icon={ChevronDown} size="sm" />
        </Button>
      </MenuTrigger>
      <MenuContent className="min-w-48">
        <MenuItem onSelect={() => fileInput.current?.click()} data-testid="media-upload-files">
          <Icon icon={FileUp} size="sm" className="text-text-muted" />
          {t('money.media.uploadFiles')}
        </MenuItem>
        {picking ? null : (
          <MenuItem onSelect={() => folderInput.current?.click()} data-testid="media-upload-folder">
            <Icon icon={FolderUp} size="sm" className="text-text-muted" />
            {t('money.media.uploadFolder')}
          </MenuItem>
        )}
      </MenuContent>
    </Menu>
  );
  const newFolder = (
    <Tooltip label={t('money.media.newFolder')}>
      <Button size="icon" aria-label={t('money.media.newFolder')} onClick={() => setNaming({ kind: 'folder' })} data-testid="media-new-folder">
        <Icon icon={FolderPlus} size="sm" />
      </Button>
    </Tooltip>
  );
  const pageActions = trash ? (
    <Button variant="danger" disabled={files.length === 0} onClick={emptyTrash} data-testid="media-empty-trash">
      <Icon icon={Trash2} size="sm" />
      {t('money.media.emptyTrash')}
    </Button>
  ) : (
    <>
      {may !== undefined && mayShow(may, 'ai.media.generate') ? (
        <Tooltip label={t('money.media.ai.open')}>
          <Button size="icon" aria-label={t('money.media.ai.open')} onClick={() => setMaking(true)} data-testid="media-ai">
            <Icon icon={Sparkles} size="sm" />
          </Button>
        </Tooltip>
      ) : null}
      {newFolder}
      {uploadMenu}
      <Menu modal={false}>
        <MenuTrigger asChild>
          <Button size="icon" aria-label={t('money.media.more')} data-testid="media-more">
            <Icon icon={EllipsisVertical} size="sm" />
          </Button>
        </MenuTrigger>
        <MenuContent className="min-w-48">
          <MenuItem onSelect={() => openTrash(true)} data-testid="media-trash-toggle">
            <Icon icon={Trash2} size="sm" className="text-text-muted" />
            {t('money.media.trash')}
          </MenuItem>
        </MenuContent>
      </Menu>
    </>
  );

  const selection =
    selected.length && !picking ? (
      <div className="flex flex-wrap items-center gap-1" role="toolbar" aria-label={t('money.media.selection')} data-testid="media-selection">
        <Button size="sm" onClick={() => setSelected([])} aria-label={t('money.media.clearSelection', { count: selected.length })}>
          <Icon icon={X} size="sm" />
          <span className="font-mono text-mono">{t('money.media.selectedN', { count: format.number(selected.length) })}</span>
        </Button>
        {selected.length < files.length ? (
          <Button size="sm" variant="ghost" onClick={() => setSelected(files.map((f) => f.id))}>
            {t('money.media.selectAll', { count: format.number(files.length) })}
          </Button>
        ) : null}
        <span className="mx-1 h-5 w-px bg-border" aria-hidden />
        {trash ? (
          <Button size="sm" variant="ghost" onClick={() => restore(selected)} data-testid="media-restore-selected">
            <Icon icon={RotateCcw} size="sm" />
            {t('money.media.restoreN', { count: format.number(selected.length) })}
          </Button>
        ) : (
          <>
            <Button size="sm" variant="ghost" onClick={() => download(selectedFiles)} data-testid="media-download-selected">
              <Icon icon={Download} size="sm" />
              {t('money.media.download')}
            </Button>
            <Button size="sm" variant="ghost" onClick={() => setMoving(selected)} data-testid="media-move-selected">
              <Icon icon={FolderInput} size="sm" />
              {t('money.media.move')}
            </Button>
            <Button size="sm" variant="ghost" className="text-danger hover:bg-danger-soft hover:text-danger" onClick={() => remove(selected)} data-testid="media-delete-selected">
              <Icon icon={Trash2} size="sm" />
              {t('money.media.delete')}
            </Button>
          </>
        )}
      </div>
    ) : null;

  const crumbs =
    path.length || trash ? (
      <nav className="-ms-1 flex min-w-0 flex-wrap items-center gap-1 text-body" aria-label={t('money.media.path')} data-testid="media-path">
        <button type="button" className="rounded-sm px-1 text-text-secondary hover:text-text" onClick={() => go(() => (setPath([]), setTrash(false)))}>
          {t('money.media.all')}
        </button>
        {(trash ? [{ id: 'trash', name: t('money.media.trash') }] : path).map((p, i, all) => (
          <span key={p.id} className="flex min-w-0 items-center gap-1">
            <Icon icon={ChevronRight} size="xs" className="text-text-muted rtl:-scale-x-100" />
            {i === all.length - 1 ? (
              <span className="truncate px-1 text-body-medium text-text" aria-current="page">
                {p.name}
              </span>
            ) : (
              <button type="button" className="truncate rounded-sm px-1 text-text-secondary hover:text-text" onClick={() => go(() => setPath(path.slice(0, i + 1)))}>
                {p.name}
              </button>
            )}
          </span>
        ))}
      </nav>
    ) : null;

  const sectionLabel = 'flex items-center gap-1.5 text-body-medium text-text-secondary';
  const foldersRow = !searching && !trash;
  const busyLoading = source.data === undefined && !source.error;
  const showEmpty = source.data !== undefined && files.length === 0 && (folders.length === 0 || kind !== 'all');

  const emptyState = (() => {
    if (trash) return { icon: Trash2, title: t('money.media.trashEmpty') };
    if (searching) return { icon: SearchX, title: t('money.media.noMatch') };
    if (kind !== 'all' && (loaded?.length ?? 0) > 0) return { icon: KIND_ICONS[kind], title: t('money.media.noKind') };
    if (folder) return { icon: Folder, title: t('money.media.folderEmpty') };
    return { icon: Images, title: t('money.media.empty') };
  })();

  return (
    <TooltipProvider delayDuration={400}>
      {probe}
      {picking ? null : <PageHeader title={t('money.media.title')} actions={pageActions} />}
      <div
        className={cn('relative flex flex-col gap-4 @container', picking ? '' : 'mx-4 mb-6 md:mx-6')}
        data-testid="media-browser"
        onKeyDown={(e) => (e.key === 'Escape' && selected.length && !picking && e.target instanceof Node && e.currentTarget.contains(e.target) ? setSelected([]) : undefined)}
        {...drop}
      >
        <div className="flex flex-wrap items-center gap-2" role="toolbar" aria-label={t('money.media.toolbar')}>
          {trash ? (
            <div className="min-w-0 flex-1">{crumbs}</div>
          ) : (
            <form role="search" className="relative min-w-56 flex-1" onSubmit={(e) => e.preventDefault()}>
              <Icon icon={Search} size="sm" className="pointer-events-none absolute start-3 top-1/2 -translate-y-1/2 text-text-muted" />
              <Input
                className="ps-9"
                type="search"
                aria-label={t('money.media.search')}
                placeholder={t('money.media.search')}
                value={typed}
                onChange={(e) => {
                  setTyped(e.target.value);
                  setPage(0);
                  setSelected([]);
                }}
                data-testid="media-search"
              />
            </form>
          )}
          <Select value={sort} onValueChange={(value) => go(() => setSort(SORTS.find((s) => s === value) ?? 'newest'))}>
            <SelectTrigger className="w-52" aria-label={t('money.media.sort')} data-testid="media-sort">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {SORTS.map((s) => (
                <SelectItem key={s} value={s}>
                  {t(`money.media.sort.${s}`)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Select value={kind} onValueChange={(value) => go(() => setKind(MEDIA_KINDS.find((k) => k === value) ?? 'all'))}>
            <SelectTrigger className="w-40" aria-label={t('money.media.kind')} data-testid="media-kind">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="all">{t('money.media.kind.all')}</SelectItem>
              {MEDIA_KINDS.map((k) => (
                <SelectItem key={k} value={k}>
                  <span className="flex items-center gap-2">
                    <Icon icon={KIND_ICONS[k]} size="sm" className="text-text-muted" />
                    {t(`money.media.kind.${k}`)}
                  </span>
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <div className="flex overflow-hidden rounded-sm border border-border-strong shadow-xs" role="group" aria-label={t('money.media.view')}>
            {(['grid', 'list'] as const).map((v) => (
              <Tooltip key={v} label={t(`money.media.view.${v}`)}>
                <button
                  type="button"
                  aria-label={t(`money.media.view.${v}`)}
                  aria-pressed={view === v}
                  onClick={() => setView(v)}
                  className={cn('flex size-control items-center justify-center transition-colors first:border-e first:border-border-strong', view === v ? 'bg-chip text-text' : 'bg-surface text-text-muted hover:bg-hover hover:text-text')}
                  data-testid={`media-view-${v}`}
                >
                  <Icon icon={v === 'grid' ? LayoutGrid : List} size="sm" />
                </button>
              </Tooltip>
            ))}
          </div>
          {picking ? (
            <>
              {newFolder}
              {uploadMenu}
            </>
          ) : null}
        </div>

        {trash ? null : crumbs}
        {searching ? (
          <div className="flex items-center gap-2 text-body" data-testid="media-results">
            <span className="text-text-secondary">{t('money.media.results')}</span>
            <Button size="sm" variant="ghost" onClick={() => go(() => setTyped(''))}>
              {t('money.media.clearSearch')}
            </Button>
          </div>
        ) : null}

        {progress ? (
          <div className="flex flex-col gap-2 rounded-md border border-border bg-surface-subtle px-3 py-2" role="status" data-testid="media-uploading">
            <span className="truncate text-body text-text">{t('money.media.uploadingN', { n: format.number(progress.done + 1), count: format.number(progress.total), name: progress.name })}</span>
            <span className="h-1 overflow-hidden rounded-full bg-border">
              <span className="block h-full w-(--done) rounded-full bg-accent transition-all" style={{ '--done': `${Math.round((progress.done / progress.total) * 100)}%` } as CSSProperties} />
            </span>
          </div>
        ) : null}
        {problems.length ? (
          <Notice
            tone="danger"
            title={t('money.media.uploadProblem')}
            description={problems.map((p) => (
              <span key={p} className="block">
                {p}
              </span>
            ))}
            action={
              <Button size="sm" onClick={clearProblems}>
                {t('money.media.dismiss')}
              </Button>
            }
          />
        ) : null}
        {source.error ? (
          <Notice
            tone="danger"
            title={t('money.readError')}
            description={errorOf(source.error).message}
            action={
              <Button size="sm" onClick={() => void source.refresh()}>
                {t('records.retry')}
              </Button>
            }
          />
        ) : null}
        {rest?.capped ? <p className="text-small text-text-muted">{t('money.media.capped', { count: format.number(files.length) })}</p> : null}

        {foldersRow ? (
          <section className="flex flex-col gap-3" aria-label={t('money.media.folders')}>
            <div className="flex min-h-8 flex-wrap items-center gap-3">
              <button type="button" className={cn(sectionLabel, 'tap-area rounded-sm hover:text-text pointer-coarse:relative')} aria-expanded={foldersShown === 'open'} aria-controls={foldersShown === 'open' ? foldersId : undefined} onClick={() => setFoldersShown(foldersShown === 'open' ? 'folded' : 'open')} data-testid="media-folders-toggle">
                {t('money.media.folders')}
                <Mono className="text-text-muted">{listed.data ? format.number(folders.length) : ''}</Mono>
                <Icon icon={ChevronRight} size="sm" className={cn('text-text-muted transition-transform rtl:-scale-x-100', foldersShown === 'open' && 'rotate-90 rtl:-rotate-90')} />
              </button>
              <span className="ms-auto">{selection}</span>
            </div>
            {foldersShown === 'open' && listed.data ? (
              <ul id={foldersId} className={GRID}>
                {folders.map((f) => (
                  <FolderChip
                    key={f.id}
                    folder={f}
                    onOpen={() => openFolder(f)}
                    menu={
                      picking ? null : (
                        <Menu modal={false}>
                          <MenuTrigger asChild>
                            <Button size="icon-sm" variant="ghost" aria-label={t('money.media.folderMenu', { name: f.name })}>
                              <Icon icon={EllipsisVertical} size="sm" />
                            </Button>
                          </MenuTrigger>
                          <MenuContent className="min-w-48">
                            <MenuItem onSelect={() => removeFolder(f)} className="text-danger">
                              <Icon icon={Trash2} size="sm" />
                              {t('money.media.deleteFolder')}
                            </MenuItem>
                          </MenuContent>
                        </Menu>
                      )
                    }
                  />
                ))}
                {folders.length === 0 ? (
                  <li>
                    <button type="button" className="flex h-control-lg w-full items-center gap-2 rounded-md border border-dashed border-border-strong px-3 text-body text-text-muted transition-colors hover:border-border-control hover:text-text" onClick={() => setNaming({ kind: 'folder' })}>
                      <Icon icon={FolderPlus} size="sm" />
                      {t('money.media.newFolder')}
                    </button>
                  </li>
                ) : null}
              </ul>
            ) : null}
          </section>
        ) : null}

        <section className="flex flex-col gap-3" aria-label={t('money.media.files')}>
          <div className="flex min-h-8 flex-wrap items-center gap-3">
            <h2 className={sectionLabel}>
              {t('money.media.files')}
              <Mono className="text-text-muted">{source.data ? format.number(files.length) : ''}</Mono>
            </h2>
            {foldersRow ? null : <span className="ms-auto">{selection}</span>}
          </div>
          {busyLoading ? (
            <ul className={GRID} aria-busy="true">
              {Array.from({ length: 10 }, (_, i) => (
                <li key={i} className="flex flex-col gap-2">
                  <Skeleton className="aspect-square w-full rounded-md" />
                  <Skeleton className="h-4 w-3/4" />
                </li>
              ))}
            </ul>
          ) : null}
          {showEmpty ? (
            <EmptyState
              icon={emptyState.icon}
              title={emptyState.title}
              size={picking ? 'card' : 'page'}
              action={
                kind !== 'all' ? (
                  <Button onClick={() => go(() => setKind('all'))}>{t('money.media.kind.showAll')}</Button>
                ) : !trash && !searching ? (
                  <Button variant="primary" onClick={() => fileInput.current?.click()}>
                    <Icon icon={Upload} size="sm" />
                    {t('money.media.uploadFiles')}
                  </Button>
                ) : undefined
              }
              data-testid="media-empty"
            />
          ) : null}
          {shown.length && view === 'grid' ? (
            <ul className={GRID} data-testid="media-grid">
              {shown.map((f, index) => (
                <FileTile
                  key={f.id}
                  file={f}
                  chosen={chosen.has(f.id)}
                  selecting={selected.length > 0}
                  picking={picking}
                  label={picking || trash ? t('money.media.choose', { name: f.name }) : t('money.media.openFile', { name: f.name })}
                  meta={<FileMeta file={f} size={size} />}
                  onActivate={(pointer) => activate(f, index, pointer)}
                  {...(picking && !multiple ? { onDoubleActivate: () => onPick?.(pickedOf([f])) } : {})}
                  onToggle={(pointer) => toggle(f.id, index, pointer.shiftKey)}
                  menu={picking ? null : <FileMenu file={f} actions={actions} />}
                />
              ))}
            </ul>
          ) : null}
          {shown.length && view === 'list' ? (
            <FileTable
              files={shown}
              selected={chosen}
              picking={picking}
              trash={trash}
              sort={sort}
              onSort={(s) => go(() => setSort(s))}
              onToggleAll={(all) => setSelected(all ? [...new Set([...selected, ...shown.map((f) => f.id)])] : selected.filter((id) => !shown.some((f) => f.id === id)))}
              onToggle={(f, index, pointer) => toggle(f.id, index, pointer.shiftKey)}
              onActivate={activate}
              labelOf={(f) => (picking || trash ? t('money.media.choose', { name: f.name }) : t('money.media.openFile', { name: f.name }))}
              menuOf={(f) => <FileMenu file={f} actions={actions} trigger="ghost" />}
              size={size}
            />
          ) : null}
          {pages > 1 ? (
            <nav className="flex items-center justify-end gap-2" aria-label={t('money.media.pages')}>
              <Mono className="text-text-muted" data-testid="media-range">
                {t('money.media.range', { from: format.number(at * PAGE + 1), to: format.number(at * PAGE + shown.length), count: format.number(files.length) })}
              </Mono>
              <Button variant="ghost" size="icon-sm" aria-label={t('money.media.previous')} disabled={at === 0} onClick={() => setPage(at - 1)}>
                <Icon icon={ChevronLeft} size="sm" strong className="rtl:-scale-x-100" />
              </Button>
              <Button variant="ghost" size="icon-sm" aria-label={t('money.media.next')} disabled={at >= pages - 1} onClick={() => setPage(at + 1)}>
                <Icon icon={ChevronRight} size="sm" strong className="rtl:-scale-x-100" />
              </Button>
            </nav>
          ) : null}
        </section>

        {dragging > 0 ? (
          <div className="pointer-events-none absolute inset-0 z-20 flex items-center justify-center rounded-lg border-2 border-dashed border-accent bg-accent-soft/90" aria-hidden>
            <span className="flex items-center gap-2 text-heading text-text-accent">
              <Icon icon={Upload} size="md" />
              {t('money.media.dropHere', { folder: folder?.name ?? t('money.media.all') })}
            </span>
          </div>
        ) : null}
      </div>

      {picking ? <PickFooter count={selectedFiles.length} onPick={pick} /> : null}

      <input ref={fileInput} type="file" multiple={multiple || !picking} {...(accept ? { accept } : {})} tabIndex={-1} aria-hidden className="sr-only" onChange={(e) => (upload(Array.from(e.target.files ?? [])), (e.target.value = ''))} data-testid="media-file-input" />
      {picking ? null : (
        <input
          ref={(node) => {
            folderInput.current = node;
            if (node) node.webkitdirectory = true;
          }}
          type="file"
          multiple
          tabIndex={-1}
          aria-hidden
          className="sr-only"
          onChange={(e) => (upload(Array.from(e.target.files ?? []), true), (e.target.value = ''))}
          data-testid="media-folder-input"
        />
      )}

      <NameDialog
        state={naming}
        onClose={() => setNaming(null)}
        onSubmit={async (name) => {
          try {
            if (naming?.kind === 'rename') await api.change('media.files.rename', { id: naming.file.id, name });
            else await api.change('media.folders.create', { name, ...(folder ? { parentId: folder.id } : {}) });
            api.cache.invalidate(...MEDIA_READS);
            return null;
          } catch (caught) {
            return errorOf(caught);
          }
        }}
      />
      <MoveDialog ids={moving} from={path} onClose={() => setMoving(null)} onMoved={() => setSelected([])} />
      <ConfirmDialog
        open={inUse !== null}
        title={t('money.media.inUse')}
        description={t('money.media.inUseWhere')}
        confirm={t('money.media.moveToTrash')}
        keep={t('records.cancel')}
        onConfirm={() => (inUse?.go(), setInUse(null))}
        onClose={() => setInUse(null)}
        testId="media-in-use"
      >
        <ul className="flex max-h-60 flex-col gap-1 overflow-y-auto text-body text-text">
          {(inUse?.places ?? []).map((place) => (
            <li key={place} className="break-words">
              {place}
            </li>
          ))}
        </ul>
      </ConfirmDialog>
      {making ? <AiImageDialog open folder={folder} onClose={() => setMaking(false)} /> : null}
      {open ? (
        <FileDetails
          id={open.id}
          editing={open.edit}
          onClose={() => setOpen(null)}
          onRename={(file) => setNaming({ kind: 'rename', file })}
          onMove={(file) => setMoving([file.id])}
          onDelete={(file) => (remove([file.id]), setOpen(null))}
        />
      ) : null}
    </TooltipProvider>
  );
}

function PickFooter({ count, onPick }: { count: number; onPick: () => void }): ReactNode {
  const { t, format } = useApp();
  return (
    <div className="sticky -bottom-6 z-10 -mx-6 -mb-6 flex items-center justify-end gap-2 border-t border-border bg-surface px-6 py-4 max-sm:-bottom-4 max-sm:-mx-4 max-sm:-mb-4 max-sm:px-4">
      <span className="me-auto font-mono text-mono text-text-muted">{t('money.media.chosen', { count: format.number(count) })}</span>
      <Button size="lg" variant="primary" disabled={count === 0} onClick={onPick} data-testid="media-pick">
        {t('money.media.pick')}
      </Button>
    </div>
  );
}
