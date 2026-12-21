// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Icon, Input, Mono, Skeleton } from '@mados/ui';
import { Plus, X } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';

const READS = ['sites.analytics.settings.get', 'sites.analytics.query'];

export function SiteAnalyticsSection() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const { refused } = useSettingsAccess();
  const read = useToolQuery('sites.analytics.settings.get', {});
  const [adding, setAdding] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const networks = read.data?.ownNetworks ?? [];
  const save = async (next: string[], done: string) => {
    const out = await change({
      tool: 'sites.analytics.settings.update',
      input: { ownNetworks: next },
      manage: true,
      done: () => done,
      refresh: READS,
      onError: (e) => {
        setError(e);
        return e.code !== 'forbidden' && e.fieldMessage('ownNetworks') !== null;
      },
    });
    if (out.ok) {
      setError(null);
      setAdding('');
    }
  };
  return (
    <div className="flex flex-col gap-4" data-testid="site-analytics-settings">
      <SectionHeader title={t('settings.section.site-analytics')} description={t('settings.section.site-analytics.description')} />
      <ReadOnlyNotice />
      {read.error && !read.data ? <ReadError error={read.error} onRetry={() => void read.refresh()} /> : null}
      {!read.data && !read.error ? <Skeleton className="h-32 w-full" /> : null}
      {read.data ? (
        <Card title={t('sites.ownNetworks.title')}>
          <div className="flex flex-col gap-3 p-3">
            {networks.length > 0 ? (
              <ul className="flex flex-col divide-y divide-border rounded-md border border-border" data-testid="own-networks">
                {networks.map((n) => (
                  <li key={n} className="flex items-center gap-2 px-3 py-1.5" data-testid="own-network">
                    <Mono className="min-w-0 flex-1 truncate text-mono-meta text-text">{n}</Mono>
                    <Button
                      size="icon-sm"
                      variant="ghost"
                      disabled={refused !== null}
                      aria-label={t('sites.ownNetworks.remove', { network: n })}
                      onClick={() => void save(networks.filter((x) => x !== n), t('sites.ownNetworks.removed', { network: n }))}
                      data-testid="own-network-remove"
                    >
                      <Icon icon={X} size="sm" />
                    </Button>
                  </li>
                ))}
              </ul>
            ) : null}
            <form
              className="flex flex-col gap-1"
              onSubmit={(e) => {
                e.preventDefault();
                const next = adding.trim();
                if (next) void save([...networks, next], t('sites.ownNetworks.added', { network: next }));
              }}
            >
              <div className="flex gap-2">
                <Input aria-label={t('sites.ownNetworks.add')} placeholder={t('sites.ownNetworks.hint')} className="font-mono" value={adding} disabled={refused !== null} onChange={(e) => setAdding(e.target.value)} aria-invalid={error?.fieldMessage('ownNetworks') ? true : undefined} data-testid="own-network-input" />
                <Button type="submit" disabled={!adding.trim() || refused !== null} data-testid="own-network-add">
                  <Icon icon={Plus} size="sm" />
                  {t('sites.tracking.add')}
                </Button>
              </div>
              {error?.fieldMessage('ownNetworks') ? <p className="text-small text-danger">{error.fieldMessage('ownNetworks')}</p> : null}
            </form>
          </div>
        </Card>
      ) : null}
    </div>
  );
}
