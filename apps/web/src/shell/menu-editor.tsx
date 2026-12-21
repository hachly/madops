// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Menu, MenuContent, MenuItem, MenuLabel, MenuSeparator, MenuTrigger, cn } from '@mados/ui';
import { Check, ChevronDown, ChevronUp, Eye, EyeOff, FolderPlus, LayoutList, MoreVertical, Pencil, Plus, Trash2 } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useApi } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { asToolError } from '../settings/access.tsx';
import { useApp } from '../app-context.tsx';
import { FormDialog } from '../account/parts.tsx';
import { DEFAULT_GROUPS, DEFAULT_LAYOUT, menuLinks, moduleIds, type LayoutEntries } from '../menu.ts';
import { undoEntry } from '../records/undo.ts';
import { pageOf } from './menu-pages.ts';
import { useToast } from './toasts.tsx';

type Layouts = ToolOutput<'menu.layouts.list'>['layouts'];

const ADDABLE: readonly string[] = [...moduleIds.filter((m) => m !== 'settings'), ...menuLinks.map((l) => l.id)];

const defaultLabel = (id: string) => DEFAULT_LAYOUT.flatMap((e) => (e.type === 'group' && e.id === id ? [e.label] : []))[0];

function move<T>(list: readonly T[], from: number, to: number): T[] {
  if (to < 0 || to >= list.length) return [...list];
  const next = [...list];
  const [taken] = next.splice(from, 1);
  if (taken !== undefined) next.splice(to, 0, taken);
  return next;
}

const keysOf = (entries: LayoutEntries) => entries.flatMap((e) => (e.type === 'item' ? [e.key] : e.items.map((i) => i.key)));

export interface MenuEditorProps {
  subAccountId: string;
  placeName: string;
  layouts: Layouts;
  onDone: () => void;
  onSaved: () => void;
}

