// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Combobox, FieldRow, Icon, Input } from '@mados/ui';
import { Plus, X } from 'lucide-react';
import { useId, useMemo, useState } from 'react';
import { timeZoneNames } from '@mados/shared/local-time';
import { addressLines } from '@mados/shared';
import { displayPhone } from '@mados/shared/phone';
import { useBootSession } from '../../api/boot.ts';
import { useApp } from '../../app-context.tsx';
import { CountryPicker, useCountryName } from '../../shared/country-picker.tsx';
import type { RecordRow } from '../types.ts';

interface Address {
  lines: string[];
  city: string;
  region: string | null;
  postalCode: string | null;
  country: string;
}
interface ContactValue {
  value: string;
  label: string | null;
  primary: boolean;
}

export function addressOf(row: RecordRow): Address | null {
  const a = row['address'];
  if (typeof a !== 'object' || a === null) return null;
  const v = a as Partial<Address>;
  return { lines: Array.isArray(v.lines) ? v.lines : [], city: v.city ?? '', region: v.region ?? null, postalCode: v.postalCode ?? null, country: v.country ?? '' };
}

export function valuesOf(row: RecordRow, key: 'emails' | 'phones'): ContactValue[] {
  const list = row[key];
  return Array.isArray(list) ? list.filter((v): v is ContactValue => typeof v === 'object' && v !== null && typeof (v as ContactValue).value === 'string') : [];
}

export interface ContactGeneralProps {
  row: RecordRow;
  readOnly: boolean;
  onSave: (input: Record<string, unknown>, field: string) => Promise<boolean>;
}

export function ContactGeneral({ row, onSave, readOnly }: ContactGeneralProps) {
  const { t } = useApp();
  const address = addressOf(row);
  const zone = typeof row['timeZone'] === 'string' ? row['timeZone'] : '';
  const zones = useMemo(() => readOnly ? [] : timeZoneNames(zone).map((z) => ({ id: z, label: z.replace(/_/g, ' ') })), [zone, readOnly]);
  return (
    <div className="flex flex-col gap-3" data-testid="contact-general">
      <AddressItem readOnly={readOnly} address={address} onSave={(next) => onSave({ address: next }, t('records.contact.field.address'))} />
      <FieldRow label={t('records.contact.field.timeZone')} htmlFor="contact-time-zone">
        {!readOnly ? (
          <Combobox
            id="contact-time-zone"
            options={zones}
            value={zone}
            valueLabel={zone}
            text={{ label: t('records.contact.field.timeZone'), placeholder: t('records.contact.timeZone.pick'), search: t('records.contact.timeZone.search'), empty: t('records.contact.timeZone.none') }}
            onValueChange={(next) => void onSave({ timeZone: next ?? null }, t('records.contact.field.timeZone'))}
          />
        ) : (
          <span id="contact-time-zone" className="text-body text-text">{zone || '–'}</span>
        )}
      </FieldRow>
      <ValuesItem readOnly={readOnly} kind="emails" values={valuesOf(row, 'emails')} onSave={(next) => onSave({ emails: next }, t('records.contact.field.emails'))} />
      <ValuesItem readOnly={readOnly} kind="phones" values={valuesOf(row, 'phones')} onSave={(next) => onSave({ phones: next }, t('records.contact.field.phones'))} />
    </div>
  );
}

export function CompanyAddress({ row, onSave, readOnly }: ContactGeneralProps) {
  const { t } = useApp();
  const city = typeof row['city'] === 'string' ? row['city'] : '';
  const stored = addressOf(row);
  return (
    <AddressItem
      readOnly={readOnly}
      address={stored && { ...stored, city }}
      city={city}
      onSave={(next) => {
        const { city: town = null, ...address } = next ?? {};
        return onSave({ address: next && address, city: town }, t('records.contact.field.address'));
      }}
    />
  );
}

