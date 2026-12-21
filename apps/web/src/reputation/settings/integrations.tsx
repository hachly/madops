// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Avatar, Button, Icon, Input, Menu, MenuContent, MenuItem, MenuLabel, MenuSeparator, MenuTrigger, Notice, Skeleton, cn } from '@mados/ui';
import { EllipsisVertical, Hash, Link2, Pencil, Plus, Search } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { ReadOnlyNotice } from '../../settings/access.tsx';
import { TabButton } from '../parts.tsx';
import { ConnectSiteDialog, DisconnectDialog } from '../review-sites-section.tsx';
import type { ReviewSource } from '../types.ts';
import { SectionTitle } from './common.tsx';

export function Integrations() {
  const { t } = useApp();
  const sites = useToolQuery('review-sources.sites', {});
  const sources = useToolQuery('review-sources.list', {});
  const [query, setQuery] = useState('');
  const [connecting, setConnecting] = useState<string | null>(null);
  const [leaving, setLeaving] = useState<ReviewSource | null>(null);
  const words = query.trim().toLowerCase();
  const shown = (sites.data?.sites ?? []).filter((s) => !words || s.label.toLowerCase().includes(words));
  return (
    <div className="flex flex-col gap-4" data-testid="reputation-integrations">
      <SectionTitle
        title={t('reputation.settings.section.integrations')}
        actions={
          <div className={cn('relative w-56 max-md:w-full', sites.data?.sites.length === 0 && 'hidden')}>
            <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2 top-1/2 -translate-y-1/2 text-text-muted" />
            <Input className="ps-8" aria-label={t('reputation.integrations.search')} placeholder={t('reputation.integrations.search')} value={query} onChange={(e) => setQuery(e.target.value)} data-testid="integrations-search" />
          </div>
        }
      />
      <ReadOnlyNotice />
      {sites.data === undefined ? (
        <div className="grid gap-4 sm:grid-cols-2 xl:grid-cols-4">
          {[1, 2, 3, 4].map((n) => (
            <Skeleton key={n} className="h-44 w-full rounded-lg" />
          ))}
        </div>
      ) : sites.data.sites.length === 0 ? (
        <>
          <Notice tone="info" title={t('reputation.integrations.noneOffered')} data-testid="integrations-none-offered" />
          <ul className="grid gap-4 sm:grid-cols-2 xl:grid-cols-4" data-testid="integrations-grid">
            <CustomLinkCard />
          </ul>
        </>
      ) : shown.length === 0 ? (
        <p className="py-8 text-center text-body text-text-muted">{t('reputation.integrations.none')}</p>
      ) : (
        <ul className="grid gap-4 sm:grid-cols-2 xl:grid-cols-4" data-testid="integrations-grid">
          {!words ? <CustomLinkCard /> : null}
          {shown.map((site) => {
            const accounts = (sources.data?.sources ?? []).filter((s) => s.site === site.name && s.status !== 'disconnected');
            const needs = accounts.some((s) => s.status === 'needs-reconnect');
            return (
              <li key={site.name} className="flex min-w-0 flex-col gap-4 rounded-lg border border-border bg-surface p-4" data-testid={`integration-${site.name}`}>
                <div className="flex items-start gap-3">
                  <Avatar name={site.label} size={32} className="rounded-md" />
                  <div className="flex min-w-0 flex-1 flex-col">
                    <span className="truncate text-small-medium text-text">{site.label}</span>
                    <span className={cn('text-caption', needs ? 'text-warning' : accounts.length ? 'text-success' : 'text-text-muted')}>
                      {needs ? t('reputation.integrations.needsReconnect') : accounts.length ? t('reputation.integrations.connected') : t('reputation.integrations.notConnected')}
                    </span>
                  </div>
                  {accounts.length ? (
                    <Menu>
                      <MenuTrigger asChild>
                        <Button size="icon-sm" variant="ghost" aria-label={t('reputation.integrations.accountsOf', { site: site.label })} data-testid={`integration-menu-${site.name}`}>
                          <Icon icon={EllipsisVertical} size="sm" />
                        </Button>
                      </MenuTrigger>
                      <MenuContent>
                        {accounts.map((a, i) => (
                          <div key={a.id}>
                            {i > 0 ? <MenuSeparator /> : null}
                            <MenuLabel>{a.name}</MenuLabel>
                            <SyncedLine source={a} />
                            {a.status !== 'connected' ? <MenuItem onSelect={() => setConnecting(site.name)}>{t('marketing.accounts.reconnect')}</MenuItem> : null}
                            <MenuItem className="text-danger" onSelect={() => setLeaving(a)}>
                              {t('marketing.accounts.disconnect')}
                            </MenuItem>
                          </div>
                        ))}
                      </MenuContent>
                    </Menu>
                  ) : null}
                </div>
                <span className="text-small text-text-secondary">{t('reputation.integrations.accounts', { count: accounts.length })}</span>
                <Button className="mt-auto w-full" onClick={() => setConnecting(site.name)} data-testid={`integration-connect-${site.name}`}>
                  <Icon icon={Link2} size="sm" />
                  {t('reputation.integrations.connect')}
                </Button>
              </li>
            );
          })}
        </ul>
      )}
      <ConnectSiteDialog site={connecting} onClose={() => setConnecting(null)} />
      <DisconnectDialog source={leaving} onClose={() => setLeaving(null)} />
    </div>
  );
}

function CustomLinkCard() {
  const { t } = useApp();
  const settings = useToolQuery('review-requests.settings.get', {});
  const link = settings.data?.customLink ?? null;
  return (
    <li className="flex min-w-0 flex-col items-center justify-center gap-2 rounded-lg border border-dashed border-border-strong bg-surface p-4 text-center" data-testid="integration-custom-link">
      <span className="inline-flex size-8 items-center justify-center rounded-md bg-surface-subtle text-text-secondary">
        <Icon icon={Hash} size="sm" />
      </span>
      <span className="text-small-medium text-text">{t('reputation.link.custom')}</span>
      {link ? <span className="max-w-full truncate text-caption text-text-muted">{link}</span> : null}
      <TabButton size="sm" tab="settings" search={{ section: 'review-link' }} testId="integration-custom-link-open">
        <Icon icon={link ? Pencil : Plus} size="sm" />
        {link ? t('reputation.integrations.customEdit') : t('reputation.integrations.customAdd')}
      </TabButton>
    </li>
  );
}

function SyncedLine({ source }: { source: ReviewSource }) {
  const { t } = useApp();
  if (source.status !== 'needs-reconnect') return null;
  return <p className="px-2 pb-1 text-caption text-text-muted">{source.statusReason ?? t('reputation.integrations.needsReconnect')}</p>;
}
