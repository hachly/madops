// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Button,
  Dialog,
  DialogContent,
  EmptyState,
  FieldRow,
  Icon,
  Input,
  Mono,
  Notice,
  Skeleton,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Tag,
  tagColours,
} from '@mados/ui';
import { Check, Pencil, Plus, Tags, Trash2 } from 'lucide-react';
import { useEffect, useId, useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import type { TagRef } from '../records/types.ts';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from './access.tsx';
import { SettingsList, SettingsSearch, SettingsSection } from './section.tsx';
import { WorkflowUses } from './workflow-uses.tsx';
import { CreateFooter } from '../shared/create-dialog.tsx';

interface LibraryTag extends TagRef {
  usage: Record<string, number>;
}

const REFRESH = ['tags.list', 'contacts.list', 'contacts.get'] as const;

const total = (tag: LibraryTag) => Object.values(tag.usage).reduce((sum, n) => sum + n, 0);

function TagDialog({ tag, categories, onClose }: { tag: LibraryTag | 'new' | null; categories: string[]; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const listId = useId();
  const current = tag === 'new' ? null : tag;
  const [name, setName] = useState('');
  const [colour, setColour] = useState<string | null>(null);
  const [category, setCategory] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (tag === null) return;
    setName(current?.name ?? '');
    setColour(current?.color ?? null);
    setCategory(current?.category ?? '');
    setError(null);
  }, [tag, current]);

  const save = async () => {
    const nextCategory = category.trim() || null;
    let update: ToolInput<'tags.update'> | null = null;
    if (current) {
      update = { id: current.id };
      if (name.trim() !== current.name) update.name = name.trim();
      if (colour !== current.color) update.color = colour;
      if (nextCategory !== current.category) update.category = nextCategory;
      if (Object.keys(update).length === 1) return onClose();
    }
    setBusy(true);
    setError(null);
    const onError = (caught: ToolCallError) => {
      setError(caught);
      return true;
    };
    const result = update
      ? await change({ tool: 'tags.update', input: update, manage: true, done: (saved) => t('settings.tags.changed', { tag: saved.name }), refresh: REFRESH, onError })
      : await change({
          tool: 'tags.create',
          input: { name: name.trim(), ...(colour === null ? {} : { color: colour }), ...(nextCategory === null ? {} : { category: nextCategory }) },
          manage: true,
          done: (saved) => t('settings.tags.added', { tag: saved.name }),
          refresh: REFRESH,
          onError,
        });
    setBusy(false);
    if (result.ok) onClose();
  };

  const nameError = error?.fieldMessage('name') ?? null;
  const general = error && !nameError ? error.message : null;

  return (
    <Dialog open={tag !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={current ? t('settings.tags.edit', { tag: current.name }) : t('settings.tags.new')} closeLabel={t('shell.close')}>
        <form
          className="flex flex-col gap-1"
          data-testid="tag-dialog"
          onSubmit={(e) => {
            e.preventDefault();
            if (name.trim()) void save();
          }}
        >
          {general ? <Notice tone="danger" title={t('settings.refusedTitle')} description={general} /> : null}
          <FieldRow label={t('settings.tags.name')} htmlFor="tag-name" error={nameError}>
            <Input id="tag-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} aria-invalid={nameError ? true : undefined} />
          </FieldRow>
          <FieldRow label={t('settings.tags.colour')}>
            <div className="flex flex-wrap gap-1 py-1" role="radiogroup" aria-label={t('settings.tags.colour')}>
              {[null, ...tagColours].map((c) => (
                <button
                  key={c ?? 'none'}
                  type="button"
                  role="radio"
                  aria-checked={colour === c}
                  onClick={() => setColour(c)}
                  className="rounded-sm"
                  data-testid={`tag-colour-${c ?? 'none'}`}
                >
                  <Tag colour={c} className={colour === c ? 'outline-2 outline-offset-1 outline-accent' : ''}>
                    {colour === c ? <Icon icon={Check} size="xs" strong /> : null}
                    {t(c === null ? 'settings.tags.noColour' : (`settings.colour.${c}` as MessageKey))}
                  </Tag>
                </button>
              ))}
            </div>
          </FieldRow>
          <FieldRow label={t('settings.tags.category')} htmlFor="tag-category" error={error?.fieldMessage('category') ?? null}>
            <Input id="tag-category" list={listId} value={category} placeholder={t('settings.tags.noCategory')} onChange={(e) => setCategory(e.target.value)} />
            <datalist id={listId}>
              {categories.map((c) => (
                <option key={c} value={c} />
              ))}
            </datalist>
          </FieldRow>
          <CreateFooter onCancel={onClose} action={current ? t('records.save') : t('settings.tags.add')} disabled={!name.trim() || busy} testId="dialog-submit" />
        </form>
      </DialogContent>
    </Dialog>
  );
}

function DeleteTagDialog({ tag, onClose }: { tag: LibraryTag | null; onClose: () => void }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => setError(null), [tag]);

  const remove = async () => {
    if (!tag) return;
    setBusy(true);
    const result = await change({
      tool: 'tags.delete',
      input: { id: tag.id },
      done: () => t('settings.tags.deleted', { tag: tag.name }),
      refresh: REFRESH,
      onError: (caught) => {
        setError(caught.message);
        return true;
      },
    });
    setBusy(false);
    if (result.ok) onClose();
  };

  return (
    <Dialog open={tag !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('settings.tags.deleteTitle', { tag: tag?.name ?? '' })} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3" data-testid="delete-tag-dialog">
          {error ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error} /> : null}
          <p className="text-body text-text" data-testid="tag-delete-count">
            {t('settings.tags.deleteCount', { count: format.number(tag ? total(tag) : 0) })}
          </p>
          {tag ? <WorkflowUses kind="tag" reference={tag.id} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="danger" disabled={busy} onClick={() => void remove()} data-testid="confirm-delete">
              {t('settings.tags.deleteConfirm')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function TagsSection() {
  const { t, format } = useApp();
  const query = useToolQuery('tags.list', {});
  const { refused } = useSettingsAccess();
  const [editing, setEditing] = useState<LibraryTag | 'new' | null>(null);
  const [deleting, setDeleting] = useState<LibraryTag | null>(null);
  const [search, setSearch] = useState('');
  const readOnly = refused !== null;

  const tags = query.data?.tags ?? [];
  const words = search.trim().toLowerCase();
  const shown = tags.filter((tag) => !words || tag.name.toLowerCase().includes(words) || (tag.category ?? '').toLowerCase().includes(words));
  const categories = [...new Set(tags.map((tag) => tag.category).filter((c): c is string => c !== null))].sort();

  return (
    <SettingsSection data-testid="settings-tags">
      <SectionHeader
        title={t('settings.section.tags')}
        actions={
          <Button variant="primary" disabled={readOnly} onClick={() => setEditing('new')} data-testid="new-tag">
            <Icon icon={Plus} size="sm" />
            {t('settings.tags.new')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      {query.error ? <ReadError error={query.error} onRetry={() => void query.refresh()} /> : null}
      <SettingsList toolbar={<SettingsSearch label={t('settings.tags.search')} value={search} onChange={setSearch} />}>
        <Table aria-label={t('settings.section.tags')}>
          <TableHeader>
            <tr>
              <TableHead>{t('settings.tags.name')}</TableHead>
              <TableHead>{t('settings.tags.category')}</TableHead>
              <TableHead>{t('settings.tags.usedOn')}</TableHead>
              <TableHead className="w-24">
                <span className="sr-only">{t('settings.actions')}</span>
              </TableHead>
            </tr>
          </TableHeader>
          <TableBody>
            {query.loading
              ? Array.from({ length: 4 }, (_, i) => (
                  <TableRow key={i}>
                    <TableCell colSpan={4}>
                      <Skeleton className="w-40" />
                    </TableCell>
                  </TableRow>
                ))
              : shown.map((tag) => (
                  <TableRow key={tag.id} data-testid={`settings-tag-${tag.name}`}>
                    <TableCell>
                      <Tag colour={tag.color}>{tag.name}</Tag>
                    </TableCell>
                    <TableCell className="text-text-secondary">{tag.category ?? <span className="text-text-muted">{t('settings.tags.noCategory')}</span>}</TableCell>
                    <TableCell>
                      <Mono className="text-text-secondary">{t('settings.tags.records', { count: format.number(total(tag)) })}</Mono>
                    </TableCell>
                    <TableCell className="w-24">
                      <div className="flex justify-end gap-1">
                        <Button variant="ghost" size="icon-sm" disabled={readOnly} aria-label={t('settings.tags.edit', { tag: tag.name })} onClick={() => setEditing(tag)}>
                          <Icon icon={Pencil} size="sm" />
                        </Button>
                        <Button variant="ghost" size="icon-sm" disabled={readOnly} aria-label={t('settings.tags.delete', { tag: tag.name })} onClick={() => setDeleting(tag)}>
                          <Icon icon={Trash2} size="sm" />
                        </Button>
                      </div>
                    </TableCell>
                  </TableRow>
                ))}
          </TableBody>
        </Table>
        {query.data && shown.length === 0 ? <EmptyState icon={Tags} title={words ? t('settings.tags.noMatches') : t('settings.tags.none')} /> : null}
      </SettingsList>
      <TagDialog tag={editing} categories={categories} onClose={() => setEditing(null)} />
      <DeleteTagDialog tag={deleting} onClose={() => setDeleting(null)} />
    </SettingsSection>
  );
}
