// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState, Icon, NavItem, NavItemBody, Skeleton } from '@mados/ui';
import { CircleUserRound, Database, FileText, Megaphone, Plus, Users, type LucideIcon } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadOnlyNotice } from '../../settings/access.tsx';
import type { AdTabProps } from './ad-manager.tsx';
import { useAdNetworks, useNetworkLabel, type AdAccountRow } from './common.tsx';
import { AccountsPart, ConnectDialog } from './settings-accounts.tsx';
import { AudiencesPart } from './settings-audiences.tsx';
import { DatasetsPart } from './settings-datasets.tsx';
import { PagesPart } from './settings-pages.tsx';

const PARTS = ['accounts', 'pages', 'datasets', 'audiences'] as const;
type Part = (typeof PARTS)[number];
const PART_ICON: Record<Part, LucideIcon> = { accounts: CircleUserRound, pages: FileText, datasets: Database, audiences: Users };

function parsePart(value: string | undefined): { network: string; part: Part } | null {
  if (!value) return null;
  const at = value.lastIndexOf('/');
  const network = at === -1 ? value : value.slice(0, at);
  const part = at === -1 ? '' : value.slice(at + 1);
  return network === '' ? null : { network, part: (PARTS as readonly string[]).includes(part) ? (part as Part) : 'accounts' };
}

const partsOf = (accounts: readonly AdAccountRow[]): Part[] => PARTS.filter((p) => p !== 'pages' || accounts.some((a) => a.pages.length > 0));

export function SettingsTab({ search, set }: AdTabProps) {
  const { t } = useApp();
  const label = useNetworkLabel();
  const { networks: known } = useAdNetworks();
  const list = useToolQuery('ad-accounts.list', {});
  const [connecting, setConnecting] = useState<string | null>(null);
  const accounts = list.data?.adAccounts ?? [];
  const asked = parsePart(search.part);
  const order = known.map((n) => n.name);
  const names = [...new Set([...accounts.map((a) => a.network), ...(asked ? [asked.network] : [])])].sort((a, b) => (order.indexOf(a) === -1 ? 99 : order.indexOf(a)) - (order.indexOf(b) === -1 ? 99 : order.indexOf(b)));
  const byNetwork = (network: string) => accounts.filter((a) => a.network === network);
  const open = asked ?? (names[0] ? { network: names[0], part: 'accounts' as Part } : null);

  if (list.data === undefined)
    return (
      <div className="flex flex-col gap-2" aria-busy="true" data-testid="ads-settings-loading">
        <Skeleton className="h-row w-full" />
        <Skeleton className="h-row w-full" />
      </div>
    );

  if (!open)
    return (
      <section data-testid="ads-settings">
        <EmptyState
          icon={Megaphone}
          title={known.length === 0 ? t('ads.noNetwork.title') : t('ads.settings.none')}
          {...(known.length === 0 ? { description: t('ads.noNetwork.line') } : {})}
          action={
            <Button variant="primary" onClick={() => setConnecting('')} data-testid="ads-settings-connect-first">
              <Icon icon={Plus} size="sm" />
              {t('ads.settings.connect')}
            </Button>
          }
          data-testid="ads-settings-empty"
        />
        <ConnectDialog network={connecting} onClose={() => setConnecting(null)} />
      </section>
    );

  const openAccounts = byNetwork(open.network);
  const openLabel = label(open.network);
  return (
    <div className="flex flex-col gap-4 md:flex-row md:items-start" data-testid="ads-settings">
      <nav className="flex w-full shrink-0 flex-col md:w-60" aria-label={t('ads.settings.tree')} data-testid="ads-settings-tree">
        {names.map((network) => {
          const groupId = `ads-settings-network-${network}`;
          return (
            <div key={network} role="group" aria-labelledby={groupId} className="flex flex-col gap-0.5 pt-2">
              <p id={groupId} className="flex items-center gap-2 px-2 py-1 text-body-medium text-text">
                <Icon icon={Megaphone} size="sm" className="text-text-muted" />
                <span className="truncate">{label(network)}</span>
              </p>
              {partsOf(byNetwork(network)).map((part) => (
                <NavItem key={part} asChild icon={PART_ICON[part]} label={t(`ads.settings.part.${part}` as MessageKey)} current={open.network === network && open.part === part} className="ms-4 text-start">
                  <button type="button" onClick={() => set({ part: `${network}/${part}` })} data-testid={`ads-settings-part-${network}-${part}`}>
                    <NavItemBody icon={PART_ICON[part]} label={t(`ads.settings.part.${part}` as MessageKey)} />
                  </button>
                </NavItem>
              ))}
            </div>
          );
        })}
      </nav>
      <div className="flex min-w-0 flex-1 flex-col gap-3">
        <ReadOnlyNotice />
        {open.part === 'accounts' ? <AccountsPart network={open.network} label={openLabel} accounts={openAccounts} /> : null}
        {open.part === 'pages' ? <PagesPart accounts={openAccounts} /> : null}
        {open.part === 'datasets' ? <DatasetsPart key={open.network} label={openLabel} accounts={openAccounts} /> : null}
        {open.part === 'audiences' ? <AudiencesPart label={openLabel} accounts={openAccounts} /> : null}
      </div>
    </div>
  );
}
