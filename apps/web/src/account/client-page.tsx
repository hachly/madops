// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, EmptyState, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Notice, PageHeader, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Tabs, TabsContent, TabsList, TabsTrigger } from '@mados/ui';
import { useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { ArrowLeft, ArrowLeftRight, Building2, Camera, ChevronDown, History, Pause, Play, Trash2, Undo2 } from 'lucide-react';
import { useState, type ChangeEvent, type FormEvent } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { CurrencyPicker } from './currency-picker.tsx';
import { ReadError, useSettingsChange } from '../settings/access.tsx';
import { CopyValue, SettingsCard, SettingsCardBody, SettingsColumns, SettingsField } from '../settings/section.tsx';
import { mayShow, useMay } from '../shared/may.tsx';
import { useToast } from '../shell/toasts.tsx';
import { useOpenClient } from './agency-pages.tsx';
import { HandoverPreviewLists } from './handover-settings.tsx';
import { PlanRoomHint } from './billing-settings.tsx';
import { ClientFeatures } from './client-features.tsx';
import { examplePhone } from '@mados/shared/phone';
import { deviceRegion } from '../i18n/format.ts';
import { CountryPicker } from '../shared/country-picker.tsx';
import { CLIENT_READS, type ClientDetails } from './client-parts.ts';
import { ClientPlan } from './client-plan.tsx';
import { ClientRebilling } from './client-rebilling.tsx';
import { LoadSnapshotDialog, SnapshotHistoryDialog } from './client-snapshot.tsx';
import { ZonePicker } from '../shared/zone-picker.tsx';
import { AppLink, errorOf, FormDialog, SkeletonRows } from './parts.tsx';
import { CLIENT_TABS, type ClientSearch, type ClientTab } from './search.ts';
import { laterLines, linesFrom } from './address-lines.ts';

type Address = NonNullable<ClientDetails['address']>;
type Lockable = ClientDetails['locked'][number];
const LOCK_TOOLS = ['clients.settings.lock'] as const;

export function ClientPage() {
  const { clientId } = useParams({ strict: false });
  const { t } = useApp();
  const { data: client, error, loading, refresh } = useToolQuery('clients.get', clientId ? { id: clientId, includeTrash: true } : null);
  if (!clientId) return null;
  if (client && !error) return <Client key={client.id} client={client} />;
  if (loading) {
    return (
      <div className="px-4 py-5 md:px-6">
        <SkeletonRows rows={5} />
      </div>
    );
  }
  if (error && error.code !== 'not_found') {
    return (
      <div className="px-4 py-5 md:px-6">
        <ReadError error={error} onRetry={() => void refresh()} />
      </div>
    );
  }
  return <EmptyState className="py-16" icon={Building2} title={t('agency.client.notFound')} action={<AppLink href="/agency/sub-accounts">{t('agency.client.back')}</AppLink>} />;
}

function Client({ client }: { client: ClientDetails }) {
  const { t } = useApp();
  const api = useApi();
  const navigate = useNavigate();
  const { openClient } = useOpenClient();
  const { change } = useSettingsChange();
  const search: ClientSearch = useSearch({ strict: false });
  const tabs = client.operatingBusiness ? CLIENT_TABS.filter(id => id !== 'handover') : CLIENT_TABS;
  const tab = tabs.find(id => id === search.tab) ?? 'details';
  const [resumeError, setResumeError] = useState<ToolCallError | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [confirm, setConfirm] = useState('');
  const [loading, setLoading] = useState(false);
  const [history, setHistory] = useState(false);
  const { may, probe } = useMay(LOCK_TOOLS);
  const mayLock = may !== undefined && mayShow(may, 'clients.settings.lock');
  const trashed = client.deletedAt !== null;
  const open = (next: ClientTab) => void navigate({ to: '/agency/sub-accounts/$clientId', params: { clientId: client.id }, search: next === 'details' ? {} : { tab: next } });

  const pause = () => void change({ tool: 'clients.pause', input: { id: client.id }, done: () => t('agency.client.pausedDone'), refresh: CLIENT_READS, manage: false });
  const resume = () => {
    setResumeError(null);
    void change({
      tool: 'clients.resume',
      input: { id: client.id },
      done: () => t('agency.client.resumed'),
      refresh: CLIENT_READS,
      manage: false,
      onError: (refused) => {
        setResumeError(refused);
        return false;
      },
    });
  };
  const restore = () => void change({ tool: 'clients.restore', input: { id: client.id }, done: () => t('agency.client.restored'), refresh: CLIENT_READS, manage: false });

  return (
    <div className="flex flex-col" data-testid="agency-client">
      <PageHeader
        title={
          <span className="inline-flex min-w-0 items-center gap-2">
            <AppLink href="/agency/sub-accounts" aria-label={t('agency.client.back')} className="shrink-0 text-text-muted hover:text-text">
              <Icon icon={ArrowLeft} className="rtl:-scale-x-100" />
            </AppLink>
            <span className="truncate" data-testid="client-name">
              {client.name}
            </span>
            {client.operatingBusiness && <Badge>{t('agency.clients.ownBusiness')}</Badge>}
          </span>
        }
        actions={
          <>
            {trashed ? null : (
              <Button variant="secondary" onClick={() => openClient(client.id)} data-testid="client-open">
                {t('agency.client.switchTo')}
              </Button>
            )}
            <Menu>
              <MenuTrigger asChild>
                <Button variant="primary" data-testid="client-actions">
                  {t('agency.client.actions')}
                  <Icon icon={ChevronDown} size="sm" />
                </Button>
              </MenuTrigger>
              <MenuContent data-testid="client-actions-menu">
                {trashed ? (
                  <MenuItem onSelect={restore} data-testid="client-restore">
                    <Icon icon={Undo2} size="sm" />
                    {t('agency.client.restore')}
                  </MenuItem>
                ) : (
                  <>
                    <MenuItem onSelect={() => setLoading(true)} data-testid="client-snapshot-open">
                      <Icon icon={Camera} size="sm" />
                      {t('agency.client.loadSnapshot')}
                    </MenuItem>
                    <MenuItem onSelect={() => setHistory(true)} data-testid="client-snapshot-history-open">
                      <Icon icon={History} size="sm" />
                      {t('agency.client.snapshotHistory')}
                    </MenuItem>
                    {client.operatingBusiness ? null : (
                      <>
                        <MenuSeparator />
                        {client.pausedAt ? (
                          <MenuItem onSelect={resume} data-testid="client-resume">
                            <Icon icon={Play} size="sm" />
                            {t('agency.client.resume')}
                          </MenuItem>
                        ) : (
                          <MenuItem onSelect={pause} data-testid="client-pause">
                            <Icon icon={Pause} size="sm" />
                            {t('agency.client.pause')}
                          </MenuItem>
                        )}
                        <MenuItem onSelect={() => open('handover')} data-testid="client-hand-over">
                          <Icon icon={ArrowLeftRight} size="sm" />
                          {t('agency.client.handOver')}
                        </MenuItem>
                        <MenuSeparator />
                        <MenuItem
                          className="text-danger"
                          onSelect={() => {
                            setConfirm('');
                            setDeleting(true);
                          }}
                          data-testid="client-delete"
                        >
                          <Icon icon={Trash2} size="sm" />
                          {t('agency.client.delete')}
                        </MenuItem>
                      </>
                    )}
                  </>
                )}
              </MenuContent>
            </Menu>
          </>
        }
      />
      <div className="flex flex-col gap-4 px-4 pb-8 md:px-6">
        {trashed ? (
          <Notice
            tone="warning"
            title={t('agency.client.trashNote')}
            action={
              <Button size="sm" onClick={restore} data-testid="client-restore-here">
                {t('agency.client.restore')}
              </Button>
            }
            data-testid="client-state"
          />
        ) : client.pausedAt ? (
          <Notice
            tone="warning"
            title={t('agency.client.pausedNote')}
            action={
              <span className="flex flex-wrap items-center gap-2">
                <Button size="sm" onClick={resume} data-testid="client-resume-here">
                  {t('agency.client.resume')}
                </Button>
                <PlanRoomHint error={resumeError} path="id" />
              </span>
            }
            data-testid="client-state"
          />
        ) : null}
        <Tabs value={tab} onValueChange={(next) => open(CLIENT_TABS.find((id) => id === next) ?? 'details')}>
          <TabsList aria-label={t('agency.client.tabs')}>
            {tabs.map((id) => (
              <TabsTrigger key={id} value={id} data-testid={`client-tab-${id}`}>
                {t(`agency.client.tab.${id}`)}
              </TabsTrigger>
            ))}
          </TabsList>
          <TabsContent value="details" className="pt-6">
            <Details client={client} mayLock={mayLock} />
          </TabsContent>
          <TabsContent value="features" className="pt-6">
            {trashed ? <InTrash /> : <ClientFeatures client={client} />}
          </TabsContent>
          <TabsContent value="plan" className="pt-6">
            {trashed ? <InTrash /> : <ClientPlan client={client} />}
          </TabsContent>
          <TabsContent value="rebilling" className="pt-6">
            {trashed ? <InTrash /> : <ClientRebilling client={client} />}
          </TabsContent>
          <TabsContent value="handover" className="pt-6">
            <Handover client={client} />
          </TabsContent>
        </Tabs>
      </div>
      {probe}
      <LoadSnapshotDialog client={client} open={loading} onClose={() => setLoading(false)} />
      <SnapshotHistoryDialog client={client} open={history} onClose={() => setHistory(false)} />
      <FormDialog
        open={deleting}
        onClose={() => setDeleting(false)}
        testId="client-delete-dialog"
        tone="danger"
        title={t('agency.client.deleteTitle', { name: client.name })}
        description={t('agency.client.deleteDescription')}
        submit={t('agency.client.delete')}
        disabled={confirm !== client.name}
        fields={['confirmName']}
        onSubmit={async () => {
          try {
            await api.change('clients.delete', { id: client.id, confirmName: confirm });
            api.cache.invalidate(...CLIENT_READS);
            void navigate({ to: '/agency/sub-accounts' });
            return null;
          } catch (caught) {
            return errorOf(caught);
          }
        }}
      >
        {(error) => (
          <FieldRow label={t('agency.client.confirmName', { name: client.name })} htmlFor="confirm-name" error={error?.fieldMessage('confirmName') ?? null}>
            <Input id="confirm-name" value={confirm} onChange={(e) => setConfirm(e.target.value)} autoComplete="off" />
          </FieldRow>
        )}
      </FormDialog>
    </div>
  );
}

function InTrash() {
  const { t } = useApp();
  return <EmptyState className="py-12" icon={Trash2} title={t('agency.client.trashTab')} />;
}

function useClientSave(client: ClientDetails) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const save = async (changes: Omit<ToolInput<'clients.update'>, 'id'>, onSaved?: () => void) => {
    setBusy(true);
    setError(null);
    await change({
      tool: 'clients.update',
      input: { id: client.id, ...changes },
      ...(onSaved ? { apply: onSaved } : {}),
      refresh: CLIENT_READS,
      manage: false,
      done: () => t('agency.client.saved'),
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
  return <Notice tone="danger" className="sm:col-span-2" title={t('account.refused')} description={error.message} data-testid="client-refused" />;
}

function Details({ client, mayLock }: { client: ClientDetails; mayLock: boolean }) {
  return (
    <SettingsColumns>
      <div className="flex min-w-0 flex-col gap-4">
        <GeneralCard key={`${client.name}|${client.brandId}|${client.timeZone}|${client.currency}`} client={client} mayLock={mayLock} />
        {client.deletedAt === null ? <ContactCard client={client} /> : null}
      </div>
      {client.deletedAt === null ? <AddressCard key={JSON.stringify([client.address, client.country])} client={client} mayLock={mayLock} /> : null}
    </SettingsColumns>
  );
}

function LockSwitch({ client, setting, label, mayLock }: { client: ClientDetails; setting: Lockable; label: string; mayLock: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [busy, setBusy] = useState(false);
  if (client.deletedAt !== null || !mayLock) return null;
  const locked = client.locked.includes(setting);
  const flip = async (next: boolean) => {
    setBusy(true);
    await change({
      tool: 'clients.settings.lock',
      input: { id: client.id, settings: [setting], locked: next },
      done: () => (next ? t('agency.client.lockDone', { setting: label }) : t('agency.client.unlockDone', { setting: label })),
      refresh: CLIENT_READS,
      manage: false,
    });
    setBusy(false);
  };
  return (
    <label className="flex items-center gap-2 text-small text-text-secondary">
      <Switch checked={locked} disabled={busy} onCheckedChange={(next) => void flip(next)} aria-label={t('agency.client.lockSetting', { setting: label })} data-testid={`client-lock-${setting}`} />
      {t('agency.client.lockedByAgency')}
    </label>
  );
}

const CONTACT_FIELDS = ['contactName', 'email', 'phone', 'website'] as const;
type ContactField = (typeof CONTACT_FIELDS)[number];

function ContactCard({ client }: { client: ClientDetails }) {
  const { t } = useApp();
  const api = useApi();
  const [draft, setDraft] = useState<Partial<Record<ContactField, string>>>({});
  const { save, busy, error, fieldError } = useClientSave(client);
  const field = (key: ContactField) => ({
    value: draft[key] ?? client[key] ?? '',
    onChange: (event: ChangeEvent<HTMLInputElement>) => {
      const value = event.target.value;
      setDraft((current) => {
        const next = { ...current, [key]: value };
        if (!busy && value === (client[key] ?? '')) delete next[key];
        return next;
      });
    },
  });
  const changes: Partial<Pick<ClientDetails, ContactField>> = {};
  for (const key of CONTACT_FIELDS) {
    const text = draft[key];
    if (text === undefined) continue;
    const value = text.trim() || null;
    if (value !== client[key]) changes[key] = value;
  }
  const dirty = Object.keys(changes).length > 0;
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (!dirty || busy) return;
    void save(changes, () => {
      api.cache.update<ClientDetails>('clients.get', (held) => held.id === client.id ? { ...held, ...changes } : held);
      setDraft((current) => {
        const next = { ...current };
        for (const key of CONTACT_FIELDS) if (current[key] === draft[key]) delete next[key];
        return next;
      });
    });
  };
  return (
    <form onSubmit={submit} className="contents">
      <SettingsCard
        title={t('agency.contact.title')}
        footer={
          <Button type="submit" variant="primary" size="lg" disabled={!dirty || busy} data-testid="client-contact-save">
            {t('agency.client.save')}
          </Button>
        }
        data-testid="client-contact"
      >
        <SettingsCardBody>
          <SettingsField label={t('agency.contact.name')} htmlFor="detail-contact-name" error={fieldError('contactName')}>
            <Input id="detail-contact-name" {...field('contactName')} autoComplete="off" />
          </SettingsField>
          <SettingsField half label={t('agency.contact.email')} htmlFor="detail-email" error={fieldError('email')}>
            <Input id="detail-email" inputMode="email" {...field('email')} autoComplete="off" />
          </SettingsField>
          <SettingsField half label={t('agency.contact.phone')} htmlFor="detail-phone" error={fieldError('phone')}>
            <Input id="detail-phone" inputMode="tel" placeholder={examplePhone(client.address?.country ?? client.country ?? deviceRegion())} {...field('phone')} autoComplete="off" />
          </SettingsField>
          <SettingsField label={t('agency.contact.website')} htmlFor="detail-website" error={fieldError('website')}>
            <Input id="detail-website" inputMode="url" placeholder={t('agency.contact.websitePlaceholder')} {...field('website')} autoComplete="off" />
          </SettingsField>
          <Refused error={error} fields={['contactName', 'email', 'phone', 'website']} />
        </SettingsCardBody>
      </SettingsCard>
    </form>
  );
}

function GeneralCard({ client, mayLock }: { client: ClientDetails; mayLock: boolean }) {
  const { t } = useApp();
  const brands = useToolQuery('brands.list', {});
  const [name, setName] = useState(client.name);
  const [brandId, setBrandId] = useState(client.brandId);
  const [zone, setZone] = useState(client.timeZone);
  const [currency, setCurrency] = useState(client.currency);
  const { save, busy, error, fieldError } = useClientSave(client);
  const trashed = client.deletedAt !== null;
  const changes = {
    ...(name.trim() !== client.name ? { name: name.trim() } : {}),
    ...(brandId !== client.brandId ? { brandId } : {}),
    ...(zone !== client.timeZone ? { timeZone: zone } : {}),
    ...(currency !== client.currency ? { currency } : {}),
  };
  const dirty = Object.keys(changes).length > 0;
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (dirty && !busy && !trashed && name.trim()) void save(changes);
  };
  return (
    <form onSubmit={submit} className="contents">
      <SettingsCard
        title={t('agency.client.general')}
        aside={
          <span className="flex min-w-0 items-center gap-2 text-small text-text-muted">
            {t('agency.client.id')}
            <CopyValue className="max-w-48" value={client.id} copyLabel={t('agency.client.id.copy')} copiedLabel={t('agency.client.id.copied')} data-testid="client-id" />
          </span>
        }
        footer={
          <Button type="submit" variant="primary" size="lg" disabled={!dirty || busy || trashed || !name.trim()} data-testid="client-save">
            {t('agency.client.save')}
          </Button>
        }
        data-testid="client-general"
      >
        <SettingsCardBody>
          <SettingsField label={t('agency.client.field.name')} htmlFor="detail-name" error={fieldError('name')} aside={<LockSwitch client={client} setting="name" label={t('agency.client.field.name')} mayLock={mayLock} />}>
            <Input id="detail-name" value={name} onChange={(e) => setName(e.target.value)} disabled={trashed} autoComplete="off" />
          </SettingsField>
          <SettingsField half label={t('agency.client.field.brand')} htmlFor="detail-brand" error={fieldError('brandId')} aside={<LockSwitch client={client} setting="brand" label={t('agency.client.field.brand')} mayLock={mayLock} />}>
            <Select value={brandId} onValueChange={setBrandId} disabled={trashed}>
              <SelectTrigger id="detail-brand">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {(brands.data?.brands ?? [{ id: client.brandId, name: '…' }]).map((b) => (
                  <SelectItem key={b.id} value={b.id}>
                    {b.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </SettingsField>
          <SettingsField half label={t('agency.client.field.timeZone')} htmlFor="detail-zone" error={fieldError('timeZone')} aside={<LockSwitch client={client} setting="timeZone" label={t('agency.client.field.timeZone')} mayLock={mayLock} />}>
            <ZonePicker id="detail-zone" value={zone} onChange={setZone} disabled={trashed} label={t('agency.client.field.timeZone')} testId="detail-zone" />
          </SettingsField>
          <SettingsField half label={t('profile.currency')} htmlFor="client-currency" hint={t('profile.currencyHint')} error={fieldError('currency')}>
            <CurrencyPicker id="client-currency" value={currency} onChange={setCurrency} disabled={trashed} testId="client-currency" />
          </SettingsField>
          {trashed || !mayLock ? null : (
            <SettingsField label={t('agency.client.field.logo')} hint={t('agency.client.field.logoNote')}>
              <LockSwitch client={client} setting="logo" label={t('agency.client.field.logo')} mayLock={mayLock} />
            </SettingsField>
          )}
          <Refused error={error} fields={['name', 'brandId', 'timeZone', 'currency']} />
        </SettingsCardBody>
      </SettingsCard>
    </form>
  );
}

const canon = (a: Address) => JSON.stringify([a.lines, a.city, a.region ?? null, a.postalCode ?? null, a.country]);

function AddressCard({ client, mayLock }: { client: ClientDetails; mayLock: boolean }) {
  const { t } = useApp();
  const [line1, setLine1] = useState(client.address?.lines[0] ?? '');
  const [line2, setLine2] = useState(laterLines(client.address?.lines));
  const [city, setCity] = useState(client.address?.city ?? '');
  const [region, setRegion] = useState(client.address?.region ?? '');
  const [postal, setPostal] = useState(client.address?.postalCode ?? '');
  const startCountry = (client.address?.country ?? client.country ?? '').toUpperCase();
  const [country, setCountry] = useState(startCountry);
  const { save, busy, error, fieldError } = useClientSave(client);

  const address: Address | null = [line1, line2, city, region, postal].some((v) => v.trim())
    ? { lines: linesFrom(line1, line2, client.address?.lines), city: city.trim(), region: region.trim() || null, postalCode: postal.trim() || null, country: country.trim().toUpperCase() }
    : null;
  const nextCountry = country.trim().toUpperCase();
  const changes = {
    ...(address && (client.address === null || canon(address) !== canon(client.address)) ? { address } : {}),
    ...(nextCountry && nextCountry !== startCountry.toUpperCase() ? { country: nextCountry } : {}),
  };
  const dirty = Object.keys(changes).length > 0;
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (dirty && !busy) void save(changes);
  };
  return (
    <form onSubmit={submit} className="contents">
      <SettingsCard
        title={t('agency.client.address')}
        aside={<LockSwitch client={client} setting="address" label={t('agency.client.address')} mayLock={mayLock} />}
        footer={
          <Button type="submit" variant="primary" size="lg" disabled={!dirty || busy} data-testid="client-address-save">
            {t('agency.client.save')}
          </Button>
        }
        data-testid="client-address"
      >
        <SettingsCardBody>
          <SettingsField label={t('agency.client.field.street')} htmlFor="detail-line1" error={fieldError('address.lines')}>
            <Input id="detail-line1" value={line1} onChange={(e) => setLine1(e.target.value)} autoComplete="off" />
          </SettingsField>
          <SettingsField label={t('agency.client.field.line2')} htmlFor="detail-line2">
            <Input id="detail-line2" value={line2} onChange={(e) => setLine2(e.target.value)} autoComplete="off" />
          </SettingsField>
          <SettingsField half label={t('agency.client.field.city')} htmlFor="detail-city" error={fieldError('address.city')}>
            <Input id="detail-city" value={city} onChange={(e) => setCity(e.target.value)} autoComplete="off" />
          </SettingsField>
          <SettingsField half label={t('agency.client.field.postalCode')} htmlFor="detail-postal" error={fieldError('address.postalCode')}>
            <Input id="detail-postal" value={postal} onChange={(e) => setPostal(e.target.value)} autoComplete="off" />
          </SettingsField>
          <SettingsField half label={t('agency.client.field.region')} htmlFor="detail-region" error={fieldError('address.region')}>
            <Input id="detail-region" value={region} onChange={(e) => setRegion(e.target.value)} autoComplete="off" />
          </SettingsField>
          <SettingsField half label={t('agency.client.field.country')} htmlFor="detail-country" error={fieldError('address.country') ?? fieldError('country')}>
            <CountryPicker id="detail-country" value={country} onChange={setCountry} />
          </SettingsField>
          <Refused error={error} fields={['address.lines', 'address.city', 'address.postalCode', 'address.region', 'address.country', 'country']} />
        </SettingsCardBody>
      </SettingsCard>
    </form>
  );
}

function Handover({ client }: { client: ClientDetails }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [to, setTo] = useState('');
  const [made, setOffer] = useState<{ id: string; status: string; preview: { moves: string[]; stays: string[] } } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const open = useToolQuery('handovers.list', { subAccountId: client.id, status: 'open' });
  const found = made ?? open.data?.handovers.find((h) => h.subAccountId === client.id) ?? null;
  const read = useToolQuery('handovers.get', found ? { id: found.id } : null);
  const offer = read.data && found && read.data.id === found.id ? read.data : found;
  const start = async () => {
    setError(null);
    try {
      const { data } = await api.change('handovers.start', { subAccountId: client.id, toAccountId: to.trim() });
      setOffer(data);
      toast({ message: t('agency.handover.offered') });
      api.cache.invalidate('handovers.list', 'handovers.get');
    } catch (caught) {
      setError(errorOf(caught).message);
    }
  };
  const cancel = async () => {
    if (!offer) return;
    try {
      const { data } = await api.change('handovers.cancel', { id: offer.id });
      setOffer(data);
      toast({ message: t('agency.handover.withdrawn') });
      api.cache.invalidate('handovers.list', 'handovers.get');
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
  return (
    <SettingsCard className="max-w-200" data-testid="client-handover">
      <div className="flex flex-col gap-4 p-6">
        {offer ? (
          <>
            <div className="flex items-center gap-2">
              <span className="text-body-medium text-text">{t('agency.handover.offer')}</span>
              <Badge tone={offer.status === 'cancelled' ? 'neutral' : 'accent'}>{offer.status}</Badge>
            </div>
            <HandoverPreviewLists preview={offer.preview} />
            {offer.status === 'open' ? (
              <div>
                <Button variant="danger" onClick={() => void cancel()}>
                  {t('agency.handover.withdraw')}
                </Button>
              </div>
            ) : null}
          </>
        ) : (
          <form
            className="flex flex-wrap items-end gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              if (to.trim()) void start();
            }}
          >
            <FieldRow label={t('agency.handover.to')} htmlFor="handover-to" error={error} className="w-96 max-w-full">
              <Input id="handover-to" value={to} onChange={(e) => setTo(e.target.value)} />
            </FieldRow>
            <Button variant="primary" type="submit" disabled={!to.trim()} data-testid="handover-start">
              {t('agency.handover.start')}
            </Button>
          </form>
        )}
      </div>
    </SettingsCard>
  );
}
