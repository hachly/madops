// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useState, type FormEvent } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { languageName, locales } from '../i18n/translator.ts';
import { ReadError, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { examplePhone } from '@mados/shared/phone';
import { deviceRegion } from '../i18n/format.ts';
import { CountryPicker } from '../shared/country-picker.tsx';
import { mayShow, useMay } from '../shared/may.tsx';
import { CopyValue, SettingsCard, SettingsCardBody, SettingsColumns, SettingsField, SettingsSection } from '../settings/section.tsx';
import { ZonePicker } from '../shared/zone-picker.tsx';
import { dateOrderOf, type DateOrder } from '@mados/shared/local-time';
import { SkeletonRows } from './parts.tsx';
import { laterLines, linesFrom } from './address-lines.ts';

type Profile = ToolOutput<'account.profile.get'>;
type Changes = ToolInput<'account.profile.update'>;
type Address = NonNullable<Profile['address']>;

const READS = ['account.profile.get', 'session.get'] as const;

const valueOf = (text: string): string | null => text.trim() || null;

export function CompanySection() {
  const { t } = useApp();
  const profile = useToolQuery('account.profile.get', {});
  const p = profile.data;
  return (
    <SettingsSection data-testid="settings-company">
      <SectionHeader title={t('settings.section.company')} />
      {profile.error ? <ReadError error={profile.error} onRetry={() => void profile.refresh()} /> : null}
      <SettingsColumns>
        <div className="flex min-w-0 flex-col gap-6">
          {p ? <BasicDetailsCard key={JSON.stringify([p.name, p.email, p.phone, p.website, p.niche])} profile={p} /> : profile.error ? null : <SkeletonRows rows={5} />}
        </div>
        <div className="flex min-w-0 flex-col gap-6">
          {p ? <AddressCard key={JSON.stringify([p.address, p.country])} profile={p} /> : profile.error ? null : <SkeletonRows rows={5} />}
          <RegionalCard country={p?.address?.country ?? p?.country ?? null} />
        </div>
      </SettingsColumns>
    </SettingsSection>
  );
}

function useProfileSave() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const save = async (changes: Changes) => {
    setBusy(true);
    setError(null);
    await change({
      tool: 'account.profile.update',
      input: changes,
      refresh: READS,
      manage: false,
      done: () => t('agency.company.saved'),
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
  };
  const fieldError = (path: string) => error?.fieldMessage(path) ?? null;
  return { save, busy, error, fieldError };
}

function Refused({ error, fields }: { error: ToolCallError | null; fields: readonly string[] }) {
  const { t } = useApp();
  if (error === null || fields.some((f) => error.fieldMessage(f) !== null)) return null;
  return <Notice tone="danger" className="sm:col-span-2" title={t('account.refused')} description={error.message} data-testid="company-refused" />;
}

const BASIC = ['email', 'phone', 'website', 'niche'] as const;

function BasicDetailsCard({ profile }: { profile: Profile }) {
  const { t } = useApp();
  const [name, setName] = useState(profile.name);
  const [fields, setFields] = useState<Record<(typeof BASIC)[number], string>>({
    email: profile.email ?? '',
    phone: profile.phone ?? '',
    website: profile.website ?? '',
    niche: profile.niche ?? '',
  });
  const { save, busy, error, fieldError } = useProfileSave();
  const changes: Changes = name.trim() !== profile.name ? { name: name.trim() } : {};
  for (const key of BASIC) if (valueOf(fields[key]) !== profile[key]) changes[key] = valueOf(fields[key]);
  const dirty = Object.keys(changes).length > 0;
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (dirty && !busy && name.trim()) void save(changes);
  };
  const set = (key: (typeof BASIC)[number]) => (e: { target: { value: string } }) => setFields((f) => ({ ...f, [key]: e.target.value }));
  return (
    <form onSubmit={submit} className="contents">
      <SettingsCard
        title={t('agency.company.basic')}
        aside={
          <span className="flex min-w-0 items-center gap-2 text-small text-text-muted">
            {t('agency.company.id')}
            <CopyValue className="max-w-48" value={profile.id} copyLabel={t('agency.company.id.copy')} copiedLabel={t('agency.company.id.copied')} data-testid="company-id" />
          </span>
        }
        footer={
          <Button type="submit" variant="primary" size="lg" disabled={!dirty || busy || !name.trim()} data-testid="company-basic-save">
            {t('agency.company.save')}
          </Button>
        }
        data-testid="company-basic"
      >
        <SettingsCardBody>
          <SettingsField label={t('agency.company.name')} htmlFor="company-name" error={fieldError('name')}>
            <Input id="company-name" value={name} onChange={(e) => setName(e.target.value)} autoComplete="organization" />
          </SettingsField>
          <SettingsField label={t('agency.company.email')} htmlFor="company-email" error={fieldError('email')}>
            <Input id="company-email" type="email" value={fields.email} onChange={set('email')} autoComplete="email" />
          </SettingsField>
          <SettingsField half label={t('agency.company.phone')} htmlFor="company-phone" hint={t('agency.company.phone.hint', { example: examplePhone(profile.address?.country ?? profile.country ?? deviceRegion()) })} error={fieldError('phone')}>
            <Input id="company-phone" type="tel" value={fields.phone} onChange={set('phone')} autoComplete="tel" />
          </SettingsField>
          <SettingsField half label={t('agency.company.website')} htmlFor="company-website" error={fieldError('website')}>
            <Input id="company-website" type="url" value={fields.website} onChange={set('website')} autoComplete="url" />
          </SettingsField>
          <SettingsField label={t('agency.company.niche')} htmlFor="company-niche" error={fieldError('niche')}>
            <Input id="company-niche" placeholder={t('agency.company.niche.hint')} value={fields.niche} onChange={set('niche')} />
          </SettingsField>
          <Refused error={error} fields={['name', ...BASIC]} />
        </SettingsCardBody>
      </SettingsCard>
    </form>
  );
}

const canon = (a: Address | null) => (a === null ? null : JSON.stringify([a.lines, a.city, a.region ?? null, a.postalCode ?? null, a.country]));

function AddressCard({ profile }: { profile: Profile }) {
  const { t } = useApp();
  const [line1, setLine1] = useState(profile.address?.lines[0] ?? '');
  const [line2, setLine2] = useState(laterLines(profile.address?.lines));
  const [city, setCity] = useState(profile.address?.city ?? '');
  const [region, setRegion] = useState(profile.address?.region ?? '');
  const [postal, setPostal] = useState(profile.address?.postalCode ?? '');
  const shownCountry = profile.address?.country ?? profile.country ?? '';
  const [country, setCountry] = useState(shownCountry);
  const { save, busy, error, fieldError } = useProfileSave();

  const countryCode = valueOf(country)?.toUpperCase() ?? null;
  const address: Address | null = [line1, line2, city, region, postal].some((v) => v.trim())
    ? { lines: linesFrom(line1, line2, profile.address?.lines), city: city.trim(), region: region.trim() || null, postalCode: postal.trim() || null, country: countryCode ?? '' }
    : null;
  const changes: Changes = {
    ...(canon(address) !== canon(profile.address) ? { address } : {}),
    ...(country !== shownCountry && countryCode !== profile.country ? { country: countryCode } : {}),
  };
  const dirty = Object.keys(changes).length > 0;
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (dirty && !busy) void save(changes);
  };

  return (
    <form onSubmit={submit} className="contents">
      <SettingsCard
        title={t('agency.company.addressCard')}
        footer={
          <Button type="submit" variant="primary" size="lg" disabled={!dirty || busy} data-testid="company-address-save">
            {t('agency.company.save')}
          </Button>
        }
        data-testid="company-address"
      >
        <SettingsCardBody>
          <SettingsField label={t('agency.company.street')} htmlFor="company-line1" error={fieldError('address.lines')}>
            <Input id="company-line1" value={line1} onChange={(e) => setLine1(e.target.value)} autoComplete="address-line1" />
          </SettingsField>
          <SettingsField label={t('account.billing.details.line2')} htmlFor="company-line2">
            <Input id="company-line2" value={line2} onChange={(e) => setLine2(e.target.value)} autoComplete="address-line2" />
          </SettingsField>
          <SettingsField half label={t('account.billing.details.city')} htmlFor="company-city" error={fieldError('address.city')}>
            <Input id="company-city" value={city} onChange={(e) => setCity(e.target.value)} autoComplete="address-level2" />
          </SettingsField>
          <SettingsField half label={t('account.billing.details.postalCode')} htmlFor="company-postal">
            <Input id="company-postal" value={postal} onChange={(e) => setPostal(e.target.value)} autoComplete="postal-code" />
          </SettingsField>
          <SettingsField half label={t('account.billing.details.region')} htmlFor="company-region">
            <Input id="company-region" value={region} onChange={(e) => setRegion(e.target.value)} autoComplete="address-level1" />
          </SettingsField>
          <SettingsField half label={t('account.billing.details.country')} htmlFor="company-country" error={fieldError('address.country') ?? fieldError('country')}>
            <CountryPicker id="company-country" value={country} onChange={setCountry} empty={t('shared.country.notGiven')} />
          </SettingsField>
          <Refused error={error} fields={['address', 'address.lines', 'address.city', 'address.country', 'country']} />
        </SettingsCardBody>
      </SettingsCard>
    </form>
  );
}

