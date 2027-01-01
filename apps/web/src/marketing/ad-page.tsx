// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Notice, Skeleton } from '@mados/ui';
import { useNavigate, useParams } from '@tanstack/react-router';
import { ArrowLeft } from 'lucide-react';
import { useEffect } from 'react';
import { useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { ModulePage } from '../pages/module-page.tsx';
import { refusalDetail } from './ads/common.tsx';

export function AdScreen() {
  const { subAccountId, adId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !adId) return <ModulePage module="marketing" />;
  return <ToEditor key={`${subAccountId}:${adId}`} subAccountId={subAccountId} adId={adId} />;
}

function ToEditor({ subAccountId, adId }: { subAccountId: string; adId: string }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const isNew = adId === 'new';
  const ad = useToolQuery('ads.get', isNew ? null : { id: adId });
  const adCampaignId = ad.data?.adCampaignId ?? null;
  useEffect(() => {
    if (isNew) void navigate({ to: '/s/$subAccountId/marketing/ads', params: { subAccountId }, search: { create: true }, replace: true });
    else if (adCampaignId) void navigate({ to: '/s/$subAccountId/marketing/ad-campaigns/$adCampaignId', params: { subAccountId, adCampaignId }, search: { ad: adId }, replace: true });
  }, [isNew, adCampaignId, adId, subAccountId, navigate]);
  if ((ad.error && !ad.data) || (ad.data && adCampaignId === null)) {
    return (
      <div className="flex flex-col gap-4 p-6" data-testid="ad-page">
        <Button variant="ghost" className="self-start" onClick={() => void navigate({ to: '/s/$subAccountId/marketing/ads', params: { subAccountId } })} data-testid="ad-page-back">
          <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
          {t('ads.editor.toAdManager')}
        </Button>
        <Notice tone="danger" title={ad.error?.code === 'not_found' ? t('ads.editor.adNotFound') : t('ads.editor.adNoCampaign')} {...refusalDetail(ad.error)} data-testid="ad-page-error" />
      </div>
    );
  }
  return (
    <div className="flex flex-col gap-3 p-6" aria-busy="true" data-testid="ad-page">
      <Skeleton className="h-8 w-64" />
      <Skeleton className="h-row w-full" />
    </div>
  );
}
