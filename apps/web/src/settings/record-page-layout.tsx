// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Mono, Skeleton, Switch } from '@mados/ui';
import { ArrowDown, ArrowUp, RotateCcw } from 'lucide-react';
import type { ReactNode } from 'react';
import { ReadCache, useApi, useNamedToolQuery, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { FieldFolder } from '../records/types.ts';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from './access.tsx';
import { useMoveFolder } from './custom-fields.tsx';
import { SettingsCard, SettingsColumns, SettingsSection } from './section.tsx';

interface Layout {
  folders: { id: string; hidden: boolean }[];
  saved: boolean;
}

function FolderLine({ folder, count, children }: { folder: FieldFolder; count: number; children: ReactNode }) {
  const { t, format } = useApp();
  return (
    <li className="flex min-h-12 items-center justify-between gap-3 px-6 py-2" data-testid={`layout-folder-${folder.name}`}>
      <span className="flex min-w-0 items-center gap-2 text-body text-text">
        <span className="truncate">{folder.name}</span>
        <Mono className="text-mono-meta text-text-muted">{t('settings.layout.fieldCount', { count: format.number(count) })}</Mono>
      </span>
      <span className="flex shrink-0 items-center gap-1">{children}</span>
    </li>
  );
}

export function RecordPageLayoutSection({ kind, module }: { kind: string; module: 'contacts' }) {
  const { t } = useApp();
  const api = useApi();
  const fieldsQuery = useToolQuery('custom-fields.list', { kind });
  const layout = useNamedToolQuery<Layout>(`${module}.layout.get`, {});
  const { refused } = useSettingsAccess();
  const { change } = useSettingsChange();
  const folders = fieldsQuery.data?.folders ?? [];
  const fields = fieldsQuery.data?.fields ?? [];
  const move = useMoveFolder(folders);
  const movable = folders.filter((f) => !f.isDefault);
  const countOf = (id: string) => fields.filter((f) => f.folderId === id).length;

  const mine = (layout.data?.folders ?? []).map((entry) => ({ entry, folder: folders.find((f) => f.id === entry.id) })).filter((x): x is { entry: Layout['folders'][number]; folder: FieldFolder } => x.folder !== undefined);
  const key = ReadCache.key(`${module}.layout.get`, {});

  const saveLayout = (next: { id: string; hidden: boolean }[], done: string) => {
    const before = layout.data;
    if (before) api.cache.set(key, { ...before, folders: next });
    void change({
      tool: `${module}.layout.set`,
      input: { folders: next },
      manage: false,
      done: () => done,
      refresh: [`${module}.layout.get`],
      apply: (saved) => api.cache.set(key, saved),
    }).then((result) => {
      if (!result.ok && before) api.cache.set(key, before);
    });
  };

  const current = mine.map(({ entry }) => ({ id: entry.id, hidden: entry.hidden }));
  const moveMine = (index: number, by: -1 | 1) => {
    const next = [...current];
    const [item] = next.splice(index, 1);
    if (!item) return;
    next.splice(index + by, 0, item);
    const name = mine[index]?.folder.name ?? '';
    saveLayout(next, t('settings.layout.moved', { folder: name }));
  };

  return (
    <SettingsSection data-testid="settings-record-page">
      <SectionHeader title={t('settings.section.record-page')} />
      {fieldsQuery.error ? <ReadError error={fieldsQuery.error} onRetry={() => void fieldsQuery.refresh()} /> : null}
      {layout.error ? <ReadError error={layout.error} onRetry={() => void layout.refresh()} /> : null}

      <SettingsColumns>
        <SettingsCard
          title={t('settings.layout.mine')}
          data-testid="layout-mine"
          aside={
            <Button variant="ghost" size="sm" disabled={!layout.data?.saved} onClick={() => saveLayout([], t('settings.layout.reset'))} data-testid="layout-reset">
              <Icon icon={RotateCcw} size="sm" />
              {t('settings.layout.useDefault')}
            </Button>
          }
        >
          {layout.loading || fieldsQuery.loading ? (
            <Skeleton className="m-6 h-20" />
          ) : (
            <ol className="flex flex-col divide-y divide-border py-2">
              {mine.map(({ entry, folder }, index) => (
                <FolderLine key={folder.id} folder={folder} count={countOf(folder.id)}>
                  <label htmlFor={`show-${folder.id}`} className="flex items-center gap-2 pe-2 text-small text-text-muted">
                    {t('settings.layout.show')}
                    <Switch
                      id={`show-${folder.id}`}
                      checked={!entry.hidden}
                      aria-label={t('settings.layout.showFolder', { folder: folder.name })}
                      onCheckedChange={(on) =>
                        saveLayout(
                          current.map((f) => (f.id === folder.id ? { ...f, hidden: !on } : f)),
                          on ? t('settings.layout.shown', { folder: folder.name }) : t('settings.layout.hidden', { folder: folder.name }),
                        )
                      }
                    />
                  </label>
                  <Button variant="ghost" size="icon-sm" disabled={index === 0} aria-label={t('settings.folders.moveUp', { folder: folder.name })} onClick={() => moveMine(index, -1)}>
                    <Icon icon={ArrowUp} size="sm" />
                  </Button>
                  <Button variant="ghost" size="icon-sm" disabled={index === mine.length - 1} aria-label={t('settings.folders.moveDown', { folder: folder.name })} onClick={() => moveMine(index, 1)}>
                    <Icon icon={ArrowDown} size="sm" />
                  </Button>
                </FolderLine>
              ))}
            </ol>
          )}
        </SettingsCard>

        <SettingsCard title={t('settings.layout.default')} data-testid="layout-default">
          <div className="px-6 pt-4 empty:hidden">
            <ReadOnlyNotice />
          </div>
          {fieldsQuery.loading ? (
            <Skeleton className="m-6 h-20" />
          ) : (
            <ol className="flex flex-col divide-y divide-border py-2">
              {folders.map((folder) => {
                const index = movable.findIndex((f) => f.id === folder.id);
                return (
                  <FolderLine key={folder.id} folder={folder} count={countOf(folder.id)}>
                    {folder.isDefault ? (
                      <span className="text-small text-text-muted">{t('settings.layout.alwaysFirst')}</span>
                    ) : (
                      <>
                        <Button variant="ghost" size="icon-sm" disabled={refused !== null || index <= 0} aria-label={t('settings.folders.moveUp', { folder: folder.name })} onClick={() => void move(folder, -1)}>
                          <Icon icon={ArrowUp} size="sm" />
                        </Button>
                        <Button
                          variant="ghost"
                          size="icon-sm"
                          disabled={refused !== null || index === movable.length - 1}
                          aria-label={t('settings.folders.moveDown', { folder: folder.name })}
                          onClick={() => void move(folder, 1)}
                          data-testid={`default-down-${folder.name}`}
                        >
                          <Icon icon={ArrowDown} size="sm" />
                        </Button>
                      </>
                    )}
                  </FolderLine>
                );
              })}
            </ol>
          )}
        </SettingsCard>
      </SettingsColumns>
    </SettingsSection>
  );
}
