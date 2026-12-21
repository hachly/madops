// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger } from '@mados/ui';
import { ChevronRight, Ellipsis, Folder, FolderInput } from 'lucide-react';
import type { ReactNode } from 'react';
import { useApp } from '../app-context.tsx';

export interface FolderNode {
  id: string;
  name: string;
  parentId: string | null;
}

export function folderPath<F extends FolderNode>(folders: readonly F[], id: string | null): F[] {
  const path: F[] = [];
  const seen = new Set<string>();
  for (let f = folders.find((x) => x.id === id); f && !seen.has(f.id); f = folders.find((x) => x.id === f?.parentId)) {
    seen.add(f.id);
    path.unshift(f);
  }
  return path;
}

export function FolderPath({ path, top, onOpen, testId }: { path: readonly FolderNode[]; top: string; onOpen: (id: string | null) => void; testId: string }) {
  const { t } = useApp();
  const last = path[path.length - 1];
  if (!last) return null;
  return (
    <nav aria-label={t('records.folders.path')} className="flex flex-wrap items-center gap-1 text-small" data-testid={testId}>
      <button type="button" className="text-text-accent hover:underline" onClick={() => onOpen(null)}>
        {top}
      </button>
      {path.map((f) => (
        <span key={f.id} className="flex items-center gap-1">
          <Icon icon={ChevronRight} size="xs" className="text-text-muted rtl:-scale-x-100" />
          {f.id === last.id ? (
            <span className="text-text" aria-current="location">
              {f.name}
            </span>
          ) : (
            <button type="button" className="text-text-accent hover:underline" onClick={() => onOpen(f.id)}>
              {f.name}
            </button>
          )}
        </span>
      ))}
    </nav>
  );
}

export function FolderNameForm({ value, onChange, onSave, onCancel, testId }: { value: string; onChange: (v: string) => void; onSave: () => void; onCancel: () => void; testId: string }) {
  const { t } = useApp();
  return (
    <form
      className="flex items-center gap-1"
      onSubmit={(e) => {
        e.preventDefault();
        if (value.trim()) onSave();
      }}
    >
      <Input autoFocus aria-label={t('records.folders.name')} placeholder={t('records.folders.name')} value={value} onChange={(e) => onChange(e.target.value)} data-testid={`${testId}-name`} />
      <Button size="sm" type="submit" disabled={!value.trim()} data-testid={`${testId}-save`}>
        {t('records.folders.save')}
      </Button>
      <Button size="sm" variant="ghost" onClick={onCancel}>
        {t('records.cancel')}
      </Button>
    </form>
  );
}

export function FolderItem({ folder, onOpen, onRename, onDelete, deleteLabel, testId, children }: {
  folder: FolderNode;
  onOpen: () => void;
  onRename: (() => void) | null;
  onDelete: (() => void) | null;
  deleteLabel: string;
  testId: string;
  children?: ReactNode;
}) {
  const { t } = useApp();
  return (
    <>
      <Icon icon={Folder} size="sm" className="shrink-0 text-text-muted" />
      <button type="button" className="min-w-0 flex-1 truncate text-start text-body text-text hover:underline" onClick={onOpen} data-testid={`${testId}-open`}>
        {folder.name}
      </button>
      {children}
      {onRename || onDelete ? (
        <Menu>
          <MenuTrigger asChild>
            <Button size="icon-sm" variant="ghost" aria-label={t('records.folders.menu', { name: folder.name })} data-testid={`${testId}-menu`}>
              <Icon icon={Ellipsis} size="sm" />
            </Button>
          </MenuTrigger>
          <MenuContent align="end">
            {onRename ? (
              <MenuItem onSelect={onRename} data-testid={`${testId}-rename`}>
                {t('records.folders.rename')}
              </MenuItem>
            ) : null}
            {onDelete ? (
              <MenuItem onSelect={onDelete} data-testid={`${testId}-delete`}>
                {deleteLabel}
              </MenuItem>
            ) : null}
          </MenuContent>
        </Menu>
      ) : null}
    </>
  );
}

export function MoveMenu({ folders, at, label, top, onMove, testId }: { folders: readonly FolderNode[]; at: string | null; label: string; top: string; onMove: (folderId: string | null) => void; testId: string }) {
  if (folders.length === 0) return null;
  return (
    <Menu>
      <MenuTrigger asChild>
        <Button size="icon-sm" variant="ghost" aria-label={label} data-testid={testId}>
          <Icon icon={FolderInput} size="sm" />
        </Button>
      </MenuTrigger>
      <MenuContent align="end" className="max-h-72 overflow-y-auto">
        {at !== null ? (
          <MenuItem onSelect={() => onMove(null)} data-testid={`${testId}-top`}>
            {top}
          </MenuItem>
        ) : null}
        {folders
          .filter((f) => f.id !== at)
          .map((f) => (
            <MenuItem key={f.id} onSelect={() => onMove(f.id)} data-testid={`${testId}-to`}>
              {folderPath(folders, f.id)
                .map((p) => p.name)
                .join(' / ')}
            </MenuItem>
          ))}
      </MenuContent>
    </Menu>
  );
}
