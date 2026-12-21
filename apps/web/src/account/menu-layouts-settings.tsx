// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Checkbox, EmptyState, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, fold } from '@mados/ui';
import { LayoutList, MoreHorizontal, PanelLeft } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useBoot } from '../api/boot.ts';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { Pager, useCursorPages } from '../money/payments/list-parts.tsx';
import { ReadOnlyNotice, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { FormDialog, Loaded } from './parts.tsx';

type Layout = ToolOutput<'menu.layouts.list'>['layouts'][number];
const READS = ['menu.layouts.list', 'menu.layout.get'] as const;

export function MenuLayoutsSection() {
  const { t } = useApp();
  const layouts = useToolQuery('menu.layouts.list', {});
  const boot = useBoot();
  const { change } = useSettingsChange();
  const [applying, setApplying] = useState<Layout | 'default' | null>(null);
  const [renaming, setRenaming] = useState<Layout | null>(null);
  const [name, setName] = useState('');
  const [chosen, setChosen] = useState<ReadonlySet<string>>(new Set());
  const [filter, setFilter] = useState('');

  const live = boot.data?.may.includes('clients.list') ? boot.data.session.subAccounts : [];
  const names = new Map(live.map((c) => [c.id, c.name]));
  const assigned = new Map((layouts.data?.layouts ?? []).flatMap((l) => l.subAccountIds.map((id) => [id, l.id] as const)));
  const onDefault = live.filter((c) => !assigned.has(c.id));
  const targetId = applying && applying !== 'default' ? applying.id : null;
  const alreadyAssigned = (id: string) => (assigned.get(id) ?? null) === targetId;
  const moves = [...chosen].filter((id) => names.has(id) && !alreadyAssigned(id));
  const pages = useCursorPages(JSON.stringify([applying === null ? null : targetId ?? 'default', filter]));
  const offset = Number(pages.cursor ?? 0);
  const query = fold(filter.trim());
  const matches = applying ? live.filter((c) => !query || fold(c.name).includes(query)) : [];
  const pageSize = 50;

  const openApply = (target: Layout | 'default') => {
    setChosen(new Set());
    setFilter('');
    setApplying(target);
  };

  const row = (key: string, title: string, names: string[], actions: ReactNode) => (
    <div key={key} className="flex items-center gap-3 border-b border-border px-4 py-3 last:border-b-0" data-layout-row={key}>
      <Icon icon={LayoutList} className="shrink-0 text-text-muted" />
      <div className="min-w-0 flex-1">
        <p className="truncate text-body-medium text-text">{title}</p>
        <p className="truncate text-small text-text-muted">{names.length === 0 ? t('menuLayouts.none') : names.join(', ')}</p>
      </div>
      <Badge>{t('menuLayouts.count', { count: names.length })}</Badge>
      {actions}
    </div>
  );

  return (
    <div className="flex flex-col gap-4" data-testid="menu-layouts-settings">
      <SectionHeader title={t('settings.section.menu-layouts')} description={t('settings.section.menu-layouts.description')} />
      <ReadOnlyNotice />
      <Loaded query={layouts}>
        {(data) => (
          <Card className="p-0">
            {row(
              'default',
              t('shell.menu.defaultLayout'),
              onDefault.map((c) => c.name),
              <Button size="sm" onClick={() => openApply('default')} data-testid="menu-layout-apply-default">
                {t('menuLayouts.apply')}
              </Button>,
            )}
            {data.layouts.length === 0 ? (
              <div className="px-4 py-6">
                <EmptyState icon={PanelLeft} title={t('menuLayouts.empty')} />
              </div>
            ) : null}
            {data.layouts.map((l) =>
              row(
                l.id,
                l.name,
                l.subAccountIds.flatMap((id) => names.get(id) ?? []),
                <div className="flex items-center gap-1">
                  <Button size="sm" onClick={() => openApply(l)} data-testid={`menu-layout-apply-${l.id}`}>
                    {t('menuLayouts.apply')}
                  </Button>
                  <Menu>
                    <MenuTrigger asChild>
                      <Button variant="ghost" size="icon-sm" aria-label={t('shell.menu.options', { name: l.name })}>
                        <Icon icon={MoreHorizontal} size="sm" />
                      </Button>
                    </MenuTrigger>
                    <MenuContent>
                      <MenuItem
                        onSelect={() => {
                          setName(l.name);
                          setRenaming(l);
                        }}
                      >
                        {t('shell.menu.rename')}
                      </MenuItem>
                      <MenuItem
                        className="text-danger"
                        onSelect={() => void change({ tool: 'menu.layouts.delete', input: { id: l.id }, refresh: READS, done: () => t('menuLayouts.deleted', { name: l.name }) })}
                      >
                        {t('menuLayouts.delete')}
                      </MenuItem>
                    </MenuContent>
                  </Menu>
                </div>,
              ),
            )}
          </Card>
        )}
      </Loaded>
      <FormDialog
        open={applying !== null}
        onClose={() => setApplying(null)}
        title={t('menuLayouts.applyTitle', { name: applying === 'default' ? t('shell.menu.defaultLayout') : (applying?.name ?? '') })}
        submit={t('menuLayouts.apply')}
        disabled={moves.length === 0}
        fields={['subAccountIds']}
        testId="menu-layout-apply"
        onSubmit={async () => {
          if (applying === null) return null;
          const result = await change({
            tool: 'menu.layouts.assign',
            input: { layoutId: targetId, subAccountIds: moves },
            refresh: READS,
            done: () => t('menuLayouts.applied', { count: moves.length }),
          });
          return result.ok ? null : result.error;
        }}
      >
        {(error) => (
          <div className="flex flex-col gap-2">
            <Input value={filter} onChange={(e) => setFilter(e.target.value)} placeholder={t('menuLayouts.find')} aria-label={t('menuLayouts.find')} />
            <div className="flex max-h-80 flex-col overflow-y-auto rounded-md border border-border">
              {matches.slice(offset, offset + pageSize).map((c) => (
                <label key={c.id} className="flex items-center gap-2 border-b border-border px-3 py-2 text-body text-text last:border-b-0">
                  <Checkbox
                    checked={alreadyAssigned(c.id) || chosen.has(c.id)}
                    disabled={alreadyAssigned(c.id)}
                    onCheckedChange={(on) =>
                      setChosen((was) => {
                        const next = new Set(was);
                        if (on === true) next.add(c.id);
                        else next.delete(c.id);
                        return next;
                      })
                    }
                    data-testid={`menu-layout-client-${c.id}`}
                  />
                  <span className="min-w-0 flex-1 truncate">{c.name}</span>
                </label>
              ))}
            </div>
            <Pager page={pages.page} nextCursor={offset + pageSize < matches.length ? String(offset + pageSize) : null} onNext={pages.next} onPrevious={pages.previous} testId="menu-layout-business-pages" />
            {error?.fieldMessage('subAccountIds') ? <p className="text-small text-danger">{error.fieldMessage('subAccountIds')}</p> : null}
          </div>
        )}
      </FormDialog>
      <FormDialog
        open={renaming !== null}
        onClose={() => setRenaming(null)}
        title={t('shell.menu.rename')}
        submit={t('shell.menu.done')}
        disabled={name.trim() === ''}
        fields={['name']}
        testId="menu-layout-rename"
        onSubmit={async () => {
          if (!renaming) return null;
          const result = await change({ tool: 'menu.layouts.update', input: { id: renaming.id, name: name.trim() }, refresh: READS, done: () => t('shell.menu.saved') });
          return result.ok ? null : result.error;
        }}
      >
        {(error) => (
          <div className="flex flex-col gap-1">
            <Input value={name} maxLength={40} onChange={(e) => setName(e.target.value)} aria-label={t('shell.menu.layoutName')} autoFocus />
            {error?.fieldMessage('name') ? <p className="text-small text-danger">{error.fieldMessage('name')}</p> : null}
          </div>
        )}
      </FormDialog>
    </div>
  );
}
