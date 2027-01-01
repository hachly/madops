// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, Mono, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { useNavigate } from '@tanstack/react-router';
import { CalendarDays, Copy, Folder, FolderInput, FolderPlus, Mail, MoreHorizontal, Pencil, Search, Trash2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ReadState, useAct } from '../money/common.tsx';
import { ApprovalBadge, EmailStatusBadge, useZone, useZonedFormat } from './common.tsx';
import { EMAIL_STATUS_FILTERS, type EmailStatusFilter } from './search.ts';
import { CAMPAIGN_READS } from './types.ts';

type Item = ToolOutput<'email-campaigns.list'>['campaigns'][number];
type FolderRow = ToolOutput<'email-campaigns.folders.list'>['folders'][number];

const ALL = 'all';
const NONE = 'none';
export const EMAIL_LIST_READS = [...CAMPAIGN_READS, 'email-campaigns.list', 'email-campaigns.folders.list'] as const;

export interface EmailListSearch {
  status?: EmailStatusFilter | undefined;
  q?: string | undefined;
  folder?: string | undefined;
}

export function EmailCampaignList({ subAccountId, search, set, onCalendar }: { subAccountId: string; search: EmailListSearch; set: (change: EmailListSearch) => void; onCalendar: () => void }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const api = useApi();
  const zone = useZone();
  const zf = useZonedFormat(zone);
  const act = useAct();
  const [typed, setTyped] = useState(search.q ?? '');
  useEffect(() => setTyped(search.q ?? ''), [search.q]);
  const folders = useToolQuery('email-campaigns.folders.list', {});
  const input = { ...(search.status ? { statuses: [search.status] } : {}), ...(search.q ? { q: search.q } : {}), ...(search.folder ? { folderId: search.folder } : {}) };
  const list = useToolQuery('email-campaigns.list', input);
  const [more, setMore] = useState<{ key: string; items: Item[]; cursor: string | null }>({ key: '', items: [], cursor: null });
  const key = JSON.stringify(input);
  const extra = more.key === key ? more : { key, items: [], cursor: null };
  const nextCursor = extra.items.length ? extra.cursor : (list.data?.nextCursor ?? null);
  const [loading, setLoading] = useState(false);
  const loadMore = async () => {
    if (!nextCursor) return;
    setLoading(true);
    try {
      const page = await api.call('email-campaigns.list', { ...input, cursor: nextCursor });
      setMore({ key, items: [...extra.items, ...page.campaigns], cursor: page.nextCursor });
    } finally {
      setLoading(false);
    }
  };
  const [moving, setMoving] = useState<Item | null>(null);
  const [naming, setNaming] = useState<Naming | null>(null);
  const folderList = folders.data?.folders ?? [];
  const chosen = folderList.find((f) => f.id === search.folder) ?? null;
  const folderName = (id: string | null) => (id === null ? null : (folderList.find((f) => f.id === id)?.name ?? null));
  const open = (id: string) => void navigate({ to: '/s/$subAccountId/marketing/emails/$campaignId', params: { subAccountId, campaignId: id } });
  const duplicate = (item: Item) =>
    void act({
      tool: 'email-campaigns.duplicate',
      input: { id: item.id },
      done: () => t('marketing.emails.duplicated'),
      refresh: [...EMAIL_LIST_READS],
    }).then((made) => (made ? open(made.id) : undefined));
  const deleteFolder = (folder: FolderRow) =>
    void act({ tool: 'email-campaigns.folders.delete', input: { id: folder.id }, done: () => t('marketing.emails.folderDeleted', { name: folder.name }), refresh: [...EMAIL_LIST_READS] }).then((done) => (done ? set({ folder: undefined }) : undefined));

  return (
    <div className="flex flex-col gap-3" data-testid="email-campaigns">
      <div className="flex flex-wrap items-center gap-2" role="toolbar" aria-label={t('marketing.filters')}>
        <form
          className="relative w-full sm:w-72"
          onSubmit={(e) => {
            e.preventDefault();
            set({ q: typed.trim() || undefined });
          }}
        >
          <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
          <Input type="search" className="ps-8" aria-label={t('marketing.emails.search')} placeholder={t('marketing.emails.search')} value={typed} onChange={(e) => setTyped(e.target.value)} data-testid="emails-search" />
        </form>
        <Select value={search.status ?? ALL} onValueChange={(v) => set({ status: v === ALL ? undefined : (v as EmailStatusFilter) })}>
          <SelectTrigger className="w-44" aria-label={t('marketing.statusFilter')} data-testid="emails-status">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>{t('marketing.anyStatus')}</SelectItem>
            {EMAIL_STATUS_FILTERS.map((s) => (
              <SelectItem key={s} value={s}>
                {t(`marketing.status.${s}` as MessageKey)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Select value={search.folder ?? ALL} onValueChange={(v) => set({ folder: v === ALL ? undefined : v })}>
          <SelectTrigger className="w-48" aria-label={t('marketing.emails.folderFilter')} data-testid="emails-folder">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>{t('marketing.emails.allFolders')}</SelectItem>
            <SelectItem value={NONE}>{t('marketing.emails.noFolder', { count: folders.data?.unfiled ?? 0 })}</SelectItem>
            {folderList.map((f) => (
              <SelectItem key={f.id} value={f.id}>
                {t('marketing.emails.folderCount', { name: f.name, count: f.campaigns })}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Button variant="ghost" onClick={() => setNaming({ folder: null })} data-testid="emails-new-folder">
          <Icon icon={FolderPlus} size="sm" />
          {t('marketing.emails.newFolder')}
        </Button>
        {chosen ? (
          <Menu>
            <MenuTrigger asChild>
              <Button size="icon-sm" variant="ghost" aria-label={t('marketing.emails.folderActions', { name: chosen.name })} data-testid="emails-folder-menu">
                <Icon icon={MoreHorizontal} size="sm" />
              </Button>
            </MenuTrigger>
            <MenuContent>
              <MenuItem onSelect={() => setNaming({ folder: chosen })}>
                <Icon icon={Pencil} size="sm" />
                {t('marketing.emails.renameFolder')}
              </MenuItem>
              <MenuItem onSelect={() => deleteFolder(chosen)} data-testid="emails-delete-folder">
                <Icon icon={Trash2} size="sm" />
                {t('marketing.emails.deleteFolder')}
              </MenuItem>
            </MenuContent>
          </Menu>
        ) : null}
        <Button variant="ghost" className="ms-auto" onClick={onCalendar} data-testid="view-calendar">
          <Icon icon={CalendarDays} size="sm" />
          <span className="max-md:sr-only">{t('marketing.view.calendar')}</span>
        </Button>
      </div>
      <ReadState
        query={list}
        empty={(d) => d.campaigns.length === 0}
        icon={Mail}
        emptyTitle={search.status || search.q || search.folder ? t('marketing.emails.noneFound') : t('marketing.emails.empty')}
        testId="email-campaigns-list"
      >
        {(d) => {
          const items = [...d.campaigns, ...extra.items];
          return (
            <>
              <Table data-testid="email-campaigns-table">
                <TableHeader>
                  <TableRow>
                    <TableHead className="w-full">{t('marketing.col.campaign')}</TableHead>
                    <TableHead>{t('marketing.col.status')}</TableHead>
                    <TableHead className="max-md:hidden">{t('marketing.emails.folder')}</TableHead>
                    <TableHead className="max-md:hidden">{t('marketing.col.when')}</TableHead>
                    <TableHead className="max-lg:hidden">{t('marketing.emails.updated')}</TableHead>
                    <TableHead className="w-10">
                      <span className="sr-only">{t('marketing.emails.actions')}</span>
                    </TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {items.map((item) => (
                    <TableRow
                      key={item.id}
                      tabIndex={0}
                      className="cursor-pointer"
                      onClick={() => open(item.id)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter') open(item.id);
                      }}
                      data-testid={`email-row-${item.id}`}
                    >
                      <TableCell className="w-full max-w-0">
                        <span className="flex min-w-0 flex-col">
                          <span className="truncate text-text">{item.name || t('marketing.untitled')}</span>
                          <span className="truncate text-small text-text-muted">{item.subject}</span>
                        </span>
                      </TableCell>
                      <TableCell>
                        <span className="flex flex-wrap items-center gap-1">
                          <EmailStatusBadge item={item} />
                          {item.status !== 'waiting-approval' ? <ApprovalBadge approval={item.approval} /> : null}
                        </span>
                      </TableCell>
                      <TableCell className="whitespace-nowrap text-text-muted max-md:hidden">
                        {folderName(item.folderId) ? (
                          <span className="flex items-center gap-1">
                            <Icon icon={Folder} size="sm" />
                            {folderName(item.folderId)}
                          </span>
                        ) : null}
                      </TableCell>
                      <TableCell className="whitespace-nowrap max-md:hidden">{item.scheduledAt ? <Mono>{zf.dateTime(new Date(item.scheduledAt))}</Mono> : null}</TableCell>
                      <TableCell className="whitespace-nowrap max-lg:hidden">
                        <Mono>{zf.dateTime(new Date(item.updatedAt))}</Mono>
                      </TableCell>
                      <TableCell onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
                        <Menu>
                          <MenuTrigger asChild>
                            <Button size="icon-sm" variant="ghost" aria-label={t('marketing.emails.rowActions', { name: item.name })} data-testid={`email-row-menu-${item.id}`}>
                              <Icon icon={MoreHorizontal} size="sm" />
                            </Button>
                          </MenuTrigger>
                          <MenuContent>
                            <MenuItem onSelect={() => duplicate(item)} data-testid={`email-duplicate-${item.id}`}>
                              <Icon icon={Copy} size="sm" />
                              {t('marketing.emails.duplicate')}
                            </MenuItem>
                            <MenuItem onSelect={() => setNaming({ folder: null, campaign: item })} data-testid={`email-rename-${item.id}`}>
                              <Icon icon={Pencil} size="sm" />
                              {t('marketing.emails.rename')}
                            </MenuItem>
                            <MenuItem onSelect={() => setMoving(item)} data-testid={`email-move-${item.id}`}>
                              <Icon icon={FolderInput} size="sm" />
                              {t('marketing.emails.moveToFolder')}
                            </MenuItem>
                          </MenuContent>
                        </Menu>
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
              {nextCursor ? (
                <Button className="self-center" disabled={loading} onClick={() => void loadMore()} data-testid="emails-more">
                  {t('marketing.emails.more')}
                </Button>
              ) : null}
            </>
          );
        }}
      </ReadState>
      <MoveDialog item={moving} folders={folderList} onClose={() => setMoving(null)} />
      <FolderDialog naming={naming} onClose={() => setNaming(null)} />
    </div>
  );
}

function MoveDialog({ item, folders, onClose }: { item: Item | null; folders: FolderRow[]; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [folder, setFolder] = useState<string>(NONE);
  useEffect(() => setFolder(item?.folderId ?? NONE), [item]);
  const move = async () => {
    if (!item) return;
    const done = await act({ tool: 'email-campaigns.move', input: { ids: [item.id], folderId: folder === NONE ? null : folder }, done: () => t('marketing.emails.moved'), refresh: [...EMAIL_LIST_READS] });
    if (done) onClose();
  };
  return (
    <Dialog open={item !== null} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('marketing.emails.moveToFolder')} {...(item ? { description: item.name } : {})} closeLabel={t('shell.close')} data-testid="email-move-dialog">
        <div className="flex flex-col gap-3">
          <FieldRow label={t('marketing.emails.folder')} htmlFor="email-move-folder">
            <Select value={folder} onValueChange={setFolder}>
              <SelectTrigger id="email-move-folder" data-testid="email-move-folder">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={NONE}>{t('marketing.emails.topLevel')}</SelectItem>
                {folders.map((f) => (
                  <SelectItem key={f.id} value={f.id}>
                    {f.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" onClick={() => void move()} data-testid="email-move-submit">
              {t('marketing.emails.move')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

type Naming = { folder: FolderRow | null; campaign?: Item };

function FolderDialog({ naming, onClose }: { naming: Naming | null; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [name, setName] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  useEffect(() => {
    setName(naming?.campaign?.name ?? naming?.folder?.name ?? '');
    setError(null);
  }, [naming]);
  const fail = (e: ToolCallError) => {
    setError(e);
    return true;
  };
  const save = async () => {
    const folder = naming?.folder ?? null;
    const campaign = naming?.campaign;
    const done = campaign
      ? await act({ tool: 'email-campaigns.update', input: { id: campaign.id, name: name.trim() }, done: () => t('marketing.emails.renamed'), refresh: [...EMAIL_LIST_READS], onError: fail })
      : folder === null
        ? await act({ tool: 'email-campaigns.folders.create', input: { name: name.trim() }, done: () => t('marketing.emails.folderAdded'), refresh: [...EMAIL_LIST_READS], onError: fail })
        : await act({ tool: 'email-campaigns.folders.update', input: { id: folder.id, name: name.trim() }, done: () => t('marketing.emails.folderRenamed'), refresh: [...EMAIL_LIST_READS], onError: fail });
    if (done) onClose();
  };
  return (
    <Dialog open={naming !== null} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={naming?.campaign ? t('marketing.emails.rename') : naming?.folder ? t('marketing.emails.renameFolder') : t('marketing.emails.newFolder')} closeLabel={t('shell.close')} data-testid="email-folder-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          <FieldRow label={naming?.campaign ? t('marketing.emails.campaignName') : t('marketing.emails.folderName')} htmlFor="email-folder-name" error={error ? (error.fieldMessage('name') ?? error.message) : null}>
            <Input id="email-folder-name" autoFocus value={name} maxLength={naming?.campaign ? 200 : 100} onChange={(e) => setName(e.target.value)} data-testid="email-folder-name" />
          </FieldRow>
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" type="button" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={!name.trim()} data-testid="email-folder-save">
              {naming?.campaign ? t('marketing.emails.saveName') : t('marketing.emails.saveFolder')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
