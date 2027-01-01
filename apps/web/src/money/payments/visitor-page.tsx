// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Notice, cn } from '@mados/ui';
import { useState, type CSSProperties, type ReactNode } from 'react';
import { ToolCallError, brokeAtOurs, errorOf } from '../../api/tools.ts';
import { useApp, useBusinessWords } from '../../app-context.tsx';
import { useTabTitle } from '../../shared/tab-title.ts';
import { type CheckoutTheme, THEME_SCOPE, darkBackground, pageLook } from './checkout-theme.ts';

const WIDTH = { md: 'max-w-md', lg: 'max-w-lg', '3xl': 'max-w-3xl' } as const;

export interface PageBusiness {
  name: string;
  logoUrl: string | null;
  details?: { address: string | null; phone: string | null; website: string | null; taxNumber: string | null } | undefined;
}

export function pageBusiness(page: { business: string; businessLogoUrl?: string | null | undefined; businessDetails?: PageBusiness['details'] } | null | undefined): PageBusiness | null {
  return page ? { name: page.business, logoUrl: page.businessLogoUrl ?? null, details: page.businessDetails } : null;
}

export function VisitorPage({ title, width = 'md', testId, theme, business, children }: { title: ReactNode; width?: keyof typeof WIDTH; testId: string; theme?: CheckoutTheme | null | undefined; business?: PageBusiness | null | undefined; children: ReactNode }) {
  const { t } = useApp();
  const taxNumber = business?.details?.taxNumber;
  const details = [business?.details?.address, business?.details?.phone, business?.details?.website, taxNumber && `${t('money.invoiceSettings.taxNumber')}: ${taxNumber}`].filter((line) => line);
  useTabTitle(business?.name);
  useBusinessWords(theme?.country);
  return (
    <ThemedFrame theme={theme} business={business ?? null} element="main" className="min-h-screen py-12" testId={testId}>
      <Card title={title} className={cn('w-full', WIDTH[width])}>
        <div className="flex flex-col gap-3 p-3">
          {details.length > 0 ? (
            <p className="text-small text-text-muted" data-testid="visitor-business-details">
              {details.map((line, i) => (
                <span key={i} className="block">
                  <bdi className="whitespace-pre-line">{line}</bdi>
                </span>
              ))}
            </p>
          ) : null}
          {children}
        </div>
      </Card>
    </ThemedFrame>
  );
}

export function useSaid(): (caught: unknown) => string {
  const { t } = useApp();
  return (caught) => (caught instanceof ToolCallError && caught.code === 'internal' && !caught.body.stoppedOutside ? t('shared.passing') : errorOf(caught).message);
}

export function LinkFailed({ error, title, description }: { error: ToolCallError; title: string; description: string }) {
  const { t } = useApp();
  const said = useSaid();
  if (!brokeAtOurs(error)) return <Notice tone="danger" title={title} description={description} />;
  return <Notice tone="danger" title={said(error)} action={<Button onClick={() => window.location.reload()}>{t('shared.connection.again')}</Button>} />;
}

export function ThemedFrame({ theme, business, element = 'div', className, testId, children }: { theme: CheckoutTheme | null | undefined; business: PageBusiness | null; element?: 'main' | 'div'; className?: string; testId?: string; children: ReactNode }) {
  const { brand } = useApp();
  const look = pageLook(theme, business?.logoUrl ?? null, brand);
  const [broken, setBroken] = useState<string | null>(null);
  const logo = look.logoUrl !== null && look.logoUrl !== broken ? look.logoUrl : null;
  const Frame = element;
  return (
    <Frame
      {...{ [THEME_SCOPE]: '' }}
      className={cn('flex flex-col items-center justify-start gap-4 px-4', look.background ? 'bg-(--checkout-background)' : 'bg-bg', className)}
      style={{ '--checkout-background': look.background ?? undefined } as CSSProperties}
      data-testid={testId}
    >
      {look.css ? <style>{look.css}</style> : null}
      {logo ? (
        <img src={logo} alt={business?.name ?? ''} className="max-h-12 max-w-48 object-contain" onError={() => setBroken(logo)} data-testid="visitor-logo" />
      ) : business?.name ? (
        <p className={cn('max-w-full truncate text-title-sm', look.background && darkBackground(look.background) ? 'text-surface' : 'text-text')} data-testid="visitor-business">
          {business.name}
        </p>
      ) : null}
      {children}
    </Frame>
  );
}
