// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Notice, Skeleton } from '@mados/ui';
import { createContext, useContext, useRef, useState, type ReactNode, type RefObject } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useBootSession } from '../api/boot.ts';
import { newOperationId, ToolCallError, errorOf } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { BankCheckFrame, bankCheckOver } from '../money/payments/bank-check.tsx';
import { tokenizeCard, useFieldsHeight } from '../shared/card-fields.ts';
import type { BankCheck } from './billing-types.ts';

export interface CardStep {
  frame: RefObject<HTMLIFrameElement | null>;
  checkFrame: RefObject<HTMLIFrameElement | null>;
  check: string | null;
  fieldsUrl: string | null | undefined;
  withCard: <T extends { check?: BankCheck | undefined }>(call: (token: string, operationId: string) => Promise<T>) => Promise<T>;
}

export function browserRegion(language: string): string | null {
  try {
    return new Intl.Locale(language).maximize().region ?? null;
  } catch {
    return null;
  }
}

export function withCountry(url: string, country: string | null): string {
  if (country === null || !/^https?:\/\//i.test(url)) return url;
  const at = new URL(url);
  at.searchParams.set('country', country);
  return at.toString();
}

const OpenCountry = createContext<string | null>(null);

export function KeepCardCountry({ children }: { children: ReactNode }) {
  const country = useBootSession().data?.country ?? null;
  return <OpenCountry.Provider value={country}>{children}</OpenCountry.Provider>;
}

function useCardCountry(): string | null | undefined {
  const kept = useContext(OpenCountry);
  const session = useBootSession();
  if (session.data === undefined && session.error === null) return undefined;
  return session.data?.country ?? kept ?? browserRegion(navigator.language);
}

export function useCardStep(open: boolean, from: 'billing' | { fieldsUrl: string | null | undefined } = 'billing'): CardStep {
  const { t } = useApp();
  const frame = useRef<HTMLIFrameElement>(null);
  useFieldsHeight(frame);
  const checkFrame = useRef<HTMLIFrameElement>(null);
  const [check, setCheck] = useState<string | null>(null);
  const fields = useToolQuery('billing.card-fields.get', open && from === 'billing' ? {} : null);
  const country = useCardCountry();
  const asked = from !== 'billing' ? from.fieldsUrl : fields.data ? fields.data.url : fields.error ? null : undefined;
  const fieldsUrl = asked === undefined || asked === null ? asked : country === undefined ? undefined : withCountry(asked, country);

  const withCard: CardStep['withCard'] = async (call) => {
    let token: string;
    try {
      token = await tokenizeCard(frame.current, t('account.billing.card.silent'));
    } catch (caught) {
      throw new ToolCallError({ code: 'invalid_input', message: errorOf(caught).message });
    }
    const first = await call(token, newOperationId());
    if (!first.check) return first;
    const over = bankCheckOver(checkFrame);
    setCheck(first.check.url);
    const result = await over;
    setCheck(null);
    if (!result.ok) throw new ToolCallError({ code: 'invalid_input', message: result.message ?? t('account.billing.card.checkFailed') });
    return call(token, newOperationId());
  };

  return { frame, checkFrame, check, fieldsUrl, withCard };
}

export function CardFields({ step }: { step: CardStep }) {
  const { t } = useApp();
  if (step.check) {
    return (
      <div className="flex flex-col gap-2">
        <p className="text-body text-text-muted">{t('account.billing.card.checking')}</p>
        <BankCheckFrame url={step.check} title={t('account.billing.card.checkTitle')} frame={step.checkFrame} />
      </div>
    );
  }
  if (step.fieldsUrl === undefined) return <Skeleton className="h-40 w-full" />;
  if (step.fieldsUrl === null) return <Notice tone="warning" title={t('account.billing.card.unavailable')} />;
  return (
    <div className="light rounded-sm border border-border bg-surface">
      <iframe ref={step.frame} title={t('account.billing.card.fields')} src={step.fieldsUrl} className="block h-40 w-full rounded-sm" data-testid="billing-card-fields" />
    </div>
  );
}