const REGIONAL = ['general.time-zone', 'general.date-format', 'general.language', 'general.number-format'] as const;
type RegionalKey = (typeof REGIONAL)[number];
const DATE_FORMATS = ['month-day-year', 'day-month-year', 'year-month-day'] as const;
const DATE_FORMAT_OF: Record<DateOrder, (typeof DATE_FORMATS)[number]> = { dmy: 'day-month-year', mdy: 'month-day-year', ymd: 'year-month-day' };
const GENERAL_TOOLS = ['settings.general.set'] as const;

function useRegional(country: string | null) {
  const zone = useToolQuery('settings.get', { key: 'general.time-zone' });
  const date = useToolQuery('settings.get', { key: 'general.date-format' });
  const language = useToolQuery('settings.get', { key: 'general.language' });
  const numbers = useToolQuery('settings.get', { key: 'general.number-format' });
  const reads = [zone, date, language, numbers];
  const error = reads.find((r) => r.error)?.error ?? null;
  const text = (value: unknown) => (typeof value === 'string' ? value : '');
  const order = date.data?.source === 'default' ? dateOrderOf(country) : null;
  const values: Record<RegionalKey, string> | undefined =
    zone.data && date.data && language.data && numbers.data
      ? { 'general.time-zone': text(zone.data.value), 'general.date-format': order !== null ? DATE_FORMAT_OF[order] : text(date.data.value), 'general.language': text(language.data.value), 'general.number-format': text(numbers.data.value) }
      : undefined;
  return { values, error, retry: () => reads.forEach((r) => void r.refresh()) };
}

