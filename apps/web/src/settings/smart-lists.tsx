// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, EmptyState, FieldRow, Icon, Input, Mono, Notice, Skeleton, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Tag } from '@mados/ui';
import { ListChecks, Pencil, Share2, Trash2, X } from 'lucide-react';
import { useEffect, useState, type ReactNode } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { ReadError, SectionHeader, useSettingsChange } from './access.tsx';
import { SettingsList, SettingsSection } from './section.tsx';
import { PersonName } from '../shared/people.tsx';

type SmartList = ToolOutput<'records.smart-lists.list'>['smartLists'][number];

const REFRESH = ['records.smart-lists.list', 'records.smart-lists.get'] as const;

function Owner({ ownerId }: { ownerId: string }) {
  return <PersonName userId={ownerId} />;
}

function Sharing({ list }: { list: SmartList }) {
  const { t, format } = useApp();
  if (list.sharedWith.subAccount) return <Tag colour="green">{t('settings.smartLists.everyone')}</Tag>;
  if (list.sharedWith.userIds.length) return <Tag colour="blue">{t('settings.smartLists.users', { count: format.number(list.sharedWith.userIds.length) })}</Tag>;
  return <Tag>{t('settings.smartLists.private')}</Tag>;
}

function RenameDialog({ list, onClose }: { list: SmartList | null; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [name, setName] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (list) {
      setName(list.name);
      setError(null);
    }
  }, [list]);

  const save = async () => {
    if (!list) return;
    if (name.trim() === list.name) return onClose();
    setBusy(true);
    const result = await change({
      tool: 'records.smart-lists.save',
      input: { id: list.id, name: name.trim(), kind: list.kind, filter: list.filter, columns: list.columns, sort: list.sort },
      manage: false,
      done: (saved) => t('settings.smartLists.renamed', { list: saved.name }),
      refresh: REFRESH,
      onError: (caught) => {
        setError(caught.fieldMessage('name') ?? caught.message);
        return true;
      },
    });
    setBusy(false);
    if (result.ok) onClose();
  };

  return (
    <Dialog open={list !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('settings.smartLists.rename')} closeLabel={t('shell.close')}>
        <form
          className="flex flex-col gap-1"
          onSubmit={(e) => {
            e.preventDefault();
            if (name.trim()) void save();
          }}
        >
          <FieldRow label={t('records.smartLists.name')} htmlFor="smart-list-rename" error={error}>
            <Input id="smart-list-rename" autoFocus value={name} onChange={(e) => setName(e.target.value)} aria-invalid={error ? true : undefined} />
          </FieldRow>
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={!name.trim() || busy} data-testid="dialog-submit">
              {t('records.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function ShareDialog({ list, onClose }: { list: SmartList | null; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [everyone, setEveryone] = useState(false);
  const [userIds, setUserIds] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (list) {
      setEveryone(list.sharedWith.subAccount);
      setUserIds(list.sharedWith.userIds);
      setError(null);
    }
  }, [list]);

  const save = async () => {
    if (!list) return;
    setBusy(true);
    const result = await change({
      tool: 'records.smart-lists.share',
      input: { id: list.id, userIds, wholeSubAccount: everyone },
      manage: false,
      done: (saved) =>
        saved.sharedWith.subAccount || saved.sharedWith.userIds.length ? t('settings.smartLists.shared', { list: saved.name }) : t('settings.smartLists.madePrivate', { list: saved.name }),
      refresh: REFRESH,
      onError: (caught) => {
        setError(caught.body.fields?.map((f) => f.message).join(' ') ?? caught.message);
        return true;
      },
    });
    setBusy(false);
    if (result.ok) onClose();
  };

  return (
    <Dialog open={list !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('settings.smartLists.share', { list: list?.name ?? '' })} closeLabel={t('shell.close')}>
        <form
          className="flex flex-col gap-3"
          data-testid="share-dialog"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {error ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error} /> : null}
          <label htmlFor="share-everyone" className="flex items-center justify-between gap-3 text-body text-text">
            {t('settings.smartLists.shareEveryone')}
            <Switch id="share-everyone" checked={everyone} onCheckedChange={setEveryone} data-testid="share-everyone" />
          </label>
          <div className="flex flex-col gap-1">
            <span className="text-small text-text-muted">{t('settings.smartLists.sharedUsers')}</span>
            {userIds.length ? (
              <ul className="flex flex-col divide-y divide-border rounded-md border border-border">
                {userIds.map((id) => (
                  <li key={id} className="flex h-row items-center justify-between gap-2 px-3">
                    <span className="flex min-w-0 items-center gap-2 text-body">
                      <Owner ownerId={id} />
                      <Mono className="truncate text-mono-meta text-text-muted">{id}</Mono>
                    </span>
                    <Button variant="ghost" size="icon-sm" aria-label={t('settings.smartLists.unshareUser')} onClick={() => setUserIds((c) => c.filter((x) => x !== id))}>
                      <Icon icon={X} size="sm" />
                    </Button>
                  </li>
                ))}
              </ul>
            ) : (
              <p className="text-small text-text-muted">{t('settings.smartLists.noUsers')}</p>
            )}
          </div>
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={busy} data-testid="dialog-submit">
              {t('records.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function SmartListsSection({ kind, kinds }: { kind: string; kinds?: ReactNode }) {
  const { t } = useApp();
  const query = useToolQuery('records.smart-lists.list', { kind });
  const { change } = useSettingsChange();
  const [renaming, setRenaming] = useState<SmartList | null>(null);
  const [sharing, setSharing] = useState<SmartList | null>(null);
  const lists = query.data?.smartLists ?? [];

  const remove = (list: SmartList) =>
    void change({
      tool: 'records.smart-lists.delete',
      input: { id: list.id },
      manage: false,
      done: () => t('settings.smartLists.deleted', { list: list.name }),
      refresh: REFRESH,
    });

  return (
    <SettingsSection data-testid="settings-smart-lists">
      <SectionHeader title={t('settings.section.smart-lists')} />
      {kinds}
      {query.error ? <ReadError error={query.error} onRetry={() => void query.refresh()} /> : null}
      <SettingsList>
        <Table aria-label={t('settings.section.smart-lists')}>
          <TableHeader>
            <tr>
              <TableHead>{t('records.smartLists.name')}</TableHead>
              <TableHead>{t('settings.smartLists.owner')}</TableHead>
              <TableHead>{t('settings.smartLists.sharedWith')}</TableHead>
              <TableHead className="w-28">
                <span className="sr-only">{t('settings.actions')}</span>
              </TableHead>
            </tr>
          </TableHeader>
          <TableBody>
            {query.loading ? (
              <TableRow>
                <TableCell colSpan={4}>
                  <Skeleton className="w-40" />
                </TableCell>
              </TableRow>
            ) : (
              lists.map((list) => (
                <TableRow key={list.id} data-testid={`settings-smart-list-${list.name}`}>
                  <TableCell className="text-body-medium text-text">{list.name}</TableCell>
                  <TableCell className="text-text-secondary">
                    <Owner ownerId={list.ownerId} />
                  </TableCell>
                  <TableCell>
                    <Sharing list={list} />
                  </TableCell>
                  <TableCell className="w-28">
                    <div className="flex justify-end gap-1">
                      <Button variant="ghost" size="icon-sm" aria-label={t('settings.smartLists.renameOne', { list: list.name })} onClick={() => setRenaming(list)}>
                        <Icon icon={Pencil} size="sm" />
                      </Button>
                      <Button variant="ghost" size="icon-sm" aria-label={t('settings.smartLists.share', { list: list.name })} onClick={() => setSharing(list)} data-testid="share-list">
                        <Icon icon={Share2} size="sm" />
                      </Button>
                      <Button variant="ghost" size="icon-sm" aria-label={t('settings.smartLists.delete', { list: list.name })} onClick={() => remove(list)}>
                        <Icon icon={Trash2} size="sm" />
                      </Button>
                    </div>
                  </TableCell>
                </TableRow>
              ))
            )}
          </TableBody>
        </Table>
        {query.data && lists.length === 0 ? <EmptyState icon={ListChecks} title={t('settings.smartLists.none')} /> : null}
      </SettingsList>
      <RenameDialog list={renaming} onClose={() => setRenaming(null)} />
      <ShareDialog list={sharing} onClose={() => setSharing(null)} />
    </SettingsSection>
  );
}
