// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Icon, Notice, Skeleton } from '@mados/ui';
import { ExternalLink, Store } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { BusinessProfileEditor } from './listings.tsx';
import { PageTitle, TabPage, Teaching } from './parts.tsx';
import { ConnectSiteDialog } from './review-sites-section.tsx';

export function GoogleProfileTab() {
  const { t } = useApp();
  const sites = useToolQuery('review-sources.sites', {});
  const sources = useToolQuery('review-sources.list', {});
  const [connecting, setConnecting] = useState<string | null>(null);
  const [unavailable, setUnavailable] = useState(false);
  const site = sites.data?.sites.find((s) => s.kind === 'business-profile');
  const source = site ? sources.data?.sources.find((s) => s.site === site.name && s.status !== 'disconnected') : undefined;
  const loading = sites.data === undefined || sources.data === undefined;
  return (
    <TabPage testId="reputation-google-profile">
      <PageTitle title={t('reputation.tab.google-profile')} />
      {loading ? (
        <Skeleton className="h-64 w-full rounded-lg" />
      ) : source ? (
        <BusinessProfileEditor sourceId={source.id} />
      ) : (
        <Card data-flat className="py-10">
          <Teaching
            icon={Store}
            title={t('reputation.google.emptyTitle')}
            action={
              <div className="flex flex-col items-center gap-3">
                <Button variant="primary" onClick={() => (site ? setConnecting(site.name) : setUnavailable(true))} data-testid="google-connect">
                  <Icon icon={ExternalLink} size="sm" />
                  {t('reputation.google.connect', { site: site?.label ?? t('reputation.google.siteName') })}
                </Button>
                {unavailable ? (
                  <Notice tone="warning" title={t('reputation.google.unavailableTitle')} description={t('reputation.google.unavailable')} data-testid="google-unavailable" />
                ) : null}
              </div>
            }
            testId="google-empty"
          />
        </Card>
      )}
      <ConnectSiteDialog site={connecting} onClose={() => setConnecting(null)} />
    </TabPage>
  );
}
