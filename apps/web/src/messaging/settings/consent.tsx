// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, FieldRow, Icon, Input, Notice, Skeleton, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { Building2, Plus } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard, SettingsSection } from '../../settings/section.tsx';
import { CountryPicker, useCountryName } from '../../shared/country-picker.tsx';

interface Setting<T> {
  value: T;
  setBy: 'default' | 'account' | 'sub-account';
  locked: boolean;
}

interface PostalAddress {
  lines: string[];
  city: string;
  region: string | null;
  postalCode: string | null;
  country: string;
}

interface SendingBusiness {
  id: string;
  name: string;
  setUp: boolean;
  companyNumber: string | null;
  taxId: string | null;
  country: string | null;
  postalAddress: PostalAddress | null;
  version: number;
}

const READS = ['consent-settings.get'] as const;
const BUSINESS_READS = ['sending-businesses.list'] as const;

function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-2 border-b border-border py-4 last:border-b-0 sm:flex-row sm:items-start sm:justify-between">
      <span className="min-w-0 text-body-medium text-text">{label}</span>
      <div className="flex min-w-0 flex-col gap-2 sm:w-96">{children}</div>
    </div>
  );
}

function TextSetting({ field, setting, disabled, hint }: { field: 'recordingNotice' | 'aiDisclosure' | 'confirmationRequest'; setting: Setting<string>; disabled: boolean; hint?: string }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [text, setText] = useState(setting.value);
  return (
    <>
      {hint ? <p className="text-caption text-text-muted">{hint}</p> : null}
      <Textarea value={text} disabled={disabled || setting.locked} onChange={(e) => setText(e.target.value)} className="min-h-16" aria-label={t(`messaging.consent.${field}` as MessageKey)} data-testid={`consent-${field}`} />
      <Button
        size="sm"
        className="w-fit"
        disabled={disabled || setting.locked || (!text.trim() && hint === undefined) || text === setting.value}
        onClick={() => void change({ tool: 'consent-settings.update', input: { [field]: { value: text.trim() } }, done: () => t('messaging.consent.saved'), refresh: READS })}
      >
        {t('messaging.consent.save')}
      </Button>
    </>
  );
}

