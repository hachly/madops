// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, EmptyState, Icon, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Mono, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, cn } from '@mados/ui';
import { Link, Navigate, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { MessagesSquare, MoreHorizontal, Plus, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../money/common.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { ReadNotice } from '../../settings/access.tsx';
import { ChatInsights } from './chat-insights.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { CHAT_READS, typeKey } from './chat-parts.tsx';
import { GetCodeDialog } from './install.tsx';
import { TypeChooser } from './type-chooser.tsx';

const PAGE = 10;

type Listed = ToolOutput<'sites.chat-widgets.list'>['widgets'][number];

export function ChatWidgets({ trash, creating }: { trash: boolean; query: string | undefined; creating: boolean; onCreated: () => void; onCloseCreate: () => void }) {
  const { subAccountId = '' } = useParams({ strict: false });
  return <Navigate to="/s/$subAccountId/sites/chat-widgets" params={{ subAccountId }} search={{ ...(trash ? { trash: true } : {}), ...(creating ? { new: true } : {}) }} replace />;
}

export interface ChatWidgetsSearch {
  trash?: boolean;
  new?: boolean;
}

export function ChatWidgetsScreen() {
  const { subAccountId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId) return <ModulePage module="sites" />;
  return <ChatWidgetsHome key={subAccountId} />;
}

function ChatWidgetsHome() {
  const { t } = useApp();
  const search: ChatWidgetsSearch = useSearch({ strict: false });
  const [tab, setTab] = useState<'library' | 'insights'>('library');
  const [choosing, setChoosing] = useState(search.new === true);
  const [trash, setTrash] = useState(search.trash === true);
  return (
    <div className="flex min-h-full flex-col" data-testid="chat-widgets">
      <div className="flex h-14 shrink-0 items-end gap-6 border-b border-border bg-surface px-4 md:px-6">
        <h2 className="sr-only">{t('sites.chat.title')}</h2>
        <nav className="flex items-end gap-6" aria-label={t('sites.chat.title')}>
          {(['library', 'insights'] as const).map((name) => (
            <button
              key={name}
              type="button"
              aria-current={tab === name ? 'page' : undefined}
              onClick={() => setTab(name)}
              className={cn('-mb-px border-b-2 pb-3.5 text-body-medium', tab === name ? 'border-text text-text' : 'border-transparent text-text-secondary hover:text-text')}
              data-testid={`chat-tab-${name}`}
            >
              {t(`sites.chat.tab.${name}`)}
            </button>
          ))}
        </nav>
        <div className="ms-auto flex items-center gap-2 self-center">
          {tab === 'library' ? (
            <Button size="sm" variant={trash ? 'secondary' : 'ghost'} aria-pressed={trash} onClick={() => setTrash((on) => !on)} data-testid="chat-trash">
              <Icon icon={Trash2} size="sm" />
              {t('sites.list.trash')}
            </Button>
          ) : null}
          <Button variant="primary" onClick={() => setChoosing(true)} data-testid="chat-new">
            <Icon icon={Plus} size="sm" />
            {t('sites.chat.new')}
          </Button>
        </div>
      </div>
      <div className="flex-1 p-4 md:p-6">{tab === 'library' ? <ChatLibrary trash={trash} query={undefined} onNew={() => setChoosing(true)} /> : <ChatInsights />}</div>
      <TypeChooser open={choosing} onClose={() => setChoosing(false)} />
    </div>
  );
}

function ChatLibrary({ trash, query, onNew }: { trash: boolean; query: string | undefined; onNew: () => void }) {
  const { t, format } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const { subAccountId = '' } = useParams({ strict: false });
  const [page, setPage] = useState(0);
  const [coding, setCoding] = useState<Listed | null>(null);
  const list = useToolQuery('sites.chat-widgets.list', { limit: 200, ...(trash ? { trash: true } : {}), ...(query ? { query } : {}) });
  const open = (widgetId: string) => void navigate({ to: '/s/$subAccountId/sites/chat-widgets/$widgetId', params: { subAccountId, widgetId } });
  const widgets = list.data?.widgets ?? [];
  const pages = Math.max(1, Math.ceil(widgets.length / PAGE));
  const at = Math.min(page, pages - 1);
  const shown = widgets.slice(at * PAGE, at * PAGE + PAGE);

  if (list.error && !list.data) return <ReadNotice title={t('sites.list.readError')} error={list.error} />;
  return (
    <section className="flex min-w-0 flex-col" data-testid="chat-library">
      <div className="overflow-x-auto">
        <Table aria-label={t('sites.chat.title')}>
          <TableHeader>
            <tr>
              <TableHead>{t('sites.list.name')}</TableHead>
              <TableHead className="hidden sm:table-cell">{trash ? t('sites.trash.deleted') : t('sites.chat.updatedOn')}</TableHead>
              <TableHead className="hidden md:table-cell">{t('sites.chat.chatType')}</TableHead>
              <TableHead>
                <span className="sr-only">{t('sites.list.actions')}</span>
              </TableHead>
            </tr>
          </TableHeader>
          <TableBody>
            {list.loading ? (
              <tr>
                <td colSpan={4} className="p-3">
                  <Skeleton className="h-row w-full" />
                </td>
              </tr>
            ) : null}
            {shown.map((w) => (
              <TableRow key={w.id} data-testid="widget-row">
                <TableCell className="max-w-0 md:max-w-none">
                  {trash ? (
                    <span className="block truncate">{w.name}</span>
                  ) : (
                    <Link to="/s/$subAccountId/sites/chat-widgets/$widgetId" params={{ subAccountId, widgetId: w.id }} className="block w-full truncate text-start text-body-medium text-text hover:underline" data-testid="widget-open">
                      {w.name}
                    </Link>
                  )}
                </TableCell>
                <TableCell className="hidden sm:table-cell">
                  <Mono className="text-mono-meta">{format.dateTime(new Date(w.deletedAt ?? w.updatedAt))}</Mono>
                </TableCell>
                <TableCell className="hidden md:table-cell">
                  <Badge className="font-sans text-caption-medium text-text-secondary">{t(typeKey(w.type))}</Badge>
                </TableCell>
                <TableCell className="w-10">
                  <Menu>
                    <MenuTrigger asChild>
                      <Button size="icon-sm" variant="ghost" aria-label={t('sites.list.projectActions', { name: w.name })} data-testid="widget-actions">
                        <Icon icon={MoreHorizontal} size="sm" />
                      </Button>
                    </MenuTrigger>
                    <MenuContent>
                      {trash ? (
                        <MenuItem onSelect={() => void act({ tool: 'sites.chat-widgets.restore', input: { id: w.id }, done: () => t('sites.widgets.restored', { name: w.name }), refresh: CHAT_READS })} data-testid="widget-restore">
                          {t('sites.list.restore')}
                        </MenuItem>
                      ) : (
                        <>
                          <MenuItem onSelect={() => open(w.id)}>{t('sites.list.open')}</MenuItem>
                          <MenuItem onSelect={() => setCoding(w)}>{t('sites.chat.getCode')}</MenuItem>
                          <MenuSeparator />
                          <MenuItem className="text-danger" onSelect={() => void act({ tool: 'sites.chat-widgets.delete', input: { id: w.id }, done: () => t('sites.widgets.deleted', { name: w.name }), refresh: CHAT_READS })} data-testid="widget-delete">
                            {t('sites.list.delete')}
                          </MenuItem>
                        </>
                      )}
                    </MenuContent>
                  </Menu>
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </div>
      {list.data && widgets.length === 0 ? (
        <div className="py-10">
          <EmptyState
            icon={trash ? Trash2 : MessagesSquare}
            title={trash ? t('sites.trash.nothing') : t('sites.chat.emptyTitle')}
            action={
              trash ? undefined : (
                <Button variant="primary" onClick={onNew} data-testid="chat-new-empty">
                  <Icon icon={Plus} size="sm" />
                  {t('sites.chat.new')}
                </Button>
              )
            }
          />
        </div>
      ) : null}
      {widgets.length > 0 ? (
        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-border px-3 py-2.5">
          <span className="text-small text-text-secondary" data-testid="chat-paging">
            {t('sites.chat.showing', { from: format.number(at * PAGE + 1), to: format.number(at * PAGE + shown.length), total: format.number(widgets.length) })}
          </span>
          <div className="flex items-center gap-1">
            <Button size="sm" variant="secondary" disabled={at === 0} onClick={() => setPage(at - 1)}>
              {t('sites.chat.previous')}
            </Button>
            <span className="flex size-8 items-center justify-center rounded-md border border-accent text-small-medium text-accent" aria-current="page">
              {format.number(at + 1)}
            </span>
            <Button size="sm" variant="secondary" disabled={at >= pages - 1} onClick={() => setPage(at + 1)}>
              {t('sites.chat.next')}
            </Button>
          </div>
        </div>
      ) : null}
      {coding ? <GetCodeDialog widget={coding} open onClose={() => setCoding(null)} /> : null}
    </section>
  );
}
