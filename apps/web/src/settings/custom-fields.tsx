// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Button,
  Checkbox,
  EmptyState,
  Icon,
  Menu,
  MenuContent,
  MenuItem,
  MenuTrigger,
  Mono,
  Skeleton,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Tabs,
  TabsContent,
  TabsList,
  TabsTrigger,
  Tag,
} from '@mados/ui';
import { ArrowDown, ArrowUp, Folder, FolderPlus, MoreHorizontal, Pencil, Plus, TextCursorInput, Trash2 } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { CustomField, FieldFolder } from '../records/types.ts';
import { useToast } from '../shell/toasts.tsx';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from './access.tsx';
import { DeleteFieldsDialog, FieldDialog, fieldTypeText, FolderDialog } from './field-dialogs.tsx';
import { SettingsList, SettingsSearch, SettingsSection } from './section.tsx';

export interface FieldsAnswer {
  fields: CustomField[];
  folders: FieldFolder[];
}

export function useMoveFolder(folders: readonly FieldFolder[]) {
  const { t } = useApp();
  const toast = useToast();
  const { change, undo } = useSettingsChange();
  const movable = folders.filter((f) => !f.isDefault);
  return async (folder: FieldFolder, by: -1 | 1) => {
    const at = movable.findIndex((f) => f.id === folder.id);
    const other = movable[at + by];
    if (at === -1 || !other) return;
    const swap = other.position !== folder.position;
    const mine = swap ? other.position : Math.max(0, other.position + by);
    const first = await change({
      tool: 'custom-field-folders.update',
      input: { id: folder.id, position: mine },
      done: () => t('settings.folders.moved', { folder: folder.name }),
      refresh: ['custom-fields.list', 'contacts.layout.get'],
    });
    if (!first.ok || !swap) return;
    const second = await change({
      tool: 'custom-field-folders.update',
      input: { id: other.id, position: folder.position },
      done: () => t('settings.folders.moved', { folder: folder.name }),
      refresh: ['custom-fields.list', 'contacts.layout.get'],
    });
    if (!second.ok) return;
    const entries = [second.entryId, first.entryId].filter((id): id is string => id !== null);
    if (entries.length === 0) return;
    toast({
      message: t('settings.folders.moved', { folder: folder.name }),
      actionLabel: t('records.undo'),
      onAction: () => void undo(entries, ['custom-fields.list', 'contacts.layout.get']),
    });
  };
}

function Rules({ field, fields }: { field: CustomField; fields: readonly CustomField[] }) {
  const { t } = useApp();
  const on = field.condition ? fields.find((f) => f.id === field.condition?.fieldId) : undefined;
  return (
    <span className="flex flex-wrap gap-1">
      {field.required ? <Tag colour="blue">{t('settings.fields.requiredBadge')}</Tag> : null}
      {field.condition ? <Tag>{t('settings.fields.conditionBadge', { field: on?.name ?? t('settings.fields.hiddenField') })}</Tag> : null}
      {field.type === 'multiple-choice' || field.type === 'single-choice' ? <Tag>{t('settings.fields.optionCount', { count: field.options.length })}</Tag> : null}
    </span>
  );
}

