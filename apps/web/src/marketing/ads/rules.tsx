// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState, Icon, Menu, MenuContent, MenuItem, MenuTrigger, Notice, Skeleton, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Tag } from '@mados/ui';
import { Gauge, MoreHorizontal, Pencil, Plus, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import type { AdTabProps } from './ad-manager.tsx';
import { AD_READS, AdIf, useAdCan } from './common.tsx';
import { RuleDialog, useRuleValue, type AdRule } from './rules-dialog.tsx';
import { useWholeList } from '../../shared/pages.tsx';

export function RulesTab({ set }: AdTabProps) {
  const { t, format } = useApp();
  const can = useAdCan();
  const act = useAct();
  const valueOf = useRuleValue();
  const rules = useToolQuery('ad-rules.list', {});
  const accounts = useToolQuery('ad-accounts.list', {});
  const all = rules.data?.rules ?? [];
  const levels = new Set(all.filter((r) => r.targetIds.length > 0).map((r) => r.level));
  const campaigns = useWholeList('ad-campaigns.list', 'adCampaigns', levels.has('campaign') ? {} : null);
  const sets = useWholeList('ad-sets.list', 'adSets', levels.has('ad-set') ? {} : null);
  const ads = useWholeList('ads.list', 'ads', levels.has('ad') ? {} : null);
  const [editing, setEditing] = useState<AdRule | 'new' | null>(null);
  const usable = (accounts.data?.adAccounts ?? []).filter((a) => a.status !== 'disconnected');
  const accountOf = (id: string) => accounts.data?.adAccounts.find((a) => a.id === id);

  const nameOf = (level: AdRule['level'], id: string): string | null =>
    (level === 'campaign' ? campaigns.data?.adCampaigns.find((c) => c.id === id)?.name : level === 'ad-set' ? sets.data?.adSets.find((s) => s.id === id)?.name : ads.data?.ads.find((a) => a.id === id)?.name) ?? null;
  const watches = (r: AdRule): string => {
    const what = t(`ads.rules.level.${r.level}` as MessageKey);
    if (r.targetIds.length === 0) return t(`ads.rules.watchesAll.${r.level}` as MessageKey);
    const names = r.targetIds.map((id) => nameOf(r.level, id)).filter((n): n is string => n !== null);
    if (names.length === 0) return t('ads.rules.watchesSome', { what, count: r.targetIds.length });
    const shown = names.slice(0, 2);
    return names.length > 2 ? t('ads.rules.watchesNamedMore', { what, names: shown.join(', '), count: names.length - 2 }) : t('ads.rules.watchesNamed', { what, names: format.list(shown) });
  };
  const lastRun = (r: AdRule): string => {
    if (!r.lastRun) return t('ads.rules.notRun');
    const found = r.lastRun.matched.length === 0 ? t('ads.rules.noneMatched') : t(r.action === 'pause' ? 'ads.rules.matchedPaused' : 'ads.rules.matched', { count: r.lastRun.matched.length, paused: r.lastRun.paused.length });
    return `${format.dateTime(new Date(r.lastRun.at))} · ${found}`;
  };

  const newButton = (
    <AdIf tool="ad-rules.create">
      <Button variant="primary" onClick={() => setEditing('new')} disabled={usable.length === 0} data-testid="ads-rules-new">
        <Icon icon={Plus} size="sm" />
        {t('ads.rules.new')}
      </Button>
    </AdIf>
  );

  return (
    <section className="flex flex-col" data-testid="ads-rules">
      {all.length > 0 ? (
        <div className="flex justify-end p-4 pb-3">{newButton}</div>
      ) : null}
      <div className={all.length > 0 ? 'px-4 pb-4' : 'p-4'}>
        {rules.error && rules.data === undefined ? (
          <Notice
            tone="danger"
            title={t('ads.rules.readError')}
            description={rules.error.message}
            action={
              <Button size="sm" onClick={() => void rules.refresh()} data-testid="ads-rules-retry">
                {t('ads.rules.retry')}
              </Button>
            }
          />
        ) : rules.data === undefined ? (
          <div className="flex flex-col gap-2" aria-busy="true">
            <Skeleton className="h-row w-full" />
            <Skeleton className="h-row w-full" />
          </div>
        ) : all.length === 0 ? (
          <EmptyState
            icon={Gauge}
            title={t('ads.rules.empty')}
            action={
              usable.length === 0 && accounts.data !== undefined ? (
                <Button onClick={() => set({ tab: 'settings' })} data-testid="ads-rules-connect">
                  {t('ads.rules.connectFirst')}
                </Button>
              ) : (
                newButton
              )
            }
            data-testid="ads-rules-empty"
          />
        ) : (
          <div className="overflow-x-auto">
            <Table aria-label={t('ads.tab.rules')}>
              <TableHeader>
                <TableRow>
                  <TableHead>{t('ads.rules.col.name')}</TableHead>
                  <TableHead>{t('ads.rules.col.watches')}</TableHead>
                  <TableHead>{t('ads.rules.col.condition')}</TableHead>
                  <TableHead>{t('ads.rules.col.action')}</TableHead>
                  <TableHead>{t('ads.rules.col.on')}</TableHead>
                  <TableHead>{t('ads.rules.col.lastRun')}</TableHead>
                  <TableHead className="w-12">
                    <span className="sr-only">{t('ads.rules.col.actions')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {all.map((r) => {
                  const account = accountOf(r.adAccountId);
                  const condition = t(`ads.rules.condition.${r.op}` as MessageKey, { metric: t(`ads.rules.metric.${r.metric}` as MessageKey), value: valueOf(r.metric, r.value, account?.currency ?? ''), count: r.days });
                  return (
                    <TableRow key={r.id} className="h-auto" data-testid={`ads-rule-${r.name}`}>
                      <TableCell className="py-2">
                        <div className="flex min-w-0 flex-col">
                          <button type="button" className="truncate text-start text-body-medium text-text hover:text-text-accent" onClick={() => setEditing(r)} data-testid={`ads-rule-open-${r.name}`}>
                            {r.name}
                          </button>
                          <span className="truncate text-small text-text-muted">{account ? `${account.name} · ${account.networkLabel}` : ''}</span>
                        </div>
                      </TableCell>
                      <TableCell className="py-2" title={watches(r)}>
                        <span className="line-clamp-2 whitespace-normal">{watches(r)}</span>
                      </TableCell>
                      <TableCell className="py-2" title={condition}>
                        <span className="line-clamp-2 whitespace-normal">{condition}</span>
                      </TableCell>
                      <TableCell>
                        <Tag colour={r.action === 'pause' ? 'orange' : 'blue'}>{t(`ads.rules.does.${r.action}` as MessageKey)}</Tag>
                      </TableCell>
                      <TableCell>
                        <Switch
                          checked={r.active}
                          disabled={!can('ad-rules.update')}
                          aria-label={t('ads.rules.isOn')}
                          onCheckedChange={(on) => void act({ tool: 'ad-rules.update', input: { id: r.id, active: on }, done: () => t(on ? 'ads.rules.turnedOn' : 'ads.rules.turnedOff', { name: r.name }), refresh: [...AD_READS] })}
                          data-testid={`ads-rule-active-${r.name}`}
                        />
                      </TableCell>
                      <TableCell className="py-2" title={lastRun(r)}>
                        <div className="flex min-w-0 flex-col">
                          <span className="truncate">{lastRun(r)}</span>
                          {r.lastRun?.failed.length ? (
                            <span className="truncate text-small text-danger" title={r.lastRun.failed.map((f) => f.reason).join(' ')}>
                              {t('ads.rules.failed', { count: r.lastRun.failed.length })}
                            </span>
                          ) : null}
                        </div>
                      </TableCell>
                      <TableCell className="text-end">
                        {can('ad-rules.update') ? (
                        <Menu>
                          <MenuTrigger asChild>
                            <Button size="icon-sm" variant="ghost" aria-label={t('ads.rules.more', { name: r.name })} data-testid={`ads-rule-menu-${r.name}`}>
                              <Icon icon={MoreHorizontal} size="sm" />
                            </Button>
                          </MenuTrigger>
                          <MenuContent>
                            <MenuItem onSelect={() => setEditing(r)}>
                              <Icon icon={Pencil} size="sm" />
                              {t('ads.rules.edit')}
                            </MenuItem>
                            <MenuItem
                              className="text-danger"
                              onSelect={() => void act({ tool: 'ad-rules.update', input: { id: r.id, deleted: true }, done: () => t('ads.rules.deleted', { name: r.name }), refresh: [...AD_READS] })}
                              data-testid={`ads-rule-delete-${r.name}`}
                            >
                              <Icon icon={Trash2} size="sm" />
                              {t('ads.rules.delete')}
                            </MenuItem>
                          </MenuContent>
                        </Menu>
                        ) : null}
                      </TableCell>
                    </TableRow>
                  );
                })}
              </TableBody>
            </Table>
          </div>
        )}
      </div>
      {editing !== null ? <RuleDialog rule={editing === 'new' ? null : editing} accounts={editing === 'new' ? usable : (accounts.data?.adAccounts ?? [])} onClose={() => setEditing(null)} /> : null}
    </section>
  );
}
