// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Avatar, Button, Icon, Input, Notice, Popover, PopoverContent, PopoverTrigger, Skeleton, Tabs, TabsContent, TabsList, TabsTrigger, Tag, cn } from '@mados/ui';
import { AppLink } from '../../account/parts.tsx';
import { CompanyAddress, ContactGeneral } from './contact-general.tsx';
import { ChevronDown, EyeOff, History, Plus, Search, X } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useApi, useNamedToolQuery, useToolQuery, type Query } from '../../api/api-context.tsx';
import { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { RecordAvatar } from '../../shared/contact-avatar.tsx';
import { TagAdder } from '../../shared/tag-picker.tsx';
import { IfMay, mayShow, useMay } from '../../shared/may.tsx';
import { PersonName, PersonPicker, usePeople } from '../../shared/people.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { kindWord, sharedTool } from '../kinds.ts';
import { PickedFile, uploadOf } from '../field-files.tsx';
import { conditionHolds } from '../new-fields.tsx';
import type { RecordKindConfig, RecordRow, TagRef } from '../types.ts';
import type { FieldRef } from '../values.tsx';
import { Editable } from './editable.tsx';
import { useChange } from './side-cards.tsx';
import { useUndo } from '../../shared/act.tsx';

interface Layout {
  folders: { id: string; hidden: boolean }[];
}

function updateInput(ref: FieldRef, value: unknown): Record<string, unknown> {
  if (ref.source === 'custom') return { fields: { [ref.field.key]: value } };
  const key = ref.field.key;
  if (value === null && key === 'email') return { emails: [] };
  if (value === null && key === 'phone') return { phones: [] };
  return { [key]: value };
}

function patched(row: RecordRow, ref: FieldRef, value: unknown): RecordRow {
  return ref.source === 'custom' ? { ...row, fields: { ...row.fields, [ref.field.key]: value } } : { ...row, [ref.field.key]: value };
}

export interface RecordEditing {
  kind: RecordKindConfig;
  recordId: string;
  record: Query<RecordRow>;
  row: RecordRow | undefined;
  errors: Record<string, string>;
  conflict: string | null;
  save: (ref: FieldRef, value: unknown) => Promise<void>;
  saveInput: (input: Record<string, unknown>, field: string) => Promise<boolean>;
  loadLatest: () => void;
  changed: (tags: TagRef[] | null) => void;
}

export function useRecordEditing(kind: RecordKindConfig, recordId: string): RecordEditing {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const undo = useUndo();
  const getKey = `${kind.tools.get} ${JSON.stringify({ id: recordId })}`;
  const record = useNamedToolQuery<RecordRow>(kind.tools.get, { id: recordId });
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [conflict, setConflict] = useState<string | null>(null);
  const row = record.data;

  const reread = async () => {
    await api.callNamed<RecordRow>(kind.tools.get, { id: recordId }).then(
      (fresh) => api.cache.set(getKey, fresh, { supersedeRead: true }),
      () => api.cache.invalidate(kind.tools.get),
    );
    api.cache.invalidate(kind.tools.list);
  };

  const saved_ = (entryId: string | null, message: string) => {
    toast({ message, ...(entryId === null ? {} : { actionLabel: t('records.undo'), onAction: () => void undo([entryId], reread, kind.tools.update) }) });
  };

  const saveInput = async (input: Record<string, unknown>, field: string): Promise<boolean> => {
    if (!row) return false;
    setConflict(null);
    try {
      const { data: saved, entryId } = await api.changeNamed<RecordRow>(kind.tools.update, { id: row.id, version: row.version, ...input });
      api.cache.set(getKey, { ...row, ...saved }, { supersedeRead: true });
      api.cache.invalidate(kind.tools.list);
      saved_(entryId, t('records.page.saved', { field }));
      return true;
    } catch (error) {
      if (error instanceof ToolCallError && error.fieldMessage('version')) {
        setConflict(error.fieldMessage('version') ?? error.message);
        api.cache.invalidate(kind.tools.get);
        return false;
      }
      toast({ message: (error as Error).message, tone: 'danger' });
      return false;
    }
  };

  const save = async (ref: FieldRef, value: unknown) => {
    if (!row) return;
    const path = ref.source === 'custom' ? `fields.${ref.field.key}` : ref.field.key;
    setErrors((current) => {
      const next = { ...current };
      delete next[path];
      return next;
    });
    setConflict(null);
    api.cache.set(getKey, patched(row, ref, value));
    try {
      let saved: RecordRow;
      let entryId: string | null;
      if (value instanceof File || value instanceof PickedFile) {
        const fieldId = ref.source === 'custom' ? ref.field.id : '';
        ({ entryId } =
          value instanceof File
            ? await api.change('records.files.upload', await uploadOf(row.id, value, { fieldId }))
            : await api.change('records.files.attach', { fileId: value.id, recordId: row.id, fieldId }));
        api.cache.invalidate('records.files.list');
        saved = await api.callNamed<RecordRow>(kind.tools.get, { id: row.id });
      } else ({ data: saved, entryId } = await api.changeNamed<RecordRow>(kind.tools.update, { id: row.id, version: row.version, ...updateInput(ref, value) }));
      api.cache.set(getKey, { ...row, ...saved }, { supersedeRead: true });
      api.cache.invalidate(kind.tools.list);
      saved_(entryId, t('records.page.saved', { field: ref.source === 'standard' ? t(ref.field.label) : ref.field.name }));
    } catch (error) {
      api.cache.set(getKey, row);
      if (error instanceof ToolCallError) {
        const version = error.fieldMessage('version');
        if (version) {
          setConflict(version);
          api.cache.invalidate(kind.tools.get);
          return;
        }
        setErrors((current) => ({ ...current, [path]: error.fieldMessage(path) ?? error.message }));
      } else {
        setErrors((current) => ({ ...current, [path]: String(error) }));
      }
    }
  };

  const loadLatest = () =>
    void api.callNamed<RecordRow>(kind.tools.get, { id: recordId }).then(
      (fresh) => {
        api.cache.set(getKey, fresh);
        setConflict(null);
      },
      (error: Error) => toast({ message: error.message, tone: 'danger' }),
    );

  const changed = (tags: TagRef[] | null) => {
    if (tags && row) api.cache.set(getKey, { ...row, tags });
    else api.cache.invalidate(kind.tools.get);
    api.cache.invalidate(kind.tools.list);
  };

  return { kind, recordId, record, row, errors, conflict, save, saveInput, loadLatest, changed };
}

function FieldItem({ label, htmlFor, error, testId, children }: { label: string; htmlFor: string; error: string | undefined; testId: string; children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-wrap items-center gap-x-2 px-3 py-0.5" data-testid={testId}>
      <label htmlFor={htmlFor} className="w-24 shrink-0 truncate text-small text-text-muted">
        {label}
      </label>
      <div className="-ms-2.75 min-w-0 flex-1">{children}</div>
      {error ? (
        <p role="alert" className="text-small text-danger">
          {error}
        </p>
      ) : null}
    </div>
  );
}

function Folder({ title, testId, open, onToggle, hide, children }: { title: string; testId: string; open: boolean; onToggle: () => void; hide?: ReactNode; children: ReactNode }) {
  return (
    <section className="overflow-hidden border-b border-border last:border-b-0" data-testid={testId}>
      <div className="flex h-control-lg items-center gap-1 pe-1">
        <button type="button" aria-expanded={open} onClick={onToggle} className="flex h-full min-w-0 flex-1 items-center gap-2 text-start text-small-medium text-text-secondary hover:text-text">
          <span className="min-w-0 flex-1 truncate">{title}</span>
          <Icon icon={ChevronDown} size="sm" className={cn('shrink-0 text-text-muted transition-transform', open ? 'rotate-180' : '')} />
        </button>
        {hide}
      </div>
      {open ? <div className="-mx-3 flex flex-col pb-2">{children}</div> : null}
    </section>
  );
}

const holdsValue = (value: unknown) => value !== null && value !== undefined && value !== '' && !(Array.isArray(value) && value.length === 0);

function AllFields({ editing, filledOnly = false }: { editing: RecordEditing; filledOnly?: boolean }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const { kind, row, errors, save } = editing;
  const fieldsQuery = useToolQuery('custom-fields.list', { kind: kind.kind });
  const layoutTools = kind.tools.layout;
  const { may, probe } = useMay([kind.tools.update, ...(layoutTools ? [layoutTools.set] : [])], { failedIsNone: true });
  const readOnly = !mayShow(may, kind.tools.update);
  const layout = useNamedToolQuery<Layout>(layoutTools?.get ?? '', layoutTools ? {} : null);
  const [query, setQuery] = useState('');
  const [folded, setFolded] = useState<ReadonlySet<string>>(new Set());
  const [showHidden, setShowHidden] = useState(false);
  const [showEmpty, setShowEmpty] = useState(false);

  const hideFolder = async (folderId: string, hidden: boolean) => {
    if (!layoutTools) return;
    const current = layout.data?.folders ?? [];
    const folders = current.some((f) => f.id === folderId) ? current.map((f) => (f.id === folderId ? { ...f, hidden } : f)) : [...current, { id: folderId, hidden }];
    try {
      const saved = await api.callNamed<Layout>(layoutTools.set, { folders });
      api.cache.set(`${layoutTools.get} ${JSON.stringify({})}`, saved);
    } catch (error) {
      toast({ message: (error as Error).message, tone: 'danger' });
    }
  };

  const customFields = fieldsQuery.data?.fields ?? [];
  const folders = [...(fieldsQuery.data?.folders ?? [])].sort((a, b) => {
    const order = layout.data?.folders.map((f) => f.id) ?? [];
    const ia = order.indexOf(a.id);
    const ib = order.indexOf(b.id);
    return (ia === -1 ? 1e6 + a.position : ia) - (ib === -1 ? 1e6 + b.position : ib);
  });
  const hiddenFolders = new Set(layout.data?.folders.filter((f) => f.hidden).map((f) => f.id) ?? []);
  const needle = query.trim().toLocaleLowerCase();
  const labelOf = (ref: FieldRef) => (ref.source === 'standard' ? t(ref.field.label) : ref.field.name);
  const onlyFilled = filledOnly && !showEmpty && needle === '';
  const filled = (refs: FieldRef[]) => (onlyFilled && row ? refs.filter((ref) => holdsValue(ref.source === 'custom' ? row.fields[ref.field.key] : row[ref.field.key])) : refs);
  const matching = (folderName: string, refs: FieldRef[]) => filled(needle === '' || folderName.toLocaleLowerCase().includes(needle) ? refs : refs.filter((ref) => labelOf(ref).toLocaleLowerCase().includes(needle)));
  const toggle = (id: string) =>
    setFolded((now) => {
      const next = new Set(now);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });

  const items = (refs: FieldRef[]) =>
    row
      ? refs.map((ref) => {
          const label = labelOf(ref);
          const path = ref.source === 'custom' ? `fields.${ref.field.key}` : ref.field.key;
          const id = `field-${ref.field.key}`;
          return (
            <FieldItem key={ref.field.key} label={label} htmlFor={id} error={errors[path]} testId={`field-${ref.field.key}`}>
              <Editable readOnly={readOnly} of={ref} row={row} id={id} label={label} invalid={Boolean(errors[path])} onSave={(value) => void save(ref, value)} />
            </FieldItem>
          );
        })
      : null;

  const standardName = kindWord(t, kind, 'one');
  const standard = matching(
    standardName,
    kind.standardFields.filter((f) => f.editable).map((field) => ({ source: 'standard', field })),
  );
  const shown = folders.flatMap((folder) => {
    if (hiddenFolders.has(folder.id) && !showHidden) return [];
    const inFolder = customFields.filter((f) => f.folderId === folder.id && (row ? conditionHolds(f, customFields, row.fields) : true));
    const refs = matching(
      folder.name,
      inFolder.map((field) => ({ source: 'custom' as const, field })),
    );
    return refs.length ? [{ folder, refs }] : [];
  });

  return (
    <div className="flex flex-col gap-2">
      {probe}
      <div className="relative">
        <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
        <Input type="search" className="ps-8" aria-label={t('records.page.searchFields')} placeholder={t('records.page.searchFields')} value={query} onChange={(e) => setQuery(e.target.value)} data-testid="fields-search" />
      </div>
      {!row ? <Skeleton className="h-24 w-full rounded-md" /> : null}
      {row && standard.length ? (
        <Folder title={standardName} testId="details-card" open={!folded.has('standard')} onToggle={() => toggle('standard')}>
          {items(standard)}
        </Folder>
      ) : null}
      {row && (kind.kind === 'contact' || kind.kind === 'company') && (needle === '' || t('records.contact.generalInfo').toLocaleLowerCase().includes(needle)) && (!onlyFilled || holdsValue(row['address']) || holdsValue(row['timeZone']) || holdsValue(row['emails']) || holdsValue(row['phones'])) ? (
        <Folder title={t('records.contact.generalInfo')} testId="folder-general-info" open={!folded.has('general')} onToggle={() => toggle('general')}>
          <div className="px-3 py-1.5">
            {kind.kind === 'company' ? <CompanyAddress readOnly={readOnly} row={row} onSave={editing.saveInput} /> : <ContactGeneral readOnly={readOnly} row={row} onSave={editing.saveInput} />}
          </div>
        </Folder>
      ) : null}
      {row
        ? shown.map(({ folder, refs }) => (
            <Folder
              key={folder.id}
              title={folder.name}
              testId={`folder-${folder.name}`}
              open={needle !== '' || !folded.has(folder.id)}
              onToggle={() => toggle(folder.id)}
              hide={
                layoutTools && mayShow(may, layoutTools.set) ? (
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label={hiddenFolders.has(folder.id) ? t('records.page.showFolder', { folder: folder.name }) : t('records.page.hideFolder', { folder: folder.name })}
                    onClick={() => void hideFolder(folder.id, !hiddenFolders.has(folder.id))}
                  >
                    <Icon icon={EyeOff} size="sm" />
                  </Button>
                ) : undefined
              }
            >
              {items(refs)}
            </Folder>
          ))
        : null}
      {row && needle !== '' && standard.length === 0 && shown.length === 0 ? <p className="px-1 py-2 text-small text-text-muted">{t('records.page.noFieldsFound', { query: query.trim() })}</p> : null}
      {!readOnly && filledOnly && row && needle === '' ? (
        <Button variant="ghost" size="sm" className="w-fit text-text-muted pointer-coarse:h-control" onClick={() => setShowEmpty((v) => !v)} data-testid="fields-add">
          {showEmpty ? null : <Icon icon={Plus} size="sm" />}
          {showEmpty ? t('records.page.hideEmptyFields') : t('records.page.addField')}
        </Button>
      ) : null}
      {hiddenFolders.size ? (
        <Button variant="ghost" size="sm" className="w-fit" onClick={() => setShowHidden((v) => !v)}>
          {showHidden ? t('records.page.hideHiddenFolders') : t('records.page.showHiddenFolders', { count: format.number(hiddenFolders.size) })}
        </Button>
      ) : null}
    </div>
  );
}

function OwnerAndFollowers({ kind, row, owner, onChanged }: { kind: RecordKindConfig; row: RecordRow; owner: boolean; onChanged: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const change = useChange();
  const { byId } = usePeople(row.followerIds.length ? 'all' : 'none');
  const me = api.session.userId;
  const following = row.followerIds.includes(me);
  const ownerTool = sharedTool(kind, 'records.owner.set');
  const addTool = sharedTool(kind, 'records.followers.add');
  const removeTool = sharedTool(kind, 'records.followers.remove');
  const { may, probe } = useMay([ownerTool, addTool, removeTool], { failedIsNone: true });
  const canAdd = mayShow(may, addTool);
  const canRemove = mayShow(may, removeTool);
  const setOwner = (ownerId: string | null, name?: string) => {
    if (ownerId === row.ownerId) return;
    void change({
      tool: ownerTool,
      input: { recordId: row.id, ownerId },
      done: ownerId === null ? t('records.owner.cleared') : ownerId === me || name === undefined ? t('records.owner.assigned') : t('records.owner.assignedTo', { name }),
      after: onChanged,
    });
  };
  const followers = (tool: 'records.followers.add' | 'records.followers.remove', userIds: string[], done: string) => void change({ tool: sharedTool(kind, tool), input: { recordId: row.id, userIds }, done, after: onChanged });

  return (
    <div className="flex flex-wrap gap-3" data-testid="people-card">
      {probe}
      {owner ? (
        <div className="flex min-w-0 flex-1 basis-24 flex-col gap-1" data-testid="owner">
          <span className="text-small-medium text-text-secondary">{t('records.field.owner')}</span>
          {mayShow(may, ownerTool) ? (
            <PersonPicker
              label={t('records.field.owner')}
              placeholder={t('records.page.unassigned')}
              value={row.ownerId}
              onChange={setOwner}
              clearable
              className="h-control-sm w-full max-w-full pointer-coarse:h-control border-transparent bg-transparent px-2 text-control-sm shadow-none hover:bg-hover"
            />
          ) : (
            <span className="text-body text-text">{row.ownerId ? <PersonName userId={row.ownerId} /> : t('records.page.unassigned')}</span>
          )}
        </div>
      ) : null}
      <div className="flex max-w-full flex-col gap-1">
        <span className="text-small-medium text-text-secondary">{t('records.field.followers')}</span>
        {canAdd || canRemove ? (
          <Popover>
            <PopoverTrigger asChild>
              <button
                type="button"
                className="inline-flex h-control-sm max-w-full pointer-coarse:h-control items-center gap-1.5 rounded-sm px-2 text-control-sm whitespace-nowrap text-text hover:bg-hover"
                aria-label={t('records.followers.manage')}
                data-testid="followers"
              >
                {row.followerIds.length ? (
                  <span className="flex -space-x-1.5">
                    {row.followerIds.slice(0, 3).map((id) => (
                      <Avatar key={id} size={18} name={byId(id)?.name ?? '?'} className="ring-2 ring-surface" />
                    ))}
                  </span>
                ) : null}
                <span className="min-w-0 truncate text-start">
                  {row.followerIds.length === 0
                    ? t('records.followers.none')
                    : following && row.followerIds.length === 1
                      ? t('records.followers.you')
                      : following
                        ? t('records.followers.youAnd', { count: format.number(row.followerIds.length - 1) })
                        : t('records.followers.count', { count: format.number(row.followerIds.length) })}
                </span>
                <Icon icon={ChevronDown} size="sm" className="shrink-0 text-text-muted" />
              </button>
            </PopoverTrigger>
            <PopoverContent align="start" className="flex w-72 max-w-full flex-col gap-2" aria-label={t('records.field.followers')}>
              {row.followerIds.length ? (
                <ul className="flex flex-col">
                  {row.followerIds.map((id) => (
                    <li key={id} className="flex h-row items-center gap-2 rounded-sm px-1 hover:bg-hover">
                      <Avatar size={22} name={byId(id)?.name ?? '?'} />
                      <span className="min-w-0 flex-1 truncate text-body text-text">
                        <PersonName userId={id} />
                      </span>
                      {canRemove ? (
                        <Button variant="ghost" size="icon-sm" aria-label={t('records.followers.removeOne')} onClick={() => followers('records.followers.remove', [id], id === me ? t('records.followers.stopped') : t('records.followers.removed'))}>
                          <Icon icon={X} size="sm" />
                        </Button>
                      ) : null}
                    </li>
                  ))}
                </ul>
              ) : (
                <p className="text-small text-text-muted">{t('records.followers.none')}</p>
              )}
              {canAdd ? (
                <PersonPicker label={t('records.followers.add')} placeholder={t('records.followers.add')} value={null} exclude={row.followerIds} onChange={(id) => (id ? followers('records.followers.add', [id], id === me ? t('records.followers.started') : t('records.followers.added')) : undefined)} />
              ) : null}
              {(following ? canRemove : canAdd) ? (
                <Button
                  size="sm"
                  variant="ghost"
                  className="w-fit"
                  onClick={() => followers(following ? 'records.followers.remove' : 'records.followers.add', [me], following ? t('records.followers.stopped') : t('records.followers.started'))}
                >
                  {following ? t('records.followers.unfollow') : t('records.followers.follow')}
                </Button>
              ) : null}
            </PopoverContent>
          </Popover>
        ) : (
          <span className="flex flex-col text-body text-text" data-testid="followers">
            {row.followerIds.length ? row.followerIds.map((id) => <PersonName key={id} userId={id} />) : t('records.followers.none')}
          </span>
        )}
      </div>
    </div>
  );
}

function Tags({ kind, row, onChanged }: { kind: RecordKindConfig; row: RecordRow; onChanged: (tags: TagRef[] | null) => void }) {
  const { t } = useApp();
  const change = useChange();
  const [adding, setAdding] = useState(false);
  const addTool = sharedTool(kind, 'records.tags.add');
  const removeTool = sharedTool(kind, 'records.tags.remove');
  const { may, probe } = useMay([addTool, removeTool], { failedIsNone: true });
  const canAdd = mayShow(may, addTool);
  useToolQuery('tags.list', canAdd ? {} : null);
  const run = (tool: 'records.tags.add' | 'records.tags.remove', name: string) =>
    change({
      tool: sharedTool(kind, tool),
      input: { recordId: row.id, tags: [name] },
      done: tool === 'records.tags.add' ? t('records.tags.added', { tag: name }) : t('records.tags.removed', { tag: name }),
      after: (result) => onChanged(result ? result.tags : null),
    });
  return (
    <div className="flex flex-col gap-1.5" data-testid="tags-card">
      {probe}
      <div className="flex items-center gap-1">
        <span className="text-small-medium text-text-secondary">{t('records.field.tags')}</span>
        {canAdd ? (
          <Button variant="ghost" size="icon-sm" className="pointer-coarse:size-control" aria-label={t('records.tags.add')} aria-expanded={adding} onClick={() => setAdding((v) => !v)} data-testid="tag-add">
            <Icon icon={Plus} size="sm" />
          </Button>
        ) : null}
      </div>
      {row.tags.length ? (
        <div className="flex flex-wrap gap-1">
          {row.tags.map((tag) => (
            <Tag key={tag.id} colour={tag.color} {...(mayShow(may, removeTool) ? { removeLabel: t('records.tags.remove', { tag: tag.name }), onRemove: () => void run('records.tags.remove', tag.name) } : {})}>
              {tag.name}
            </Tag>
          ))}
        </div>
      ) : null}
      {canAdd && adding ? (
        <TagAdder
          have={row.tags.map((tag) => tag.name)}
          onAdd={(name) => void run('records.tags.add', name)}
          onDone={() => setAdding(false)}
          label={t('records.tags.add')}
          placeholder={t('records.tags.addPlaceholder')}
          testId="tag-input"
        />
      ) : null}
    </div>
  );
}

export interface DetailTab {
  id: string;
  label: string;
  content: ReactNode;
}

export interface DetailsColumnProps {
  editing: RecordEditing;
  subAccountId: string;
  top?: ReactNode;
  nameAs?: 'h1' | 'h2';
  nameActions?: ReactNode;
  meta?: ReactNode;
  actions?: ReactNode;
  phoneSections?: ReactNode;
  phoneSummaryOnly?: boolean;
  between?: ReactNode;
  lead?: ReactNode;
  identity?: boolean;
  filledFields?: boolean;
  tabs?: readonly DetailTab[];
  className?: string;
  onPeopleChanged?: () => void;
}

export function DetailsColumn({ editing, subAccountId, top, nameAs = 'h1', nameActions, meta, actions, phoneSections, phoneSummaryOnly = false, between, lead, identity = true, filledFields = false, tabs = [], className, onPeopleChanged }: DetailsColumnProps) {
  const { t, format } = useApp();
  const { kind, row, conflict } = editing;
  const name = row ? kind.name(row) || t('records.unnamed') : '';
  const Name = nameAs;
  const fields = <AllFields editing={editing} filledOnly={filledFields} />;
  const hideOnPhone = phoneSummaryOnly && 'max-sm:pointer-coarse:hidden';
  return (
    <div className={cn('flex min-h-0 min-w-0 flex-col', className)} data-testid="details-column">
      {top}
      <div className="flex min-h-0 flex-1 flex-col overflow-y-auto">
        {lead}
        <div className={cn('flex flex-col gap-4 border-b border-border p-4', phoneSections && 'max-sm:pointer-coarse:gap-2 max-sm:pointer-coarse:p-3')} data-testid="record-card">
          <div className={cn('flex items-start gap-3', !identity && 'hidden')}>
            {row ? <RecordAvatar row={row} name={name} size={34} /> : <Skeleton className="size-avatar-34 rounded-full" />}
            <div className="flex min-w-0 flex-1 flex-col gap-0.5">
              {row ? (
                <Name className={cn('break-words text-text', nameAs === 'h1' ? 'text-title-md' : 'text-heading')} data-testid="record-name">
                  {name}
                </Name>
              ) : (
                <Skeleton className="h-5 w-40" />
              )}
              {row ? meta : null}
            </div>
            {nameActions ? <div className="-me-1 flex shrink-0 items-center">{nameActions}</div> : null}
          </div>
          {row && actions ? <div className="flex flex-wrap items-center gap-2 empty:hidden">{actions}</div> : null}
          {phoneSections}
          {row ? (
            <div className={cn('contents', hideOnPhone)}>
              <OwnerAndFollowers
                kind={kind}
                row={row}
                owner={kind.hasOwner !== false}
                onChanged={() => {
                  editing.changed(null);
                  onPeopleChanged?.();
                }}
              />
              <Tags kind={kind} row={row} onChanged={editing.changed} />
            </div>
          ) : null}
        </div>
        <div className={cn('contents', hideOnPhone)}>
          {conflict ? (
            <Notice
              tone="warning"
              title={t('records.page.conflict')}
              description={t('records.page.conflictDescription')}
              action={
                <Button size="sm" onClick={editing.loadLatest} data-testid="record-conflict-reload">
                  {t('records.page.conflictReload')}
                </Button>
              }
            />
          ) : null}
          {tabs.length ? (
            <Tabs defaultValue="fields" className="flex flex-col gap-0 pb-4">
              <TabsList aria-label={t('records.page.detailTabs')} className="mx-4 mt-1 h-auto items-stretch gap-4 rounded-none border-0 border-b border-border bg-transparent p-0">
                <TabsTrigger value="fields" className="-mb-px h-control flex-none justify-center pointer-coarse:min-w-control rounded-none border-0 border-b-2 border-transparent bg-transparent px-0 text-small-medium text-text-muted hover:text-text data-[state=active]:border-text data-[state=active]:bg-transparent data-[state=active]:text-text data-[state=active]:shadow-none" data-testid="detail-tab-fields">
                  {t('records.page.allFields')}
                </TabsTrigger>
                {tabs.map((tab) => (
                  <TabsTrigger
                    key={tab.id}
                    value={tab.id}
                    className="-mb-px h-control flex-none justify-center pointer-coarse:min-w-control rounded-none border-0 border-b-2 border-transparent bg-transparent px-0 text-small-medium text-text-muted hover:text-text data-[state=active]:border-text data-[state=active]:bg-transparent data-[state=active]:text-text data-[state=active]:shadow-none"
                    data-testid={`detail-tab-${tab.id}`}
                  >
                    {tab.label}
                  </TabsTrigger>
                ))}
              </TabsList>
              {between ? <div className={cn('order-first', phoneSections && 'max-sm:pointer-coarse:order-none')}>{between}</div> : null}
              <TabsContent value="fields" className="mx-4 mt-3">{fields}</TabsContent>
              {tabs.map((tab) => (
                <TabsContent key={tab.id} value={tab.id} className="mx-4 mt-3 flex flex-col gap-3">
                  {tab.content}
                </TabsContent>
              ))}
            </Tabs>
          ) : (
            <>
              {between}
              <div className="px-4 pt-1 pb-4">{fields}</div>
            </>
          )}
        </div>
      </div>
      {row ? (
        <footer className={cn('flex shrink-0 flex-col gap-2 border-t border-border px-4 py-3', hideOnPhone)}>
          <span className="text-caption text-text-muted" data-testid="record-added">
            {t('records.page.added', { date: format.dateTime(new Date(row.createdAt)) })}
          </span>
          <IfMay tool="activity-log.list">
            <Button asChild variant="secondary" size="sm" className="w-full pointer-coarse:h-control">
              <AppLink href={`/s/${subAccountId}/settings/activity?record=${encodeURIComponent(row.id)}`}>
                <Icon icon={History} size="sm" />
                {t('records.page.activityLog')}
              </AppLink>
            </Button>
          </IfMay>
        </footer>
      ) : null}
    </div>
  );
}
