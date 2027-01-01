// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, cn } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { Check, Copy, ImagePlus } from 'lucide-react';
import { useId, useState, type FormEvent } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { languageName, locales } from '../i18n/translator.ts';
import { ClosedDays } from './closed-days.tsx';
import { WeeklyWindows } from '../automation/calendars/hours-editor.tsx';
import { HOURS_READS } from '../automation/calendars/office-hours.tsx';
import { usualWeek } from '../automation/calendars/opening-hours.ts';
import type { BusinessHours } from '../automation/calendars/types.ts';
import { MediaPicker } from '../money/media-picker.tsx';
import { ReadError, SectionHeader, useSettingsAccess, useSettingsChange } from '../settings/access.tsx';
import { SettingsCard, SettingsCardBody, SettingsColumns, SettingsField, SettingsSection } from '../settings/section.tsx';
import { CountryPicker } from '../shared/country-picker.tsx';
import { IfMay, mayShow, useMay } from '../shared/may.tsx';
import { ZonePicker } from '../shared/zone-picker.tsx';
import { SkeletonRows } from './parts.tsx';
import { laterLines, linesFrom } from './address-lines.ts';
import { CurrencyPicker } from './currency-picker.tsx';

type Lockable = 'name' | 'address' | 'logo' | 'timeZone' | 'brand';

export interface Address {
  lines: string[];
  city: string;
  region?: string | null;
  postalCode?: string | null;
  country: string;
}

interface Profile {
  id: string;
  name: string;
  timeZone: string;
  country: string | null;
  currency: string;
  address: Address | null;
  logoFileId: string | null;
  phone: string | null;
  website: string | null;
  locked: Lockable[];
}

const CHANGE = ['clients.update'] as const;
const READS = ['clients.get', 'clients.list', 'session.get', 'session.boot', 'payments.settings.get'] as const;

const canon = (a: Address) => JSON.stringify([a.lines, a.city, a.region ?? null, a.postalCode ?? null, a.country]);
const sameAddress = (a: Address, b: Address | null) => b !== null && canon(a) === canon(b);

export function BusinessProfileSection() {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const profile = useToolQuery('clients.get', subAccountId ? { id: subAccountId } : null);
  const p = profile.data;
  const waiting = p === undefined && !profile.error;
  const { may, probe } = useMay(CHANGE);
  const mayChange = may !== undefined && mayShow(may, 'clients.update');
  return (
    <SettingsSection data-testid="settings-business-profile">
      {probe}
      <SectionHeader title={t('settings.section.business-profile')} />
      {profile.error ? <ReadError error={profile.error} onRetry={() => void profile.refresh()} /> : null}
      <SettingsColumns>
        <div className="flex min-w-0 flex-col gap-6">
          {p ? <GeneralCard key={JSON.stringify([p.name, p.currency, p.phone, p.website])} profile={p} mayChange={mayChange} /> : waiting ? <SkeletonRows rows={5} /> : null}
          {subAccountId ? (
            <IfMay tool="contacts.settings.get">
              <DuplicateRulesLink subAccountId={subAccountId} />
            </IfMay>
          ) : null}
        </div>
        <div className="flex min-w-0 flex-col gap-6">
          {p ? <AddressCard key={`${p.timeZone}|${JSON.stringify(p.address)}`} profile={p} mayChange={mayChange} /> : waiting ? <SkeletonRows rows={5} /> : null}
          <IfMay tool="settings.business-hours.get">
            <BusinessHoursCard timeZone={p?.timeZone ?? null} />
            <ClosedDays />
          </IfMay>
        </div>
      </SettingsColumns>
    </SettingsSection>
  );
}

function DuplicateRulesLink({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  return (
    <SettingsCard
      title={t('settings.section.contacts')}
      data-testid="profile-duplicate-rules"
      aside={
        <Button variant="secondary" size="sm" asChild>
          <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'contacts' }} data-testid="profile-duplicate-rules-open">
            {t('profile.duplicateRules.open')}
          </Link>
        </Button>
      }
    />
  );
}