export function CustomFieldsSection({ kind, kinds }: { kind: string; kinds?: ReactNode }) {
  const { t, format } = useApp();
  const query = useToolQuery('custom-fields.list', { kind });
  const { refused } = useSettingsAccess();
  const { change } = useSettingsChange();
  const [editing, setEditing] = useState<{ field: CustomField | null; folderId: string | null } | null>(null);
  const [folderDialog, setFolderDialog] = useState<{ folder: FieldFolder | null } | null>(null);
  const [deleting, setDeleting] = useState<CustomField[]>([]);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [search, setSearch] = useState('');

  const fields = query.data?.fields ?? [];
  const folders = query.data?.folders ?? [];
  const move = useMoveFolder(folders);
  const readOnly = refused !== null;
  const movable = folders.filter((f) => !f.isDefault);
  const words = search.trim().toLowerCase();
  const listed = folders.flatMap((folder) => fields.filter((f) => f.folderId === folder.id).map((field) => ({ field, folder })));
  const shown = listed.filter(({ field, folder }) => !words || field.name.toLowerCase().includes(words) || field.key.includes(words) || folder.name.toLowerCase().includes(words));

  const removeFolder = (folder: FieldFolder) =>
    void change({
      tool: 'custom-field-folders.delete',
      input: { id: folder.id },
      done: (out) => t('settings.folders.deleted', { folder: folder.name, count: format.number(out.movedFieldIds.length) }),
      refresh: ['custom-fields.list', 'contacts.layout.get'],
    });

  const toggle = (id: string, on: boolean) =>
    setSelected((current) => {
      const next = new Set(current);
      if (on) next.add(id);
      else next.delete(id);
      return next;
    });

  return (
    <SettingsSection data-testid="settings-custom-fields">
      <SectionHeader
        title={t('settings.section.custom-fields')}
        actions={
          <>
            {selected.size ? (
              <Button variant="danger" disabled={readOnly} onClick={() => setDeleting(fields.filter((f) => selected.has(f.id)))} data-testid="delete-selected">
                <Icon icon={Trash2} size="sm" />
                {t('settings.fields.deleteSelected', { count: format.number(selected.size) })}
              </Button>
            ) : null}
            <Button variant="secondary" disabled={readOnly} onClick={() => setFolderDialog({ folder: null })} data-testid="new-folder">
              <Icon icon={FolderPlus} size="sm" />
              {t('settings.folders.new')}
            </Button>
            <Button variant="primary" disabled={readOnly} onClick={() => setEditing({ field: null, folderId: null })} data-testid="new-field">
              <Icon icon={Plus} size="sm" />
              {t('settings.fields.new')}
            </Button>
          </>
        }
      />
      {kinds}
      <ReadOnlyNotice />
      {query.error ? <ReadError error={query.error} onRetry={() => void query.refresh()} /> : null}

      <Tabs defaultValue="fields" className="flex flex-col gap-4">
        <TabsList>
          <TabsTrigger value="fields" data-testid="fields-tab">
            {t('settings.fields.tab')}
            <Mono className="ms-1.5 text-mono-meta text-text-muted">{format.number(fields.length)}</Mono>
          </TabsTrigger>
          <TabsTrigger value="folders" data-testid="folders-tab">
            {t('settings.folders.tab')}
            <Mono className="ms-1.5 text-mono-meta text-text-muted">{format.number(folders.length)}</Mono>
          </TabsTrigger>
        </TabsList>

        <TabsContent value="fields">
          <SettingsList toolbar={<SettingsSearch label={t('settings.fields.search')} value={search} onChange={setSearch} />}>
            {query.loading ? (
              <div className="p-4">
                <Skeleton className="h-32 w-full rounded-md" />
              </div>
            ) : shown.length > 0 ? (
              <Table aria-label={t('settings.section.custom-fields')} className="table-fixed">
                <TableHeader>
                  <tr>
                    <TableHead className="w-12">
                      <span className="sr-only">{t('settings.fields.select')}</span>
                    </TableHead>
                    <TableHead className="w-60">{t('settings.fields.name')}</TableHead>
                    <TableHead className="w-36">{t('settings.fields.type')}</TableHead>
                    <TableHead className="w-48">{t('settings.fields.folder')}</TableHead>
                    <TableHead className="w-52">{t('settings.fields.key')}</TableHead>
                    <TableHead>{t('settings.fields.rules')}</TableHead>
                    <TableHead className="w-24">
                      <span className="sr-only">{t('settings.actions')}</span>
                    </TableHead>
                  </tr>
                </TableHeader>
                <TableBody>
                  {shown.map(({ field, folder }) => (
                    <TableRow key={field.id} selected={selected.has(field.id)} data-testid={`settings-field-${field.key}`}>
                      <TableCell className="w-12 overflow-visible">
                        <Checkbox disabled={readOnly} checked={selected.has(field.id)} onCheckedChange={(v) => toggle(field.id, v === true)} aria-label={t('settings.fields.selectOne', { field: field.name })} />
                      </TableCell>
                      <TableCell className="text-body-medium text-text">{field.name}</TableCell>
                      <TableCell className="text-text-secondary">{t(fieldTypeText(field.type))}</TableCell>
                      <TableCell>
                        <span className="inline-flex h-tag max-w-full items-center gap-1 rounded-full bg-chip px-2 text-tag text-text-secondary">
                          <Icon icon={Folder} size="xs" className="shrink-0" />
                          <span className="truncate">{folder.name}</span>
                        </span>
                      </TableCell>
                      <TableCell>
                        <Mono className="text-text-muted">{field.key}</Mono>
                      </TableCell>
                      <TableCell>
                        <Rules field={field} fields={fields} />
                      </TableCell>
                      <TableCell className="w-24">
                        <div className="flex justify-end gap-1">
                          <Button variant="ghost" size="icon-sm" disabled={readOnly} aria-label={t('settings.fields.edit', { field: field.name })} onClick={() => setEditing({ field, folderId: field.folderId })}>
                            <Icon icon={Pencil} size="sm" />
                          </Button>
                          <Button variant="ghost" size="icon-sm" disabled={readOnly} aria-label={t('settings.fields.delete', { field: field.name })} onClick={() => setDeleting([field])}>
                            <Icon icon={Trash2} size="sm" />
                          </Button>
                        </div>
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            ) : query.data ? (
              <EmptyState icon={TextCursorInput} title={words ? t('settings.fields.noMatches') : t('settings.fields.none')} />
            ) : null}
          </SettingsList>
        </TabsContent>

        <TabsContent value="folders">
          <SettingsList>
            {query.loading ? (
              <div className="p-4">
                <Skeleton className="h-32 w-full rounded-md" />
              </div>
            ) : (
              <Table aria-label={t('settings.folders.tab')}>
                <TableHeader>
                  <tr>
                    <TableHead>{t('settings.folders.name')}</TableHead>
                    <TableHead className="w-40">{t('settings.folders.fields')}</TableHead>
                    <TableHead className="w-44">
                      <span className="sr-only">{t('settings.actions')}</span>
                    </TableHead>
                  </tr>
                </TableHeader>
                <TableBody>
                  {folders.map((folder) => {
                    const count = fields.filter((f) => f.folderId === folder.id).length;
                    const index = movable.findIndex((f) => f.id === folder.id);
                    return (
                      <TableRow key={folder.id} data-testid={`settings-folder-${folder.name}`}>
                        <TableCell>
                          <span className="flex items-center gap-2">
                            <Icon icon={Folder} size="sm" className="text-text-muted" />
                            <span className="truncate text-body-medium text-text">{folder.name}</span>
                            {folder.isDefault ? <Tag>{t('settings.folders.default')}</Tag> : null}
                          </span>
                        </TableCell>
                        <TableCell>
                          {count === 0 ? <span className="text-text-muted">{t('settings.folders.empty')}</span> : <Mono className="text-text-secondary">{format.number(count)}</Mono>}
                        </TableCell>
                        <TableCell className="w-44">
                          <div className="flex justify-end gap-1">
                            <Button variant="ghost" size="icon-sm" disabled={readOnly} aria-label={t('settings.fields.newIn', { folder: folder.name })} onClick={() => setEditing({ field: null, folderId: folder.id })}>
                              <Icon icon={Plus} size="sm" />
                            </Button>
                            {folder.isDefault ? null : (
                              <>
                                <Button variant="ghost" size="icon-sm" disabled={readOnly || index <= 0} aria-label={t('settings.folders.moveUp', { folder: folder.name })} onClick={() => void move(folder, -1)}>
                                  <Icon icon={ArrowUp} size="sm" />
                                </Button>
                                <Button
                                  variant="ghost"
                                  size="icon-sm"
                                  disabled={readOnly || index === movable.length - 1}
                                  aria-label={t('settings.folders.moveDown', { folder: folder.name })}
                                  onClick={() => void move(folder, 1)}
                                >
                                  <Icon icon={ArrowDown} size="sm" />
                                </Button>
                                <Menu>
                                  <MenuTrigger asChild>
                                    <Button variant="ghost" size="icon-sm" disabled={readOnly} aria-label={t('settings.folders.actions', { folder: folder.name })}>
                                      <Icon icon={MoreHorizontal} size="sm" />
                                    </Button>
                                  </MenuTrigger>
                                  <MenuContent>
                                    <MenuItem onSelect={() => setFolderDialog({ folder })}>
                                      <Icon icon={Pencil} size="sm" />
                                      {t('settings.folders.rename')}
                                    </MenuItem>
                                    <MenuItem className="text-danger" onSelect={() => removeFolder(folder)} data-testid="folder-delete">
                                      <Icon icon={Trash2} size="sm" />
                                      {t('settings.folders.delete')}
                                    </MenuItem>
                                  </MenuContent>
                                </Menu>
                              </>
                            )}
                          </div>
                        </TableCell>
                      </TableRow>
                    );
                  })}
                </TableBody>
              </Table>
            )}
          </SettingsList>
        </TabsContent>
      </Tabs>

      <FieldDialog
        open={editing !== null}
        kind={kind}
        field={editing?.field ?? null}
        folderId={editing?.folderId ?? null}
        fields={fields}
        folders={folders}
        onClose={() => setEditing(null)}
      />
      <FolderDialog open={folderDialog !== null} kind={kind} folder={folderDialog?.folder ?? null} onClose={() => setFolderDialog(null)} />
      <DeleteFieldsDialog
        fields={deleting}
        onClose={(deleted) => {
          if (deleted) setSelected(new Set());
          setDeleting([]);
        }}
      />
    </SettingsSection>
  );
}