function Defaults({ readOnly }: { readOnly: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const read = useToolQuery('consent-settings.get', {});
  const s = read.data;
  const flip = (input: object) => void change({ tool: 'consent-settings.update', input, done: () => t('messaging.consent.saved'), refresh: READS });
  return (
    <SettingsCard title={t('messaging.consent.defaults')} data-testid="consent-defaults">
      <div className="flex flex-col px-6 py-1">
        {read.error ? <ReadError error={read.error} onRetry={() => void read.refresh()} /> : null}
        {!s && !read.error ? <Skeleton className="my-3 h-24 w-full" /> : null}
        {s ? (
          <>
            {(['sms', 'email', 'whatsapp'] as const).map((channel) => (
              <Row key={channel} label={t(`messaging.consent.doubleOptIn.${channel}` as MessageKey)}>
                <Switch
                  checked={s.doubleOptIn[channel].value}
                  disabled={readOnly || s.doubleOptIn[channel].locked}
                  onCheckedChange={(on) => flip({ doubleOptIn: { [channel]: { value: on } } })}
                  aria-label={t(`messaging.consent.doubleOptIn.${channel}` as MessageKey)}
                  data-testid={`consent-double-${channel}`}
                />
              </Row>
            ))}
            <Row label={t('messaging.consent.span')}>
              <label className="flex items-center gap-2 text-small text-text-secondary">
                <Switch
                  checked={s.informationalOptOutsSpanChannels.value}
                  disabled={readOnly || s.informationalOptOutsSpanChannels.locked}
                  onCheckedChange={(on) => flip({ informationalOptOutsSpanChannels: { value: on } })}
                  data-testid="consent-span"
                />
                {t('messaging.consent.spanHint')}
              </label>
            </Row>
            <Row label={t('messaging.consent.confirmationRequest')}>
              <TextSetting field="confirmationRequest" setting={s.confirmationRequest} disabled={readOnly} />
            </Row>
            <Row label={t('messaging.consent.recordingNotice')}>
              <TextSetting field="recordingNotice" setting={s.recordingNotice} disabled={readOnly} hint={t('messaging.consent.recordingNoticeOff')} />
            </Row>
            <Row label={t('messaging.consent.aiDisclosure')}>
              <TextSetting field="aiDisclosure" setting={s.aiDisclosure} disabled={readOnly} hint={t('messaging.consent.aiDisclosureOff')} />
            </Row>
            <Row label={t('messaging.consent.retention')}>
              <RetentionSetting setting={s.evidenceRetentionYears} floor={s.floor.evidenceRetentionYears} disabled={readOnly} />
            </Row>
          </>
        ) : null}
      </div>
    </SettingsCard>
  );
}

function RetentionSetting({ setting, floor, disabled }: { setting: Setting<number>; floor: number; disabled: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [years, setYears] = useState(String(setting.value));
  const value = Number.parseInt(years, 10);
  return (
    <div className="flex items-center gap-2">
      <Input type="number" min={floor} className="w-24" value={years} disabled={disabled || setting.locked} onChange={(e) => setYears(e.target.value)} aria-label={t('messaging.consent.retention')} />
      <span className="text-small text-text-muted">{t('messaging.consent.years', { floor })}</span>
      <Button
        size="sm"
        disabled={disabled || setting.locked || !Number.isInteger(value) || value === setting.value}
        onClick={() => void change({ tool: 'consent-settings.update', input: { evidenceRetentionYears: { value } }, done: () => t('messaging.consent.saved'), refresh: READS })}
      >
        {t('messaging.consent.save')}
      </Button>
    </div>
  );
}

function BusinessDialog({ business, open, onClose }: { business: SendingBusiness | null; open: boolean; onClose: () => void }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const [name, setName] = useState(business?.name ?? '');
  const [companyNumber, setCompanyNumber] = useState(business?.companyNumber ?? '');
  const [taxId, setTaxId] = useState(business?.taxId ?? '');
  const [country, setCountry] = useState(business?.country ?? business?.postalAddress?.country ?? '');
  const [lines, setLines] = useState(business?.postalAddress?.lines.join('\n') ?? '');
  const [city, setCity] = useState(business?.postalAddress?.city ?? '');
  const [region, setRegion] = useState(business?.postalAddress?.region ?? '');
  const [postalCode, setPostalCode] = useState(business?.postalAddress?.postalCode ?? '');
  const [problem, setProblem] = useState<string | null>(null);
  const code = country.trim().toUpperCase();
  const address = { lines: lines.split('\n').map((l) => l.trim()).filter(Boolean), city: city.trim(), region: region.trim() || null, postalCode: postalCode.trim() || null, country: code };
  const missing = [
    ...(name.trim() ? [] : [t('messaging.consent.need.name')]),
    ...(companyNumber.trim() || taxId.trim() ? [] : [t('messaging.consent.need.legalId')]),
    ...(address.lines.length > 0 ? [] : [t('messaging.consent.need.address')]),
    ...(address.city ? [] : [t('messaging.consent.need.city')]),
    ...(code.length === 2 ? [] : [t('messaging.consent.need.country')]),
  ];
  const ready = missing.length === 0;
  const save = async () => {
    setProblem(null);
    const legal = { name: name.trim(), country: code, postalAddress: address };
    const done = business
      ? await change({
          tool: 'sending-businesses.update',
          input: { id: business.id, version: business.version, ...legal, companyNumber: companyNumber.trim() || null, taxId: taxId.trim() || null },
          done: () => t('messaging.consent.businessSaved', { name: legal.name }),
          refresh: BUSINESS_READS,
          onError: (error) => {
            setProblem(error.message);
            return true;
          },
        })
      : await change({
          tool: 'sending-businesses.create',
          input: { ...legal, ...(companyNumber.trim() ? { companyNumber: companyNumber.trim() } : {}), ...(taxId.trim() ? { taxId: taxId.trim() } : {}) },
          done: () => t('messaging.consent.businessAdded', { name: legal.name }),
          refresh: BUSINESS_READS,
          onError: (error) => {
            setProblem(error.message);
            return true;
          },
        });
    if (done.ok) onClose();
  };
  const field = (id: string, label: MessageKey, value: string, set: (v: string) => void) => (
    <FieldRow label={t(label)} htmlFor={id}>
      <Input id={id} value={value} onChange={(e) => set(e.target.value)} />
    </FieldRow>
  );
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent title={business ? t('messaging.consent.editBusiness') : t('messaging.consent.addBusiness')} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3">
          {field('sb-name', 'messaging.consent.legalName', name, setName)}
          {field('sb-number', 'messaging.consent.companyNumber', companyNumber, setCompanyNumber)}
          {field('sb-tax', 'messaging.consent.taxId', taxId, setTaxId)}
          <FieldRow label={t('messaging.consent.addressLines')} htmlFor="sb-lines">
            <Textarea id="sb-lines" value={lines} onChange={(e) => setLines(e.target.value)} className="min-h-16" />
          </FieldRow>
          {field('sb-city', 'messaging.consent.city', city, setCity)}
          {field('sb-region', 'messaging.consent.region', region, setRegion)}
          {field('sb-postal', 'messaging.consent.postalCode', postalCode, setPostalCode)}
          <FieldRow label={t('messaging.consent.country')} htmlFor="sb-country">
            <CountryPicker id="sb-country" value={country} onChange={setCountry} />
          </FieldRow>
          {problem ? <Notice tone="danger" title={t('messaging.consent.refused')} description={problem} /> : null}
          {ready ? null : (
            <p className="text-small text-text-muted" data-testid="business-missing">
              {t('messaging.consent.missing', { fields: format.list(missing) })}
            </p>
          )}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!ready} onClick={() => void save()} data-testid="business-save">
              {t('messaging.consent.save')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function Businesses({ readOnly }: { readOnly: boolean }) {
  const { t } = useApp();
  const countryName = useCountryName();
  const list = useToolQuery('sending-businesses.list', { limit: 100 });
  const [editing, setEditing] = useState<SendingBusiness | 'new' | null>(null);
  const rows = list.data?.sendingBusinesses ?? [];
  return (
    <SettingsCard
      title={t('messaging.consent.businesses')}
      data-testid="sending-businesses"
      aside={
        <Button size="sm" disabled={readOnly} onClick={() => setEditing('new')} data-testid="business-add">
          <Icon icon={Plus} size="sm" />
          {t('messaging.consent.addBusiness')}
        </Button>
      }
    >
      {list.error ? (
        <div className="px-6 py-4">
          <ReadError error={list.error} onRetry={() => void list.refresh()} />
        </div>
      ) : null}
      {!list.data && !list.error ? <Skeleton className="m-6 h-16" /> : null}
      {rows.length ? (
          <Table aria-label={t('messaging.consent.businesses')}>
            <TableHeader>
              <TableRow>
                <TableHead className="ps-6">{t('messaging.consent.legalName')}</TableHead>
                <TableHead>{t('messaging.consent.legalIds')}</TableHead>
                <TableHead>{t('messaging.consent.country')}</TableHead>
                <TableHead className="pe-6">
                  <span className="sr-only">{t('settings.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {rows.map((b) => (
                <TableRow key={b.id} data-testid="sending-business">
                  <TableCell className="ps-6">
                    <span className="flex items-center gap-2">
                      <Icon icon={Building2} size="sm" className="text-text-muted" />
                      <span className="text-body-medium text-text">{b.name}</span>
                      {b.setUp ? null : <Badge tone="warning">{t('messaging.consent.notSetUp')}</Badge>}
                    </span>
                  </TableCell>
                  <TableCell>
                    <span className="text-small text-text-secondary">{[b.companyNumber, b.taxId].filter(Boolean).join(' · ')}</span>
                  </TableCell>
                  <TableCell>
                    <span className="text-small">{countryName(b.country ?? '')}</span>
                  </TableCell>
                  <TableCell className="pe-6 text-end">
                    <Button size="sm" variant="ghost" disabled={readOnly} onClick={() => setEditing(b)}>
                      {t('messaging.consent.edit')}
                    </Button>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
      ) : list.data ? (
        <p className="px-6 py-4 text-small text-text-muted">{t('messaging.consent.noBusinesses')}</p>
      ) : null}
      {editing ? <BusinessDialog key={editing === 'new' ? 'new' : editing.id} business={editing === 'new' ? null : editing} open onClose={() => setEditing(null)} /> : null}
    </SettingsCard>
  );
}

export function ConsentSection() {
  const { t } = useApp();
  const { refused } = useSettingsAccess();
  const readOnly = refused !== null;
  return (
    <SettingsSection width="form" data-testid="settings-consent">
      <SectionHeader title={t('settings.section.consent')} />
      <ReadOnlyNotice />
      <Defaults readOnly={readOnly} />
      <Businesses readOnly={readOnly} />
    </SettingsSection>
  );
}