export function MenuEditor({ subAccountId, placeName, layouts, onDone, onSaved }: MenuEditorProps) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const current = layouts.find((l) => l.subAccountIds.includes(subAccountId)) ?? null;
  const [draft, setDraft] = useState<LayoutEntries>(() => structuredClone(current?.entries ?? DEFAULT_LAYOUT));
  const [naming, setNaming] = useState<null | { kind: 'rename'; at: number } | { kind: 'group' } | { kind: 'save-as' }>(null);
  const [name, setName] = useState('');
  const [busy, setBusy] = useState(false);
  const changed = JSON.stringify(draft) !== JSON.stringify(current?.entries ?? DEFAULT_LAYOUT);

  const label = (key: string) => {
    const page = pageOf(key);
    return page ? t(page.label) : key;
  };
  const groupLabel = (id: string, own: string) => (DEFAULT_GROUPS[id] && own === defaultLabel(id) ? t(DEFAULT_GROUPS[id]?.label ?? 'nav.label') : own);
  const groups = draft.flatMap((e, i) => (e.type === 'group' ? [{ id: e.id, at: i, label: groupLabel(e.id, e.label) }] : []));
  const missing = ADDABLE.filter((k) => !keysOf(draft).includes(k));

  const done = (message: string, entryIds: (string | null)[]) => {
    onSaved();
    const ids = entryIds.filter((id): id is string => id !== null);
    toast(
      ids.length === 0
        ? { message }
        : {
            message,
            actionLabel: t('records.undo'),
            onAction: () =>
              void (async () => {
                for (const id of [...ids].reverse()) await undoEntry(api, id);
                api.cache.invalidate('menu.layouts.list');
                onSaved();
              })().catch((e: unknown) => toast({ message: asToolError(e).message, tone: 'danger' })),
          },
    );
    onDone();
  };

  const save = async () => {
    if (!current) {
      setName(placeName);
      setNaming({ kind: 'save-as' });
      return;
    }
    setBusy(true);
    try {
      const { entryId } = await api.change('menu.layouts.update', { id: current.id, entries: draft });
      api.cache.invalidate('menu.layouts.list');
      done(t('shell.menu.saved'), [entryId]);
    } catch (e) {
      toast({ message: asToolError(e).message, tone: 'danger' });
    } finally {
      setBusy(false);
    }
  };

  const saveAs = async (): Promise<ToolCallError | null> => {
    try {
      const made = await api.change('menu.layouts.create', { name: name.trim(), entries: draft });
      const put = await api.change('menu.layouts.assign', { layoutId: made.data.id, subAccountIds: [subAccountId] });
      api.cache.invalidate('menu.layouts.list');
      done(t('shell.menu.saved'), [made.entryId, put.entryId]);
      return null;
    } catch (e) {
      return asToolError(e);
    }
  };

  const applyLayout = async (layoutId: string | null) => {
    try {
      const { entryId } = await api.change('menu.layouts.assign', { layoutId, subAccountIds: [subAccountId] });
      api.cache.invalidate('menu.layouts.list');
      done(t('shell.menu.layoutChanged'), [entryId]);
    } catch (e) {
      toast({ message: asToolError(e).message, tone: 'danger' });
    }
  };

  const edit = (at: number, change: (e: LayoutEntries[number]) => LayoutEntries[number] | null) =>
    setDraft((d) => d.flatMap((e, i) => (i === at ? (change(e) ?? []) : [e])));
  const editItem = (gi: number, change: (items: Extract<LayoutEntries[number], { type: 'group' }>['items']) => Extract<LayoutEntries[number], { type: 'group' }>['items']) =>
    edit(gi, (e) => (e.type === 'group' ? { ...e, items: change(e.items) } : e));
  const moveItemTo = (gi: number, ii: number, to: number | null) =>
    setDraft((d) => {
      const from = d[gi];
      if (from?.type !== 'group') return d;
      const item = from.items[ii];
      if (!item) return d;
      return d.flatMap((e, i) => {
        if (i === gi) return [{ ...from, items: from.items.filter((_, j) => j !== ii) }];
        if (i === to && e.type === 'group') return [{ ...e, items: [...e.items, item] }];
        return [e];
      }).concat(to === null ? [{ type: 'item' as const, key: item.key, hidden: false }] : []);
    });

  const [drag, setDrag] = useState<null | { at: number } | { gi: number; ii: number }>(null);
  const dropOnEntry = (to: number) => {
    if (drag && 'at' in drag) setDraft((d) => move(d, drag.at, to));
    else if (drag && to !== drag.gi && draft[to]?.type === 'group') moveItemTo(drag.gi, drag.ii, to);
    setDrag(null);
  };
  const dropOnItem = (gi: number, ii: number) => {
    if (drag && 'gi' in drag) {
      const from = drag;
      setDraft((d) => {
        const source = d[from.gi];
        const item = source?.type === 'group' ? source.items[from.ii] : undefined;
        if (!item) return d;
        const without = d.map((e, i) => (i === from.gi && e.type === 'group' ? { ...e, items: e.items.filter((_, j) => j !== from.ii) } : e));
        return without.map((e, i) => {
          if (i !== gi || e.type !== 'group') return e;
          const at = from.gi === gi && from.ii < ii ? ii - 1 : ii;
          const items = [...e.items];
          items.splice(at, 0, item);
          return { ...e, items };
        });
      });
    }
    setDrag(null);
  };
  const dragProps = (start: { at: number } | { gi: number; ii: number }, drop: () => void) => ({
    draggable: true,
    onDragStart: () => setDrag(start),
    onDragEnd: () => setDrag(null),
    onDragOver: (e: { preventDefault: () => void }) => e.preventDefault(),
    onDrop: (e: { preventDefault: () => void; stopPropagation: () => void }) => {
      e.preventDefault();
      e.stopPropagation();
      drop();
    },
  });

  const Choices = ({ name: shown, children }: { name: string; children: ReactNode }) => (
    <Menu>
      <MenuTrigger asChild>
        <button type="button" aria-label={t('shell.menu.options', { name: shown })} className="inline-flex size-6 shrink-0 items-center justify-center rounded-sm text-text-muted hover:bg-sidebar-control hover:text-text pointer-coarse:size-control-sm">
          <Icon icon={MoreVertical} size="sm" />
        </button>
      </MenuTrigger>
      <MenuContent side="right" align="start">
        <MenuLabel>{shown}</MenuLabel>
        {children}
      </MenuContent>
    </Menu>
  );

  const rowClass = (hidden: boolean) => cn('flex h-control items-center gap-2 rounded-sm pe-2 text-body text-text-secondary', hidden && 'opacity-50');

  return (
    <div className="flex min-h-0 flex-1 flex-col" data-testid="menu-editor">
      <div className="flex min-h-0 flex-1 flex-col overflow-y-auto px-2 pb-2">
        {draft.map((entry, i) => {
          const last = i === draft.length - 1;
          if (entry.type === 'item') {
            const shown = label(entry.key);
            return (
              <div key={`item:${entry.key}`} className={cn(rowClass(entry.hidden), 'cursor-grab ps-2')} data-edit-item={entry.key} {...dragProps({ at: i }, () => dropOnEntry(i))}>
                <span className="min-w-0 flex-1 truncate">{shown}</span>
                <Choices name={shown}>
                  <MenuItem disabled={i === 0} onSelect={() => setDraft((d) => move(d, i, i - 1))}><Icon icon={ChevronUp} size="sm" />{t('shell.menu.moveUp')}</MenuItem>
                  <MenuItem disabled={last} onSelect={() => setDraft((d) => move(d, i, i + 1))}><Icon icon={ChevronDown} size="sm" />{t('shell.menu.moveDown')}</MenuItem>
                  <MenuItem onSelect={() => edit(i, (e) => ({ ...e, hidden: !e.hidden }))}><Icon icon={entry.hidden ? Eye : EyeOff} size="sm" />{t(entry.hidden ? 'shell.menu.show' : 'shell.menu.hide')}</MenuItem>
                  {groups.length > 0 ? <MenuSeparator /> : null}
                  {groups.length > 0 ? <MenuLabel>{t('shell.menu.moveTo')}</MenuLabel> : null}
                  {groups.map((g) => (
                    <MenuItem key={g.id} onSelect={() => setDraft((d) => d.filter((_, j) => j !== i).map((e) => (e.type === 'group' && e.id === g.id ? { ...e, items: [...e.items, { key: entry.key, hidden: entry.hidden }] } : e)))}>
                      {g.label}
                    </MenuItem>
                  ))}
                  <MenuSeparator />
                  <MenuItem className="text-danger" onSelect={() => edit(i, () => null)}><Icon icon={Trash2} size="sm" />{t('shell.menu.remove')}</MenuItem>
                </Choices>
              </div>
            );
          }
          const shownGroup = groupLabel(entry.id, entry.label);
          return (
            <div key={`group:${entry.id}`} className="flex flex-col pt-1" data-edit-group={entry.id}>
              <div className={cn(rowClass(entry.hidden), 'cursor-grab ps-2 font-medium text-text')} {...dragProps({ at: i }, () => dropOnEntry(i))}>
                <span className="min-w-0 flex-1 truncate">{shownGroup}</span>
                <Choices name={shownGroup}>
                  <MenuItem onSelect={() => { setName(shownGroup); setNaming({ kind: 'rename', at: i }); }}><Icon icon={Pencil} size="sm" />{t('shell.menu.rename')}</MenuItem>
                  <MenuItem disabled={i === 0} onSelect={() => setDraft((d) => move(d, i, i - 1))}><Icon icon={ChevronUp} size="sm" />{t('shell.menu.moveUp')}</MenuItem>
                  <MenuItem disabled={last} onSelect={() => setDraft((d) => move(d, i, i + 1))}><Icon icon={ChevronDown} size="sm" />{t('shell.menu.moveDown')}</MenuItem>
                  <MenuItem onSelect={() => edit(i, (e) => ({ ...e, hidden: !e.hidden }))}><Icon icon={entry.hidden ? Eye : EyeOff} size="sm" />{t(entry.hidden ? 'shell.menu.show' : 'shell.menu.hide')}</MenuItem>
                  {missing.length > 0 ? <MenuSeparator /> : null}
                  {missing.length > 0 ? <MenuLabel>{t('shell.menu.addPage')}</MenuLabel> : null}
                  {missing.map((key) => (
                    <MenuItem key={key} onSelect={() => editItem(i, (items) => [...items, { key, hidden: false }])}><Icon icon={Plus} size="sm" />{label(key)}</MenuItem>
                  ))}
                  <MenuSeparator />
                  <MenuItem className="text-danger" onSelect={() => setDraft((d) => d.flatMap((e, j) => (j === i && e.type === 'group' ? e.items.map((it) => ({ type: 'item' as const, key: it.key, hidden: it.hidden })) : [e])))}>
                    <Icon icon={Trash2} size="sm" />
                    {t('shell.menu.removeGroup')}
                  </MenuItem>
                </Choices>
              </div>
              {entry.items.map((item, ii) => {
                const shown = label(item.key);
                return (
                  <div key={item.key} className={cn(rowClass(item.hidden || entry.hidden), 'cursor-grab ps-6')} data-edit-item={item.key} {...dragProps({ gi: i, ii }, () => dropOnItem(i, ii))}>
                    <span className="min-w-0 flex-1 truncate">{shown}</span>
                    <Choices name={shown}>
                      <MenuItem disabled={ii === 0} onSelect={() => editItem(i, (items) => move(items, ii, ii - 1))}><Icon icon={ChevronUp} size="sm" />{t('shell.menu.moveUp')}</MenuItem>
                      <MenuItem disabled={ii === entry.items.length - 1} onSelect={() => editItem(i, (items) => move(items, ii, ii + 1))}><Icon icon={ChevronDown} size="sm" />{t('shell.menu.moveDown')}</MenuItem>
                      <MenuItem onSelect={() => editItem(i, (items) => items.map((it, j) => (j === ii ? { ...it, hidden: !it.hidden } : it)))}><Icon icon={item.hidden ? Eye : EyeOff} size="sm" />{t(item.hidden ? 'shell.menu.show' : 'shell.menu.hide')}</MenuItem>
                      <MenuSeparator />
                      <MenuLabel>{t('shell.menu.moveTo')}</MenuLabel>
                      <MenuItem onSelect={() => moveItemTo(i, ii, null)}>{t('shell.menu.onItsOwn')}</MenuItem>
                      {groups.filter((g) => g.at !== i).map((g) => (
                        <MenuItem key={g.id} onSelect={() => moveItemTo(i, ii, g.at)}>{g.label}</MenuItem>
                      ))}
                      <MenuSeparator />
                      <MenuItem className="text-danger" onSelect={() => editItem(i, (items) => items.filter((_, j) => j !== ii))}><Icon icon={Trash2} size="sm" />{t('shell.menu.remove')}</MenuItem>
                    </Choices>
                  </div>
                );
              })}
            </div>
          );
        })}
        <div className="flex flex-col gap-1 pt-2">
          <Button variant="ghost" size="sm" className="justify-start" onClick={() => { setName(''); setNaming({ kind: 'group' }); }} data-testid="menu-edit-add-group">
            <Icon icon={FolderPlus} size="sm" />
            {t('shell.menu.addGroup')}
          </Button>
          {missing.length > 0 ? (
            <Menu>
              <MenuTrigger asChild>
                <Button variant="ghost" size="sm" className="justify-start" data-testid="menu-edit-add-page">
                  <Icon icon={Plus} size="sm" />
                  {t('shell.menu.addPage')}
                </Button>
              </MenuTrigger>
              <MenuContent side="right" align="start">
                {missing.map((key) => (
                  <MenuItem key={key} onSelect={() => setDraft((d) => [...d, { type: 'item', key, hidden: false }])}>{label(key)}</MenuItem>
                ))}
              </MenuContent>
            </Menu>
          ) : null}
        </div>
      </div>
      <div className="m-2 flex flex-col gap-2 rounded-md border border-text/10 bg-sidebar-control p-2" data-testid="menu-edit-bar">
        <div className="flex items-center gap-2">
          <div className="min-w-0 flex-1">
            <p className="text-caption-medium text-text">{t('shell.menu.editing')}</p>
            <p className="truncate text-caption text-text-muted" data-testid="menu-edit-layout">{current ? current.name : t('shell.menu.defaultLayout')}</p>
          </div>
          <Menu>
            <MenuTrigger asChild>
              <button type="button" aria-label={t('shell.menu.layouts')} className="inline-flex size-control-sm items-center justify-center rounded-sm text-text-muted hover:bg-sidebar-control hover:text-text" data-testid="menu-edit-layouts">
                <Icon icon={LayoutList} size="sm" />
              </button>
            </MenuTrigger>
            <MenuContent side="right" align="end">
              <MenuLabel>{t('shell.menu.layouts')}</MenuLabel>
              <MenuItem onSelect={() => void applyLayout(null)}>
                <span className="flex-1">{t('shell.menu.defaultLayout')}</span>
                {current === null ? <Icon icon={Check} size="sm" /> : null}
              </MenuItem>
              {layouts.map((l) => (
                <MenuItem key={l.id} onSelect={() => void applyLayout(l.id)}>
                  <span className="flex-1 truncate">{l.name}</span>
                  {current?.id === l.id ? <Icon icon={Check} size="sm" /> : null}
                </MenuItem>
              ))}
            </MenuContent>
          </Menu>
        </div>
        <div className="flex justify-end gap-2">
          <Button size="sm" onClick={onDone} data-testid="menu-edit-discard">{t('shell.menu.discard')}</Button>
          <Button size="sm" variant="primary" disabled={busy || !changed} onClick={() => void save()} data-testid="menu-edit-save">{t('shell.menu.save')}</Button>
        </div>
      </div>
      <FormDialog
        open={naming !== null}
        onClose={() => setNaming(null)}
        title={t(naming?.kind === 'save-as' ? 'shell.menu.saveAs' : naming?.kind === 'group' ? 'shell.menu.addGroup' : 'shell.menu.rename')}
        {...(naming?.kind === 'save-as' ? { description: t('shell.menu.saveAsHint') } : {})}
        submit={t(naming?.kind === 'save-as' ? 'shell.menu.save' : 'shell.menu.done')}
        disabled={name.trim() === ''}
        fields={['name']}
        testId="menu-edit-name"
        onSubmit={async () => {
          const value = name.trim();
          if (naming?.kind === 'save-as') return saveAs();
          if (naming?.kind === 'rename') edit(naming.at, (e) => (e.type === 'group' ? { ...e, label: value } : e));
          if (naming?.kind === 'group') setDraft((d) => [...d, { type: 'group', id: `g-${Date.now().toString(36)}`, label: value, hidden: false, items: [] }]);
          return null;
        }}
      >
        {(error) => (
          <div className="flex flex-col gap-1">
            <Input value={name} maxLength={40} onChange={(e) => setName(e.target.value)} aria-label={t(naming?.kind === 'save-as' ? 'shell.menu.layoutName' : 'shell.menu.groupName')} autoFocus data-testid="menu-edit-name-input" />
            {error?.fieldMessage('name') ? <p className="text-small text-danger">{error.fieldMessage('name')}</p> : null}
          </div>
        )}
      </FormDialog>
    </div>
  );
}