function useProfileSave(profile: Profile) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const save = async (changes: Omit<ToolInput<'clients.update'>, 'id'>) => {
    setBusy(true);
    setError(null);
    await change({
      tool: 'clients.update',
      input: { id: profile.id, ...changes },
      refresh: READS,
      manage: false,
      done: () => t('profile.saved'),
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
  return <Notice tone="danger" className="sm:col-span-2" title={t('account.refused')} description={error.message} data-testid="profile-refused" />;
}

function CopyId({ value }: { value: string }) {
  const { t } = useApp();
  const [copied, setCopied] = useState(false);
  return (
    <Button
      variant="ghost"
      size="sm"
      onClick={() =>
        void navigator.clipboard.writeText(value).then(
          () => setCopied(true),
          () => undefined,
        )
      }
      onBlur={() => setCopied(false)}
      data-testid="profile-id"
    >
      <Icon icon={copied ? Check : Copy} size="sm" />
      {copied ? t('profile.id.copied') : t('profile.id.copy')}
    </Button>
  );
}

function GeneralCard({ profile, mayChange }: { profile: Profile; mayChange: boolean }) {
  const { t } = useApp();
  const [name, setName] = useState(profile.name);
  const [currency, setCurrency] = useState(profile.currency);
  const [phone, setPhone] = useState(profile.phone ?? '');
  const [website, setWebsite] = useState(profile.website ?? '');
  const { save, busy, error, fieldError } = useProfileSave(profile);
  const nameLocked = profile.locked.includes('name');
  const changes = {
    ...(name.trim() !== profile.name ? { name: name.trim() } : {}),
    ...(currency !== profile.currency ? { currency } : {}),
    ...(phone.trim() !== (profile.phone ?? '') ? { phone: phone.trim() || null } : {}),
    ...(website.trim() !== (profile.website ?? '') ? { website: website.trim() || null } : {}),
  };
  const dirty = Object.keys(changes).length > 0;
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (dirty && !busy && name.trim()) void save(changes);
  };
  return (
    <form onSubmit={submit} className="contents">
      <SettingsCard
        title={t('profile.general')}
        aside={<CopyId value={profile.id} />}
        footer={
          mayChange ? (
            <Button type="submit" variant="primary" size="lg" disabled={!dirty || busy || !name.trim()} data-testid="profile-save">
              {t('profile.save')}
            </Button>
          ) : undefined
        }
        data-testid="profile-details"
      >
        <SettingsCardBody>
          <fieldset className="contents" disabled={!mayChange}>
            <LogoField profile={profile} />
            <SettingsField label={t('profile.name')} htmlFor="profile-name" error={fieldError('name')}>
              <Input id="profile-name" value={name} onChange={(e) => setName(e.target.value)} disabled={nameLocked} autoComplete="organization" />
            </SettingsField>
            <SettingsField half label={t('agency.company.phone')} htmlFor="profile-phone" error={fieldError('phone')}>
              <Input id="profile-phone" type="tel" value={phone} onChange={(e) => setPhone(e.target.value)} autoComplete="tel" />
            </SettingsField>
            <SettingsField half label={t('agency.company.website')} htmlFor="profile-website" error={fieldError('website')}>
              <Input id="profile-website" inputMode="url" value={website} onChange={(e) => setWebsite(e.target.value)} autoComplete="url" />
            </SettingsField>
            <SettingsField label={t('profile.currency')} htmlFor="profile-currency" hint={t('profile.currencyHint')} error={fieldError('currency')}>
              <CurrencyPicker id="profile-currency" value={currency} onChange={setCurrency} testId="profile-currency" />
            </SettingsField>
          </fieldset>
          <IfMay tool="settings.general.set">
            <CustomerLanguage />
          </IfMay>
          <Refused error={error} fields={['name', 'currency', 'phone', 'website']} />
        </SettingsCardBody>
      </SettingsCard>
    </form>
  );
}

function CustomerLanguage() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const read = useToolQuery('settings.get', { key: 'general.language' });
  if (typeof read.data?.value !== 'string') return null;
  const value = read.data.value;
  const save = (language: string) => void change({ tool: 'settings.general.set', input: { key: 'general.language', value: language }, refresh: ['settings.get'], done: () => t('profile.language.saved') });
  return (
    <SettingsField label={t('profile.language')} htmlFor="profile-language">
      <Select value={value} onValueChange={save} disabled={read.data.locked}>
        <SelectTrigger id="profile-language" data-testid="profile-language">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {[...new Set([value, ...locales])].map((l) => (
            <SelectItem key={l} value={l}>
              {languageName(l)}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </SettingsField>
  );
}

function LogoField({ profile }: { profile: Profile }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [picking, setPicking] = useState(false);
  const file = useToolQuery('media.files.get', profile.logoFileId ? { id: profile.logoFileId } : null);
  const locked = profile.locked.includes('logo');
  const chooseId = useId();
  const chooseLabel = profile.logoFileId ? t('profile.logo.change') : t('profile.logo.choose');
  const setLogo = (logoFileId: string | null) =>
    void change({ tool: 'clients.update', input: { id: profile.id, logoFileId }, refresh: [...READS, 'media.files.get'], manage: false, done: () => (logoFileId ? t('profile.logo.saved') : t('profile.logo.removed')) });
  return (
    <div className="flex flex-wrap items-center gap-5 sm:col-span-2" data-testid="profile-logo">
      <label
        htmlFor={chooseId}
        className={cn('flex h-24 w-44 shrink-0 items-center justify-center overflow-hidden rounded-md border border-dashed border-border-strong bg-surface-subtle text-text-muted', locked ? 'cursor-not-allowed' : 'cursor-pointer hover:bg-hover')}
      >
        {profile.logoFileId === null ? (
          <Icon icon={ImagePlus} className="size-icon-lg" />
        ) : file.data ? (
          <img src={file.data.link.url} alt={t('profile.logo.alt', { name: profile.name })} className="size-full object-contain p-2" data-testid="profile-logo-image" />
        ) : (
          <Skeleton className="size-full" />
        )}
      </label>
      <div className="flex min-w-0 flex-1 basis-48 flex-col gap-3">
        <span className="text-body-medium text-text">{t('profile.logo.title')}</span>
        <div className="flex flex-wrap gap-2">
          <Button id={chooseId} variant="secondary" disabled={locked} aria-label={chooseLabel} onClick={() => setPicking(true)} data-testid="profile-logo-choose">
            {chooseLabel}
          </Button>
          {profile.logoFileId ? (
            <Button variant="ghost" disabled={locked} onClick={() => setLogo(null)} data-testid="profile-logo-remove">
              {t('profile.logo.remove')}
            </Button>
          ) : null}
        </div>
      </div>
      <MediaPicker open={picking} onOpenChange={setPicking} accept="image/*" onPick={(files) => (files[0] ? setLogo(files[0].id) : undefined)} />
    </div>
  );
}

export interface AddressDraft {
  line1: string;
  line2: string;
  city: string;
  region: string;
  postal: string;
  country: string;
}

const addressDraftOf = (address: Address | null, country: string | null): AddressDraft => ({
  line1: address?.lines[0] ?? '',
  line2: laterLines(address?.lines),
  city: address?.city ?? '',
  region: address?.region ?? '',
  postal: address?.postalCode ?? '',
  country: address?.country ?? country ?? '',
});

export const addressFrom = (d: AddressDraft, had: Address | null): Address | null =>
  [d.line1, d.line2, d.city, d.region, d.postal].some((v) => v.trim())
    ? { lines: linesFrom(d.line1, d.line2, had?.lines), city: d.city.trim(), region: d.region.trim() || null, postalCode: d.postal.trim() || null, country: d.country.trim().toUpperCase() }
    : null;

const ADDRESS_FIELDS = ['address', 'address.lines', 'address.city', 'address.country', 'country'] as const;

function AddressFields({ value, onChange, fieldError, idPrefix = 'profile' }: { value: AddressDraft; onChange: (next: AddressDraft) => void; fieldError: (path: string) => string | null; idPrefix?: string }) {
  const { t } = useApp();
  const set = (change: Partial<AddressDraft>) => onChange({ ...value, ...change });
  return (
    <>
      <SettingsField label={t('profile.street')} htmlFor={`${idPrefix}-line1`} error={fieldError('address.lines')}>
        <Input id={`${idPrefix}-line1`} value={value.line1} onChange={(e) => set({ line1: e.target.value })} autoComplete="address-line1" />
      </SettingsField>
      <SettingsField label={t('account.billing.details.line2')} htmlFor={`${idPrefix}-line2`}>
        <Input id={`${idPrefix}-line2`} value={value.line2} onChange={(e) => set({ line2: e.target.value })} autoComplete="address-line2" />
      </SettingsField>
      <SettingsField half label={t('account.billing.details.city')} htmlFor={`${idPrefix}-city`} error={fieldError('address.city')}>
        <Input id={`${idPrefix}-city`} value={value.city} onChange={(e) => set({ city: e.target.value })} autoComplete="address-level2" />
      </SettingsField>
      <SettingsField half label={t('account.billing.details.postalCode')} htmlFor={`${idPrefix}-postal`}>
        <Input id={`${idPrefix}-postal`} value={value.postal} onChange={(e) => set({ postal: e.target.value })} autoComplete="postal-code" />
      </SettingsField>
      <SettingsField half label={t('account.billing.details.region')} htmlFor={`${idPrefix}-region`}>
        <Input id={`${idPrefix}-region`} value={value.region} onChange={(e) => set({ region: e.target.value })} autoComplete="address-level1" />
      </SettingsField>
      <SettingsField half label={t('account.billing.details.country')} htmlFor={`${idPrefix}-country`} error={fieldError('address.country') ?? fieldError('country')}>
        <CountryPicker id={`${idPrefix}-country`} value={value.country} onChange={(country) => set({ country })} />
      </SettingsField>
    </>
  );
}

const addressChanges = (draft: AddressDraft, profile: { address: Address | null; country: string | null }) => {
  const address = addressFrom(draft, profile.address);
  const country = draft.country.trim().toUpperCase();
  if (address !== null) return sameAddress(address, profile.address) ? {} : { address, country: address.country };
  return country && country !== (profile.address?.country ?? profile.country ?? '') ? { country } : {};
};

function AddressCard({ profile, mayChange }: { profile: Profile; mayChange: boolean }) {
  const { t } = useApp();
  const [zone, setZone] = useState(profile.timeZone);
  const [draft, setDraft] = useState(() => addressDraftOf(profile.address, profile.country));
  const { save, busy, error, fieldError } = useProfileSave(profile);
  const addressLocked = profile.locked.includes('address');
  const zoneLocked = profile.locked.includes('timeZone');

  const changes = {
    ...(zone !== profile.timeZone ? { timeZone: zone } : {}),
    ...addressChanges(draft, profile),
  };
  const dirty = Object.keys(changes).length > 0;
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (dirty && !busy) void save(changes);
  };

  return (
    <form onSubmit={submit} className="contents">
      <SettingsCard
        title={t('profile.addressCard')}
        footer={
          mayChange ? (
            <Button type="submit" variant="primary" size="lg" disabled={!dirty || busy} data-testid="profile-address-save">
              {t('profile.save')}
            </Button>
          ) : undefined
        }
        data-testid="profile-address"
      >
        <SettingsCardBody>
          <fieldset className="contents" disabled={addressLocked || !mayChange}>
            <legend className="sr-only">{t('profile.address')}</legend>
            <AddressFields value={draft} onChange={setDraft} fieldError={fieldError} />
          </fieldset>
          <SettingsField
            label={t('profile.timeZone')}
            htmlFor="profile-zone"
            error={fieldError('timeZone')}
          >
            <ZonePicker id="profile-zone" value={zone} onChange={setZone} disabled={zoneLocked || !mayChange} label={t('profile.timeZone')} testId="profile-zone" />
          </SettingsField>
          <Refused error={error} fields={['timeZone', ...ADDRESS_FIELDS]} />
        </SettingsCardBody>
      </SettingsCard>
    </form>
  );
}

const sameWeek = (a: readonly { day: string; windows: readonly { opens: string; closes: string }[] }[], b: readonly { day: string; windows: readonly { opens: string; closes: string }[] }[]) =>
  JSON.stringify(a.map((d) => [d.day, d.windows.map((w) => [w.opens, w.closes])])) === JSON.stringify(b.map((d) => [d.day, d.windows.map((w) => [w.opens, w.closes])]));

function BusinessHoursCard({ timeZone }: { timeZone: string | null }) {
  const { t, prefs } = useApp();
  const { change } = useSettingsChange();
  const { refused } = useSettingsAccess();
  const read = useToolQuery('settings.business-hours.get', {});
  const [draft, setDraft] = useState<BusinessHours | null>(null);
  const data = read.data;
  const held = data?.hours ?? null;
  const shown = draft ?? held;
  const dirty = draft !== null && (held === null || !sameWeek(draft.weekly, held.weekly));
  const exceptions = held?.exceptions ?? [];
  const save = async () => {
    if (draft === null) return;
    const result = await change({
      tool: 'settings.business-hours.set',
      input: { hours: { weekly: draft.weekly, exceptions } },
      done: () => t('profile.hours.saved'),
      refresh: HOURS_READS,
    });
    if (result.ok) setDraft(null);
  };
  return (
    <SettingsCard
      title={t('profile.hours.title')}
      description={data?.text ?? null}
      footer={
        shown ? (
          <>
            {draft !== null ? (
              <Button variant="ghost" onClick={() => setDraft(null)} data-testid="profile-hours-cancel">
                {t('records.cancel')}
              </Button>
            ) : null}
            <Button variant="primary" size="lg" disabled={!dirty || refused !== null} onClick={() => void save()} data-testid="profile-hours-save">
              {t('profile.save')}
            </Button>
          </>
        ) : null
      }
      data-testid="profile-hours"
    >
      <SettingsCardBody>
        {read.error ? (
          <div className="sm:col-span-2">
            <ReadError error={read.error} onRetry={() => void read.refresh()} />
          </div>
        ) : null}
        {!data ? (
          read.error ? null : <Skeleton className="h-24 w-full sm:col-span-2" />
        ) : shown === null ? (
          <div className="flex flex-col items-start gap-3 sm:col-span-2">
            <p className="text-body text-text-muted">{t('profile.hours.none')}</p>
            <Button variant="secondary" disabled={refused !== null} onClick={() => setDraft(usualWeek(timeZone ?? held?.timeZone ?? prefs.timeZone))} data-testid="profile-hours-add">
              {t('profile.hours.add')}
            </Button>
          </div>
        ) : (
          <div className="flex flex-col gap-3 sm:col-span-2">
            <fieldset className="contents" disabled={refused !== null}>
              <WeeklyWindows hours={shown} onChange={setDraft} schedule={t('profile.hours.title')} idPrefix="profile-hours" />
            </fieldset>
          </div>
        )}
      </SettingsCardBody>
    </SettingsCard>
  );
}
