// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { safeUrl } from '@mados/shared';
import { Button, Icon, Input, Notice } from '@mados/ui';
import { Brush, X } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard, SettingsCardBody, SettingsField, SettingsSection } from '../../settings/section.tsx';
import { ColourInput } from '../../shared/colour-input.tsx';
import { PictureInput } from '../picture-input.tsx';
import { ReadState } from '../common.tsx';
import { type CheckoutTheme, accentText, payWords } from './checkout-theme.ts';
import { ThemedFrame, type PageBusiness } from './visitor-page.tsx';

const HEX = /^#[0-9a-f]{6}$/i;
const PARTS = ['accent', 'background', 'logoUrl', 'buttonText'] as const;
const SAMPLE_MICROS = 120_000_000;

export function CheckoutThemeSection() {
  const { t } = useApp();
  const read = useToolQuery('payments.checkout-theme.get', {});
  return (
    <SettingsSection width="form" data-testid="payment-checkout-theme">
      <SectionHeader title={t('settings.section.payment-checkout-theme')} />
      <ReadOnlyNotice />
      <ReadState query={read} empty={() => false} icon={Brush} emptyTitle={t('settings.section.payment-checkout-theme')} testId="checkout-theme">
        {(d) => <ThemeForm key={JSON.stringify(d)} saved={d} />}
      </ReadState>
    </SettingsSection>
  );
}

function useBusinessHead(): PageBusiness {
  const { session, subAccountId } = useApi();
  const settings = useToolQuery('payments.settings.get', {});
  const client = useToolQuery('clients.get', subAccountId ? { id: subAccountId } : null);
  const fileId = client.data?.logoFileId ?? null;
  const file = useToolQuery('media.files.get', fileId ? { id: fileId } : null);
  const onInvoices = settings.data?.invoicing.business.logoUrl ?? null;
  const shownOnInvoices = onInvoices !== null && safeUrl(onInvoices, ['https']) === onInvoices ? onInvoices : null;
  return {
    name: client.data?.name ?? session.subAccounts.find((s) => s.id === subAccountId)?.name ?? '',
    logoUrl: shownOnInvoices ?? (fileId ? (file.data?.publicUrl ?? null) : null),
  };
}

function ThemeForm({ saved }: { saved: CheckoutTheme & { siteAccent?: string | null } }) {
  const { t, format } = useApp();
  const business = useBusinessHead();
  const { change } = useSettingsChange();
  const { refused } = useSettingsAccess();
  const readOnly = refused !== null;
  const [form, setForm] = useState<CheckoutTheme>(saved);
  const siteAccent = saved.siteAccent ?? null;
  const [error, setError] = useState<ToolCallError | null>(null);
  const set = (part: Partial<CheckoutTheme>) => setForm({ ...form, ...part });
  const changed = PARTS.filter((p) => (form[p] ?? null) !== (saved[p] ?? null));
  const unreadable = form.accent !== null && HEX.test(form.accent) && accentText(form.accent) === null;
  const badColour = (value: string | null) => value !== null && !HEX.test(value);
  const save = () => {
    setError(null);
    const input: Partial<CheckoutTheme> = {};
    for (const p of changed) input[p] = form[p] === null || form[p] === '' ? null : (form[p] ?? null);
    void change({
      tool: 'payments.checkout-theme.update',
      input,
      manage: true,
      done: () => t('money.theme.saved'),
      refresh: ['payments.checkout-theme.get'],
      onError: (e) => {
        setError(e);
        return true;
      },
    });
  };
  const amount = format.micros(SAMPLE_MICROS, 'USD');
  const preview: CheckoutTheme = {
    accent: form.accent !== null && HEX.test(form.accent) ? form.accent : siteAccent,
    background: form.background !== null && HEX.test(form.background) ? form.background : null,
    logoUrl: form.logoUrl !== null && safeUrl(form.logoUrl, ['https']) === form.logoUrl ? form.logoUrl : null,
    buttonText: form.buttonText?.trim() ? form.buttonText.trim() : null,
  };
  const colour = (part: 'accent' | 'background', label: string, hint?: string) => (
    <SettingsField label={label} htmlFor={`theme-${part}`} hint={hint} half error={error?.fieldMessage(part) ?? (badColour(form[part]) ? t('money.theme.badColour') : null)}>
      <div className="flex items-center gap-2">
        <ColourInput id={`theme-${part}`} label={label} value={form[part] ?? ''} placeholder={t(part === 'accent' && siteAccent ? 'money.theme.sites' : 'money.theme.brands')} disabled={readOnly} onChange={(v) => set({ [part]: v === '' ? null : v })} testId={`theme-${part}`} />
        {form[part] !== null ? (
          <Button size="icon-sm" variant="ghost" aria-label={t(part === 'accent' && siteAccent ? 'money.theme.useSites' : 'money.theme.useBrands')} disabled={readOnly} onClick={() => set({ [part]: null })} data-testid={`theme-${part}-clear`}>
            <Icon icon={X} size="sm" />
          </Button>
        ) : null}
      </div>
    </SettingsField>
  );
  return (
    <form
      className="contents"
      onSubmit={(e) => {
        e.preventDefault();
        save();
      }}
    >
      <SettingsCard
        footer={
          <Button variant="primary" type="submit" disabled={readOnly || changed.length === 0 || unreadable || badColour(form.accent) || badColour(form.background)} data-testid="checkout-theme-save">
            {t('money.product.save')}
          </Button>
        }
      >
        <SettingsCardBody>
          {error ? <Notice tone="danger" className="sm:col-span-2" title={t('settings.refusedTitle')} description={error.message} /> : null}
          {colour('accent', t('money.theme.accent'), t('money.theme.accentHint'))}
          {colour('background', t('money.theme.background'))}
          {unreadable ? <Notice tone="warning" className="sm:col-span-2" title={t('money.theme.unreadable')} data-testid="theme-unreadable" /> : null}
          <SettingsField label={t('money.theme.logo')} htmlFor="theme-logo" error={error?.fieldMessage('logoUrl') ?? null}>
            <PictureInput id="theme-logo" value={form.logoUrl ?? ''} placeholder={t('money.theme.businessLogo')} clearLabel={t('money.theme.useBusinessLogo')} disabled={readOnly} onChange={(v) => set({ logoUrl: v === '' ? null : v })} testId="theme-logo" />
          </SettingsField>
          <SettingsField label={t('money.theme.button')} htmlFor="theme-button" hint={t('money.theme.buttonHint')} error={error?.fieldMessage('buttonText') ?? null}>
            <Input id="theme-button" value={form.buttonText ?? ''} maxLength={40} placeholder={t('money.theme.buttonPlaceholder')} disabled={readOnly} onChange={(e) => set({ buttonText: e.target.value === '' ? null : e.target.value })} data-testid="theme-button" />
          </SettingsField>
        </SettingsCardBody>
      </SettingsCard>
      <SettingsCard title={t('money.theme.preview')}>
        <ThemedFrame theme={preview} business={business} className="light rounded-lg border border-border py-6" testId="checkout-theme-preview">
          <div className="flex w-full max-w-sm flex-col gap-3 rounded-lg border border-border bg-surface p-4">
            <p className="text-body font-medium text-text">{t('money.theme.sampleLine')}</p>
            <p className="text-small text-text-muted">{t('money.theme.sampleTotal', { total: amount })}</p>
            <Button variant="primary" type="button" tabIndex={-1} data-testid="checkout-theme-preview-pay">
              {payWords(preview, amount) ?? t('money.checkout.pay', { total: amount })}
            </Button>
          </div>
        </ThemedFrame>
      </SettingsCard>
    </form>
  );
}