function RegionalCard({ country }: { country: string | null }) {
  const { values, error, retry } = useRegional(country);
  if (error) return <ReadError error={error} onRetry={retry} />;
  if (!values) return <SkeletonRows rows={4} />;
  return <RegionalForm key={JSON.stringify(values)} saved={values} />;
}

function RegionalForm({ saved }: { saved: Record<RegionalKey, string> }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const { may, probe } = useMay(GENERAL_TOOLS);
  const mayChange = may !== undefined && mayShow(may, 'settings.general.set');
  const [values, setValues] = useState(saved);
  const [errors, setErrors] = useState<Partial<Record<RegionalKey, string>>>({});
  const [busy, setBusy] = useState(false);
  const languages = (current: string) => (current && !locales.some((l) => l === current) ? [current, ...locales] : [...locales]);
  const changed = REGIONAL.filter((key) => values[key] !== saved[key]);
  const set = (key: RegionalKey) => (value: string) => setValues((now) => ({ ...now, [key]: value }));
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (busy || changed.length === 0) return;
    setBusy(true);
    setErrors({});
    for (const key of changed) {
      await change({
        tool: 'settings.general.set',
        input: { key, value: values[key] },
        refresh: ['settings.get'],
        manage: false,
        done: () => t('agency.company.regional.saved'),
        onError: (refused) => {
          setErrors((now) => ({ ...now, [key]: refused.fieldMessage('value') ?? refused.message }));
          return true;
        },
      });
    }
    setBusy(false);
  };
  const select = (key: RegionalKey, options: readonly { value: string; label: string }[]) => (
    <Select value={values[key]} onValueChange={set(key)} disabled={!mayChange}>
      <SelectTrigger id={`company-${key}`} data-testid={`company-${key}`}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {options.map((o) => (
          <SelectItem key={o.value} value={o.value}>
            {o.label}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
  return (
    <form onSubmit={(e) => void submit(e)} className="contents">
      {probe}
      <SettingsCard
        title={t('agency.company.regional')}
        footer={
          mayChange ? (
            <Button type="submit" variant="primary" size="lg" disabled={changed.length === 0 || busy} data-testid="company-regional-save">
              {t('agency.company.save')}
            </Button>
          ) : undefined
        }
        data-testid="company-regional"
      >
        <SettingsCardBody>
          <SettingsField label={t('agency.company.regional.timeZone')} htmlFor="company-general.time-zone" error={errors['general.time-zone'] ?? null}>
            <ZonePicker id="company-general.time-zone" value={values['general.time-zone']} onChange={set('general.time-zone')} disabled={!mayChange} label={t('agency.company.regional.timeZone')} testId="company-general.time-zone" />
          </SettingsField>
          <SettingsField half label={t('agency.company.regional.dateFormat')} htmlFor="company-general.date-format" error={errors['general.date-format'] ?? null}>
            {select(
              'general.date-format',
              DATE_FORMATS.map((f) => ({ value: f, label: t(`agency.company.regional.dateFormat.${f}`) })),
            )}
          </SettingsField>
          <SettingsField half label={t('agency.company.regional.language')} htmlFor="company-general.language" error={errors['general.language'] ?? null}>
            {select('general.language', languages(values['general.language']).map((l) => ({ value: l, label: languageName(l) })))}
          </SettingsField>
          <SettingsField
            label={t('agency.company.regional.numberFormat')}
            htmlFor="company-general.number-format-input"
            hint={t('agency.company.regional.numberFormat.hint')}
            error={errors['general.number-format'] ?? null}
          >
            <Input id="company-general.number-format-input" value={values['general.number-format']} onChange={(e) => set('general.number-format')(e.target.value)} disabled={!mayChange} autoComplete="off" />
          </SettingsField>
        </SettingsCardBody>
      </SettingsCard>
    </form>
  );
}