function AddressItem({ address, city = '', onSave, readOnly }: { readOnly: boolean; address: Address | null; city?: string; onSave: (next: Address | null) => Promise<boolean> }) {
  const { t } = useApp();
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState({ street: '', city: '', region: '', postalCode: '', country: '' });
  const countryName = useCountryName();
  const countryId = useId();
  const home = useBootSession().data?.country ?? '';

  const open = () => {
    setDraft({
      street: address?.lines.join(', ') ?? '',
      city: address?.city ?? city,
      region: address?.region ?? '',
      postalCode: address?.postalCode ?? '',
      country: address?.country ?? home,
    });
    setEditing(true);
  };
  const empty = !draft.street.trim() && !draft.city.trim() && !draft.region.trim() && !draft.postalCode.trim();
  const ready = empty || (draft.street.trim() !== '' && draft.city.trim() !== '' && draft.country !== '');
  const save = async () => {
    const next = empty
      ? null
      : { lines: [draft.street.trim()], city: draft.city.trim(), region: draft.region.trim() || null, postalCode: draft.postalCode.trim() || null, country: draft.country };
    if (await onSave(next)) setEditing(false);
  };

  const shown = address ? addressLines(address, countryName) : [];

  if (readOnly || !editing) {
    const lines = shown.length ? shown.map((line) => <span key={line} className="block"><bdi>{line}</bdi></span>) : <span className="text-text-muted">–</span>;
    return (
      <div className="flex flex-col gap-1" data-testid="field-address">
        <span className="text-small text-text-muted">{t('records.contact.field.address')}</span>
        {readOnly ? <div className="text-body wrap-anywhere text-text">{lines}</div> : (
          <button type="button" className="tap-area rounded-sm text-start text-body text-text hover:bg-hover pointer-coarse:relative" onClick={open} data-testid="address-edit">
            {lines}
          </button>
        )}
      </div>
    );
  }
  return (
    <form
      className="flex flex-col gap-2 rounded-md border border-border bg-surface p-3"
      onSubmit={(e) => {
        e.preventDefault();
        if (ready) void save();
      }}
      data-testid="address-form"
    >
      <span className="text-small-medium text-text">{t('records.contact.field.address')}</span>
      <Input aria-label={t('records.contact.address.street')} placeholder={t('records.contact.address.street')} value={draft.street} onChange={(e) => setDraft({ ...draft, street: e.target.value })} />
      <Input aria-label={t('records.contact.field.city')} placeholder={t('records.contact.field.city')} value={draft.city} onChange={(e) => setDraft({ ...draft, city: e.target.value })} />
      <div className="flex gap-2">
        <Input aria-label={t('records.contact.address.region')} placeholder={t('records.contact.address.region')} value={draft.region} onChange={(e) => setDraft({ ...draft, region: e.target.value })} />
        <Input aria-label={t('records.contact.address.postalCode')} placeholder={t('records.contact.address.postalCode')} value={draft.postalCode} onChange={(e) => setDraft({ ...draft, postalCode: e.target.value })} />
      </div>
      <CountryPicker id={countryId} label={t('records.contact.address.country')} value={draft.country} onChange={(country) => setDraft({ ...draft, country })} />
      {!ready ? <p className="text-small text-text-muted">{t('records.contact.address.needs')}</p> : null}
      <div className="flex justify-end gap-2">
        <Button variant="ghost" size="sm" type="button" onClick={() => setEditing(false)}>
          {t('records.cancel')}
        </Button>
        <Button variant="primary" size="sm" type="submit" disabled={!ready} data-testid="address-save">
          {t('records.save')}
        </Button>
      </div>
    </form>
  );
}

function ValuesItem({ kind, values, onSave, readOnly }: { readOnly: boolean; kind: 'emails' | 'phones'; values: ContactValue[]; onSave: (next: { value: string; label: string | null; primary: boolean }[]) => Promise<boolean> }) {
  const { t } = useApp();
  const [adding, setAdding] = useState('');
  const others = values.filter((v) => !v.primary);
  const shown = kind === 'phones' ? displayPhone : String;
  const label = kind === 'emails' ? t('records.contact.field.emails') : t('records.contact.field.phones');
  const keep = (list: ContactValue[]) => list.map((v) => ({ value: v.value, label: v.label, primary: v.primary }));
  const add = async () => {
    const value = adding.trim();
    if (!value) return;
    if (await onSave([...keep(values), { value, label: null, primary: values.length === 0 }])) setAdding('');
  };
  return (
    <div className="flex flex-col gap-1" data-testid={`field-${kind}`}>
      <span className="text-small text-text-muted">{label}</span>
      {others.map((v) => (
        <div key={v.value} className="flex items-center gap-2">
          <span className="min-w-0 flex-1 wrap-anywhere text-body text-text">{shown(v.value)}</span>
          {!readOnly ? (
            <Button variant="ghost" size="sm" aria-label={`${t('records.contact.makeMain')}: ${shown(v.value)}`} onClick={() => void onSave(keep(values.map((x) => ({ ...x, primary: x.value === v.value }))))} data-testid={`make-main-${kind}`}>
              {t('records.contact.makeMain')}
            </Button>
          ) : null}
          {!readOnly ? (
            <Button variant="ghost" size="icon-sm" className="pointer-coarse:size-control" aria-label={t('records.contact.removeValue', { value: shown(v.value) })} onClick={() => void onSave(keep(values.filter((x) => x.value !== v.value)))}>
              <Icon icon={X} size="sm" />
            </Button>
          ) : null}
        </div>
      ))}
      {!readOnly ? (
        <form
          className="flex items-center gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            void add();
          }}
        >
          <Input
            type={kind === 'emails' ? 'email' : 'tel'}
            aria-label={kind === 'emails' ? t('records.contact.addEmail') : t('records.contact.addPhone')}
            value={adding}
            onChange={(e) => setAdding(e.target.value)}
            data-testid={`add-${kind}`}
          />
          <Button variant="ghost" size="icon-sm" className="pointer-coarse:size-control" type="submit" disabled={!adding.trim()} aria-label={kind === 'emails' ? t('records.contact.addEmail') : t('records.contact.addPhone')}>
            <Icon icon={Plus} size="sm" />
          </Button>
        </form>
      ) : null}
    </div>
  );
}
