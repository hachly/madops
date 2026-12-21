// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, ChoiceCards, Dialog, DialogContent, FieldRow, Input, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sheet, SheetContent, Switch, Textarea, type ChoiceCardOption } from '@mados/ui';
import { Building2, Rocket, UserRound } from 'lucide-react';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { useParams } from '@tanstack/react-router';
import { track } from '../../api/analytics.ts';
import { useToolQuery } from '../../api/api-context.tsx';
import { useBootSession } from '../../api/boot.ts';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useSettingsChange } from '../../settings/access.tsx';
import { DetailList, DetailRow } from '../../money/payments/list-parts.tsx';
import { AddressFields, addressOf, draftOf, useNoAddress, type AddressDraft } from './address-fields.tsx';
import { AddressText } from './details.tsx';
import { useDraft } from '../../shared/drafts.ts';
import { contactOf, registrationOf } from './known-business.ts';
import { StatusBadge } from './phone-status.tsx';
import { displayPhone } from '@mados/shared/phone';
import { ProviderText } from '../../shared/provider-text.tsx';

export type BrandRead = ToolOutput<'a2p-brands.get'>;
type BrandType = BrandRead['type'];
type Feedback = BrandRead['feedback'][number];
type Money = { amountMicros: number; currency: string };

const REFRESH = ['a2p-brands.list', 'a2p-registrations.list'] as const;
const TYPE_ICONS = { 'low-volume': Rocket, standard: Building2, 'sole-proprietor': UserRound } as const;
type AppealCategory = BrandRead['appealCategories'][number];
type EntityType = NonNullable<ToolInput<'a2p-brands.create'>['entityType']>;
type Industry = NonNullable<ToolInput<'a2p-brands.create'>['industry']>;
const ENTITY_TYPES: readonly EntityType[] = ['sole-proprietorship', 'llc', 'corporation', 'partnership', 'co-operative', 'non-profit', 'government'];
const INDUSTRIES: readonly Industry[] = [
  'agriculture',
  'automotive',
  'banking',
  'construction',
  'consumer',
  'education',
  'electronics',
  'energy',
  'engineering',
  'fast-moving-consumer-goods',
  'financial',
  'fintech',
  'food-and-beverage',
  'government',
  'healthcare',
  'hospitality',
  'insurance',
  'jewelry',
  'legal',
  'manufacturing',
  'media',
  'not-for-profit',
  'oil-and-gas',
  'online',
  'professional-services',
  'raw-materials',
  'real-estate',
  'religion',
  'retail',
  'technology',
  'telecommunications',
  'transportation',
  'travel',
];

function useBrandFees() {
  const { format } = useApp();
  const read = useToolQuery('a2p-brands.types', {});
  const money = (m: Money | null | undefined) => (m === undefined || m === null ? null : format.micros(m.amountMicros, m.currency));
  return { read, money, later: read.data?.later };
}

const FIELD_LABEL: Readonly<Record<string, MessageKey>> = {
  taxId: 'messaging.phone.taxId',
  legalName: 'messaging.phone.legalName',
  address: 'messaging.phone.businessAddress',
  website: 'messaging.phone.website',
  stock: 'messaging.phone.brand.stock',
  entityType: 'messaging.phone.brand.entityType',
};

type HasNumber = 'yes' | 'no';
type Volume = 'few' | 'many';
const kindFor = (hasNumber: HasNumber, volume: Volume): BrandType => (hasNumber === 'no' ? 'sole-proprietor' : volume === 'many' ? 'standard' : 'low-volume');

interface BrandDraft {
  type: BrandType;
  hasNumber: HasNumber;
  volume: Volume;
  choosing: boolean;
  legalName: string;
  taxId: string;
  website: string;
  name: string;
  email: string;
  phone: string;
  listed: boolean;
  exchange: string;
  ticker: string;
  address: AddressDraft;
  entityType: EntityType | '';
  industry: Industry | '';
}

function useKnownBrand(enabled: boolean): Partial<Pick<BrandDraft, 'legalName' | 'taxId' | 'website' | 'name' | 'email' | 'phone' | 'address'>> | undefined {
  const { subAccountId } = useParams({ strict: false });
  const profile = useToolQuery('clients.get', enabled && subAccountId ? { id: subAccountId } : null);
  const businesses = useToolQuery('sending-businesses.list', enabled ? { limit: 100 } : null);
  const user = useBootSession().data?.user ?? null;
  if (!enabled || profile.loading || businesses.loading) return undefined;
  const p = profile.data;
  const business = businesses.data?.sendingBusinesses.find((b) => subAccountId !== undefined && b.subAccountIds.includes(subAccountId)) ?? null;
  const address = business?.postalAddress ?? p?.address ?? null;
  const contact = contactOf(p, user);
  const known = {
    legalName: business?.name ?? p?.name,
    taxId: registrationOf(business?.country ?? address?.country ?? null, business?.companyNumber ?? null, business?.taxId ?? null)?.number,
    website: p?.website ?? undefined,
    name: contact?.name,
    email: contact?.email ?? undefined,
    phone: p?.contactName ? (p.phone ?? undefined) : undefined,
    address: address === null ? undefined : draftOf({ ...address, region: address.region ?? null, postalCode: address.postalCode ?? null }),
  };
  return Object.fromEntries(Object.entries(known).filter(([, v]) => v !== undefined && v !== null && v !== ''));
}

export function BrandDialog({ open, onClose, brand = null }: { open: boolean; onClose: () => void; brand?: BrandRead | null }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const fees = useBrandFees();
  const draft = useDraft<BrandDraft>(brand ? `brand:${brand.id}` : 'brand:new');
  const was = draft.start;
  const [hasNumber, setHasNumber] = useState<HasNumber>(was?.hasNumber ?? 'yes');
  const [volume, setVolume] = useState<Volume>(was?.volume ?? 'few');
  const [choosing, setChoosing] = useState(was?.choosing ?? false);
  const [chosen, setType] = useState<BrandType>(was?.type ?? brand?.type ?? 'low-volume');
  const type: BrandType = brand ? brand.type : choosing ? chosen : kindFor(hasNumber, volume);
  const [legalName, setLegalName] = useState(was?.legalName ?? brand?.legalName ?? '');
  const [taxId, setTaxId] = useState(was?.taxId ?? brand?.taxId ?? '');
  const [website, setWebsite] = useState(was?.website ?? brand?.website ?? '');
  const [name, setName] = useState(was?.name ?? brand?.contact?.name ?? '');
  const [email, setEmail] = useState(was?.email ?? brand?.contact?.email ?? '');
  const [phone, setPhone] = useState(was?.phone ?? brand?.contact?.phone ?? '');
  const [listed, setListed] = useState(was?.listed ?? (brand?.stock !== null && brand?.stock !== undefined));
  const [exchange, setExchange] = useState(was?.exchange ?? brand?.stock?.exchange ?? '');
  const [ticker, setTicker] = useState(was?.ticker ?? brand?.stock?.ticker ?? '');
  const businessAddress = useNoAddress();
  const noAddress = businessAddress.country === '' ? { ...businessAddress, country: 'US' } : businessAddress;
  const [address, setAddress] = useState<AddressDraft>(was?.address ?? (brand ? draftOf(brand.address, noAddress) : noAddress));
  const [entityType, setEntityType] = useState<EntityType | ''>(was?.entityType ?? brand?.entityType ?? '');
  const [industry, setIndustry] = useState<Industry | ''>(was?.industry ?? brand?.industry ?? '');
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    if (open) draft.keep({ type: chosen, hasNumber, volume, choosing, legalName, taxId, website, name, email, phone, listed, exchange, ticker, address, entityType, industry });
  }, [open, chosen, hasNumber, volume, choosing, legalName, taxId, website, name, email, phone, listed, exchange, ticker, address, entityType, industry]);
  const fresh = open && brand === null && was === undefined;
  const known = useKnownBrand(fresh);
  const filled = useRef(false);
  useEffect(() => {
    if (!fresh || known === undefined || filled.current) return;
    filled.current = true;
    const keep = (now: string, given: string | undefined) => (now.trim() === '' && given !== undefined ? given : now);
    setLegalName((now) => keep(now, known.legalName));
    if (known.taxId !== undefined) setHasNumber('yes');
    setTaxId((now) => keep(now, known.taxId));
    setWebsite((now) => keep(now, known.website));
    setName((now) => keep(now, known.name));
    setEmail((now) => keep(now, known.email));
    setPhone((now) => keep(now, known.phone));
    const at = known.address;
    if (at !== undefined) setAddress((now) => (now.lines.trim() === '' && now.city.trim() === '' && now.region.trim() === '' && now.postal.trim() === '' ? at : now));
  }, [fresh, known]);
  const postal = addressOf(address);
  const sole = type === 'sole-proprietor';
  const stock = listed && !sole && exchange.trim() && ticker.trim() ? { exchange: exchange.trim().toUpperCase(), ticker: ticker.trim().toUpperCase() } : null;
  const ready = legalName.trim() !== '' && postal !== null && name.trim() !== '' && email.trim() !== '' && phone.trim() !== '' && (sole || (taxId.trim() !== '' && entityType !== '' && industry !== '')) && (!listed || sole || stock !== null);
  const at = (field: string): Feedback[] => (brand?.feedback ?? []).filter((f) => f.field === field || (f.field === null && field === 'legalName' && brand?.rejectedField === null));
  const save = async () => {
    setProblem(null);
    const contact = { name: name.trim(), email: email.trim(), phone: phone.trim() };
    const filed = {
      legalName: legalName.trim(),
      ...(taxId.trim() && !sole ? { taxId: taxId.trim() } : {}),
      ...(entityType !== '' && !sole ? { entityType } : {}),
      ...(industry !== '' ? { industry } : {}),
      ...(postal ? { address: postal } : {}),
      ...(website.trim() ? { website: website.trim() } : {}),
      contact,
    };
    const done = brand
      ? await change({
          tool: 'a2p-brands.update',
          input: { id: brand.id, ...filed, stock, resubmit: true } satisfies ToolInput<'a2p-brands.update'>,
          done: () => t('messaging.phone.brand.resubmitted'),
          refresh: REFRESH,
          undoable: false,
          onError: (error) => {
            setProblem(error.message);
            return true;
          },
        })
      : await change({
          tool: 'a2p-brands.create',
          input: { type, ...filed, ...(stock ? { stock } : {}) } satisfies ToolInput<'a2p-brands.create'>,
          done: () => t('messaging.phone.brandSubmitted'),
          refresh: REFRESH,
          onError: (error) => {
            setProblem(error.message);
            return true;
          },
        });
    if (!done.ok) return;
    if (!brand) track('a2p-brand.submitted', { type });
    draft.clear();
    onClose();
  };
  useEffect(() => {
    if (open && !brand) track('a2p-brand.started');
  }, [open, brand]);
  const said = (field: string) => {
    const words = at(field).map((f) => f.message).join(' ');
    return words === '' ? undefined : <span data-testid="brand-feedback-at">{words}</span>;
  };
  const field = (id: string, key: string, label: MessageKey, value: string, set: (v: string) => void, hint?: string) => (
    <FieldRow label={t(label)} htmlFor={id} error={said(key)}>
      <Input id={id} value={value} onChange={(e) => set(e.target.value)} aria-invalid={at(key).length > 0 || undefined} />
      {hint === undefined ? null : <p className="pt-1 text-small text-text-muted">{hint}</p>}
    </FieldRow>
  );
  const fee = (kind: BrandType): string | null => {
    const money = fees.money((fees.read.data?.types ?? []).find((k) => k.type === kind)?.fee);
    return money === null ? null : t('messaging.phone.brandAsk.fee', { fee: money });
  };
  const options: ChoiceCardOption[] = (fees.read.data?.types ?? []).map((k) => ({
    value: k.type,
    icon: TYPE_ICONS[k.type],
    title: t(`messaging.phone.brandType.${k.type}`),
    description: t(`messaging.phone.brandType.${k.type}.line`),
    example: [k.suggested ? t('messaging.phone.brandType.suggested') : null, fees.money(k.fee) === null ? null : t('messaging.phone.brand.feeOnce', { fee: fees.money(k.fee) ?? '' })].filter((p): p is string => p !== null).join(' · '),
  }));
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent title={t(brand ? 'messaging.phone.brand.fixTitle' : 'messaging.phone.addBrand')} description={t(brand ? 'messaging.phone.brand.fixHint' : 'messaging.phone.brandHint')} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3">
          {brand ? (
            <>
              <p className="text-small text-text-secondary" data-testid="brand-fix-type">
                {t('messaging.phone.brand.kind', { kind: t(`messaging.phone.brandType.${brand.type}`) })}
              </p>
              {brand.rejectionReason ? <Notice tone="danger" title={t('messaging.phone.brand.carriersSaid')} description={<ProviderText message={brand.rejectionReason} />} /> : null}
            </>
          ) : choosing ? (
            <>
              <ChoiceCards label={t('messaging.phone.brandType')} options={options} value={chosen} onValueChange={(v) => setType(v as BrandType)} className="sm:grid-cols-1 lg:grid-cols-1" itemTestId={(v) => `brand-type-${v}`} />
              <Button size="sm" variant="ghost" className="self-start" onClick={() => setChoosing(false)} data-testid="brand-type-ask">
                {t('messaging.phone.brandAsk.again')}
              </Button>
            </>
          ) : (
            <div className="flex flex-col gap-3" data-testid="brand-type-questions">
              <FieldRow label={t('messaging.phone.brandAsk.number')} htmlFor="brand-has-number">
                <Select value={hasNumber} onValueChange={(v) => setHasNumber(v as HasNumber)}>
                  <SelectTrigger id="brand-has-number" data-testid="brand-has-number">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="yes">{t('messaging.phone.brandAsk.number.yes')}</SelectItem>
                    <SelectItem value="no">{t('messaging.phone.brandAsk.number.no')}</SelectItem>
                  </SelectContent>
                </Select>
              </FieldRow>
              {hasNumber === 'yes' ? (
                <FieldRow label={t('messaging.phone.brandAsk.volume')} htmlFor="brand-volume">
                  <Select value={volume} onValueChange={(v) => setVolume(v as Volume)}>
                    <SelectTrigger id="brand-volume" data-testid="brand-volume">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="few">{t('messaging.phone.brandAsk.volume.few')}</SelectItem>
                      <SelectItem value="many">{t('messaging.phone.brandAsk.volume.many')}</SelectItem>
                    </SelectContent>
                  </Select>
                </FieldRow>
              ) : null}
              <p className="text-small text-text" data-testid="brand-type-picked" data-type={type}>
                {[t('messaging.phone.brandAsk.picked', { kind: t(`messaging.phone.brandType.${type}`), line: t(`messaging.phone.brandType.${type}.line`) }), fee(type)].filter((p) => p !== null).join(' ')}
              </p>
              <Button
                size="sm"
                variant="ghost"
                className="self-start"
                onClick={() => {
                  setType(type);
                  setChoosing(true);
                }}
                data-testid="brand-type-choose"
              >
                {t('messaging.phone.brandAsk.choose')}
              </Button>
            </div>
          )}
          {field('brand-legal', 'legalName', 'messaging.phone.legalName', legalName, setLegalName)}
          {sole ? null : (
            <FieldRow label={t('messaging.phone.brand.entityType')} htmlFor="brand-entity" error={said('entityType')}>
              <Select value={entityType} onValueChange={(v) => setEntityType(v as EntityType)}>
                <SelectTrigger id="brand-entity" data-testid="brand-entity" aria-invalid={at('entityType').length > 0 || undefined}>
                  <SelectValue placeholder={t('messaging.phone.brand.entityTypePlaceholder')} />
                </SelectTrigger>
                <SelectContent>
                  {ENTITY_TYPES.map((v) => (
                    <SelectItem key={v} value={v} data-testid={`brand-entity-${v}`}>
                      {t(`messaging.phone.brand.entityType.${v}`)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FieldRow>
          )}
          <FieldRow label={t('messaging.phone.brand.industry')} htmlFor="brand-industry">
            <Select value={industry} onValueChange={(v) => setIndustry(v as Industry)}>
              <SelectTrigger id="brand-industry" data-testid="brand-industry">
                <SelectValue placeholder={t('messaging.phone.brand.industryPlaceholder')} />
              </SelectTrigger>
              <SelectContent>
                {INDUSTRIES.map((v) => (
                  <SelectItem key={v} value={v} data-testid={`brand-industry-${v}`}>
                    {t(`messaging.phone.brand.industry.${v}`)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          {sole ? null : field('brand-tax', 'taxId', 'messaging.phone.taxId', taxId, setTaxId)}
          <AddressFields id="brand-address" label={t('messaging.phone.businessAddress')} value={address} onChange={setAddress} />
          {at('address').length > 0 ? <p className="text-small text-danger">{said('address')}</p> : null}
          {field('brand-site', 'website', 'messaging.phone.website', website, setWebsite)}
          {field('brand-contact', 'contact', 'messaging.phone.contactName', name, setName)}
          {field('brand-email', 'contact.email', 'messaging.phone.contactEmail', email, setEmail)}
          {field('brand-phone', 'contact.phone', sole ? 'messaging.phone.brand.mobile' : 'messaging.phone.contactPhone', phone, setPhone, sole ? t('messaging.phone.brand.mobileHint') : undefined)}
          {sole ? null : (
            <>
              <label className="flex items-center gap-2 text-small text-text" htmlFor="brand-listed">
                <Switch id="brand-listed" checked={listed} onCheckedChange={setListed} data-testid="brand-listed" />
                {t('messaging.phone.brand.listed')}
              </label>
              {listed ? (
                <>
                  {field('brand-exchange', 'stock', 'messaging.phone.brand.exchange', exchange, setExchange)}
                  {field('brand-ticker', 'stock.ticker', 'messaging.phone.brand.ticker', ticker, setTicker)}
                  <p className="text-small text-text-muted">{t('messaging.phone.brand.listedHint')}</p>
                </>
              ) : null}
            </>
          )}
          {problem ? <Notice tone="danger" title={t('messaging.phone.refused')} description={<ProviderText message={problem} />} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!ready} onClick={() => void save()} data-testid="brand-save">
              {t(brand ? 'messaging.phone.brand.resubmit' : 'messaging.phone.submit')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

type Asking = 'upgrade' | 'appeal' | 'delete' | 'retry-authentication' | 'fix' | null;

function AskDialog({ open, title, lines, fee, confirm, onConfirm, onClose, children, testId, disabled }: { open: boolean; title: string; lines: string[]; fee: string | null; confirm: string; onConfirm: () => void; onClose: () => void; children?: ReactNode; testId: string; disabled?: boolean }) {
  const { t } = useApp();
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent title={title} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3" data-testid={`${testId}-dialog`}>
          <ul className="flex list-disc flex-col gap-1 ps-5 text-small text-text">
            {lines.map((line) => (
              <li key={line}>{line}</li>
            ))}
          </ul>
          {children}
          {fee === null ? null : <p className="text-small text-text-secondary">{fee}</p>}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={disabled === true} onClick={onConfirm} data-testid={`${testId}-confirm`}>
              {confirm}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function BrandState({ brand, readOnly }: { brand: BrandRead; readOnly: boolean }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const [code, setCode] = useState('');
  const lines: { key: string; text: string; tone?: 'danger' | 'success' }[] = [];
  const date = (iso: string | null) => (iso === null ? '' : format.date(new Date(iso)));
  switch (brand.status) {
    case 'pending':
      lines.push({ key: 'status', text: t('messaging.phone.brand.state.pending') });
      break;
    case 'in-review':
      lines.push({ key: 'status', text: t('messaging.phone.brand.state.in-review') });
      break;
    case 'suspended':
    case 'deleting':
    case 'deleted':
      lines.push({ key: 'status', text: t(`messaging.phone.brand.state.${brand.status}`), ...(brand.status === 'suspended' ? { tone: 'danger' as const } : {}) });
      break;
    default:
      break;
  }
  if (brand.rejectionReason && brand.status === 'rejected') lines.push({ key: 'reason', text: brand.rejectionReason, tone: 'danger' });
  for (const f of brand.feedback) if (brand.status === 'rejected' || brand.status === 'approved') lines.push({ key: `feedback-${f.code}`, text: f.field && FIELD_LABEL[f.field] ? t('messaging.phone.brand.feedbackAt', { field: t(FIELD_LABEL[f.field] ?? 'messaging.phone.legalName'), message: f.message }) : f.message, ...(brand.status === 'rejected' ? { tone: 'danger' as const } : {}) });
  const [drawnAt] = useState(() => Date.now());
  const expired = brand.code?.expiresAt ? Date.parse(brand.code.expiresAt) < drawnAt : false;
  if (brand.status === 'awaiting-code' && brand.code) {
    const confirmByCode = brand.actions.includes('confirm-code');
    lines.push({ key: 'code', text: expired ? t('messaging.phone.brand.codeExpired', { phone: displayPhone(brand.code.phone) }) : t(confirmByCode ? 'messaging.phone.brand.codeSent' : 'messaging.phone.brand.replySent', { phone: displayPhone(brand.code.phone), date: date(brand.code.expiresAt) }) });
  }
  if (brand.authentication) lines.push({ key: 'authentication', text: t(`messaging.phone.brand.authentication.${brand.authentication.status}`, { email: brand.authentication.email ?? '' }), ...(brand.authentication.status === 'failed' || brand.authentication.status === 'expired' ? { tone: 'danger' as const } : brand.authentication.status === 'verified' ? { tone: 'success' as const } : {}) });
  if (brand.vetting) lines.push({ key: 'vetting', text: t(`messaging.phone.brand.vetting.${brand.vetting.status}`, { date: date(brand.vetting.requestedAt) }), ...(brand.vetting.status === 'failed' ? { tone: 'danger' as const } : {}) });
  if (brand.appeal) lines.push({ key: 'appeal', text: t(`messaging.phone.brand.appeal.${brand.appeal.status}`, { date: date(brand.appeal.filedAt) }) });
  if (brand.request?.status === 'declined') {
    lines.push({ key: 'request', text: t('messaging.phone.brand.request.declined', { what: t(`messaging.phone.brand.request.kind.${brand.request.kind}`), reason: brand.request.reason ?? '' }), tone: 'danger' });
  }
  if (brand.type === 'sole-proprietor' && brand.status !== 'deleted') lines.push({ key: 'sole', text: t('messaging.phone.brand.soleNote') });
  const tone = (l: (typeof lines)[number]) => (l.tone === 'danger' ? 'text-danger' : l.tone === 'success' ? 'text-success' : 'text-text-secondary');
  return (
    <div className="flex flex-col gap-1" data-testid="brand-state">
      {lines.map((l) => (
        <span key={l.key} className={`text-small ${tone(l)}`} data-testid={`brand-state-${l.key.split('-')[0] ?? l.key}`}>
          {l.key === 'reason' ? <ProviderText message={l.text} /> : l.text}
        </span>
      ))}
      {brand.actions.includes('confirm-code') ? (
        <span className="flex flex-wrap items-center gap-2">
          <Input className="w-32 font-mono" inputMode="numeric" aria-label={t('messaging.phone.code')} placeholder={t('messaging.phone.code')} value={code} onChange={(e) => setCode(e.target.value)} data-testid="brand-code" />
          <Button
            size="sm"
            disabled={readOnly || !code.trim()}
            onClick={() => void change({ tool: 'a2p-brands.update', input: { id: brand.id, code: code.trim() }, done: () => t('messaging.phone.brand.confirmed'), refresh: REFRESH, undoable: false }).then((r) => (r.ok ? setCode('') : undefined))}
            data-testid="brand-code-confirm"
          >
            {t('messaging.phone.confirm')}
          </Button>
        </span>
      ) : null}
    </div>
  );
}

function BrandFacts({ brand }: { brand: BrandRead }) {
  const { t, format } = useApp();
  const parts = [
    brand.trustScore === null ? null : t('messaging.phone.brand.score', { score: String(brand.trustScore) }),
    brand.identity === null ? null : t(`messaging.phone.brand.identity.${brand.identity}`),
    brand.limits.perDay === null ? null : t('messaging.phone.brand.perDay', { count: format.number(brand.limits.perDay) }),
  ].filter((p): p is string => p !== null);
  return (
    <span className="text-small text-text-muted" data-testid="brand-facts">
      {[...parts, brand.limits.campaigns].join(' · ')}
    </span>
  );
}

function BrandSheet({ brand, open, onClose }: { brand: BrandRead; open: boolean; onClose: () => void }) {
  const { t } = useApp();
  return (
    <Sheet open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <SheetContent title={brand.legalName} description={t(`messaging.phone.brandType.${brand.type}`)} closeLabel={t('shell.close')} className="md:w-120" data-testid="brand-details">
        {open ? <BrandDetails brand={brand} /> : null}
      </SheetContent>
    </Sheet>
  );
}

function BrandDetails({ brand }: { brand: BrandRead }) {
  const { t } = useApp();
  const rejected = brand.status === 'rejected' || brand.status === 'suspended';
  const contact = brand.contact;
  return (
    <div className="flex flex-col gap-6">
      <div className="flex flex-col gap-3">
        <span data-testid="brand-details-status">
          <StatusBadge status={brand.status} />
        </span>
        {rejected && (brand.rejectionReason || brand.feedback.length > 0) ? (
          <Notice
            tone="danger"
            title={t('messaging.phone.brand.carriersSaid')}
            description={
              <>
                {brand.rejectionReason ? <span className="block"><ProviderText message={brand.rejectionReason} /></span> : null}
                {brand.feedback.map((f) => (
                  <span key={f.code} className="block">
                    {f.field && FIELD_LABEL[f.field] ? t('messaging.phone.brand.feedbackAt', { field: t(FIELD_LABEL[f.field] ?? 'messaging.phone.legalName'), message: f.message }) : f.message}
                  </span>
                ))}
              </>
            }
          />
        ) : null}
        <BrandFacts brand={brand} />
      </div>
      {contact === null ? null : (
        <DetailList title={t('messaging.phone.detail.filed')}>
          <DetailRow label={t('messaging.phone.brandType')}>{t(`messaging.phone.brandType.${brand.type}`)}</DetailRow>
          <DetailRow label={t('messaging.phone.legalName')}>{brand.legalName}</DetailRow>
          {brand.entityType === null ? null : <DetailRow label={t('messaging.phone.brand.entityType')}>{t(`messaging.phone.brand.entityType.${brand.entityType}`)}</DetailRow>}
          {brand.industry === null ? null : <DetailRow label={t('messaging.phone.brand.industry')}>{t(`messaging.phone.brand.industry.${brand.industry}`)}</DetailRow>}
          {brand.taxId === null ? null : (
            <DetailRow label={t('messaging.phone.detail.taxId')}>
              <Mono className="text-mono-meta">{brand.taxId}</Mono>
            </DetailRow>
          )}
          {brand.address === null ? null : (
            <DetailRow label={t('messaging.phone.businessAddress')}>
              <AddressText address={brand.address} />
            </DetailRow>
          )}
          {brand.website === null ? null : (
            <DetailRow label={t('messaging.phone.website')}>
              <span className="wrap-anywhere">{brand.website}</span>
            </DetailRow>
          )}
          <DetailRow label={t('messaging.phone.detail.contact')}>
            <span className="block">{contact.name}</span>
            <span className="block wrap-anywhere">{contact.email}</span>
            <span className="block">{displayPhone(contact.phone)}</span>
          </DetailRow>
          {brand.stock === null ? null : <DetailRow label={t('messaging.phone.detail.listing')}>{t('messaging.phone.detail.listingValue', { exchange: brand.stock.exchange, ticker: brand.stock.ticker })}</DetailRow>}
        </DetailList>
      )}
      <DetailList title={t('messaging.phone.detail.review')}>
        <DetailRow label={t('messaging.phone.detail.registryId')} testId="brand-details-registry">
          {brand.carrierId === null ? <span className="text-text-muted">{t('messaging.phone.detail.noRegistryId')}</span> : <Mono className="text-mono-meta wrap-anywhere">{brand.carrierId}</Mono>}
        </DetailRow>
      </DetailList>
    </div>
  );
}

export function BrandPanel({ brand, readOnly, campaignButton }: { brand: BrandRead; readOnly: boolean; campaignButton: ReactNode }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const fees = useBrandFees();
  const [showing, setShowing] = useState(false);
  const [asking, setAsking] = useState<Asking>(null);
  const [category, setCategory] = useState<AppealCategory | ''>('');
  const [explanation, setExplanation] = useState('');
  const close = () => setAsking(null);
  const act = async <N extends 'a2p-brands.upgrade' | 'a2p-brands.appeal' | 'a2p-brands.delete' | 'a2p-brands.authentication.retry' | 'a2p-brands.code.resend'>(tool: N, input: ToolInput<N>, done: MessageKey) => {
    const result = await change({ tool, input, done: () => t(done), refresh: REFRESH });
    if (result.ok) close();
  };
  const can = (action: BrandRead['actions'][number]) => brand.actions.includes(action);
  const withheld = brand.contact === null;
  const button = (action: BrandRead['actions'][number], label: MessageKey, onClick: () => void, variant: 'ghost' | 'secondary' = 'ghost') =>
    can(action) ? (
      <Button size="sm" variant={variant} disabled={readOnly || withheld} onClick={onClick} data-testid={`brand-${action}`}>
        {t(label)}
      </Button>
    ) : null;
  const scoreAppeal = brand.appealCategories.length === 1 && brand.appealCategories[0] === 'score';
  const revets = category === 'score' && brand.scoreAppealRevets;
  const later = fees.later;
  const appealFee = revets ? later?.vetting : later?.appeal;
  return (
    <>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="flex flex-wrap items-center gap-2">
          <button type="button" aria-haspopup="dialog" className="rounded-sm text-start text-body-medium text-text underline-offset-2 hover:underline focus-visible:underline" onClick={() => setShowing(true)} data-testid="brand-open">
            {brand.legalName}
          </button>
          <Badge data-testid="brand-type">{t(`messaging.phone.brandType.${brand.type}`)}</Badge>
          <StatusBadge status={brand.status} />
        </span>
        {campaignButton}
      </div>
      <BrandFacts brand={brand} />
      <BrandState brand={brand} readOnly={readOnly} />
      <div className="flex flex-wrap gap-2" data-testid="brand-actions">
        {button('resubmit', 'messaging.phone.brand.fix', () => setAsking('fix'), 'secondary')}
        {button('resend-code', 'messaging.phone.brand.resend', () => void act('a2p-brands.code.resend', { id: brand.id }, 'messaging.phone.brand.resent'))}
        {button('upgrade', 'messaging.phone.brand.upgrade', () => setAsking('upgrade'), 'secondary')}
        {button('retry-authentication', 'messaging.phone.brand.retryAuthentication', () => setAsking('retry-authentication'), 'secondary')}
        {button('appeal', 'messaging.phone.brand.appeal', () => {
          setCategory(scoreAppeal ? 'score' : '');
          setAsking('appeal');
        })}
        {button('delete', 'messaging.phone.brand.delete', () => setAsking('delete'))}
      </div>
      <BrandSheet brand={brand} open={showing} onClose={() => setShowing(false)} />
      {asking === 'fix' ? <BrandDialog open brand={brand} onClose={close} /> : null}
      <AskDialog
        open={asking === 'upgrade'}
        title={t('messaging.phone.brand.upgradeTitle')}
        lines={[t('messaging.phone.brand.upgrade.vetting'), t('messaging.phone.brand.upgrade.campaigns')]}
        fee={later?.vetting ? t('messaging.phone.brand.feeNow', { fee: fees.money(later.vetting) ?? '' }) : null}
        confirm={t('messaging.phone.brand.upgrade')}
        onConfirm={() => void act('a2p-brands.upgrade', { id: brand.id }, 'messaging.phone.brand.upgradeAsked')}
        onClose={close}
        testId="brand-upgrade"
      />
      <AskDialog
        open={asking === 'retry-authentication'}
        title={t('messaging.phone.brand.retryAuthentication')}
        lines={[t('messaging.phone.brand.retry.email', { email: brand.contact?.email ?? '' }), t('messaging.phone.brand.retry.days')]}
        fee={later?.authenticationRetry ? t('messaging.phone.brand.feeNow', { fee: fees.money(later.authenticationRetry) ?? '' }) : null}
        confirm={t('messaging.phone.brand.retryAuthentication')}
        onConfirm={() => void act('a2p-brands.authentication.retry', { id: brand.id }, 'messaging.phone.brand.authenticationSent')}
        onClose={close}
        testId="brand-retry-authentication"
      />
      <AskDialog
        open={asking === 'appeal'}
        title={t('messaging.phone.brand.appealTitle')}
        lines={[t(revets ? 'messaging.phone.brand.appeal.revet' : scoreAppeal ? 'messaging.phone.brand.appeal.score' : 'messaging.phone.brand.appeal.identity')]}
        fee={appealFee ? t('messaging.phone.brand.feeNow', { fee: fees.money(appealFee) ?? '' }) : null}
        confirm={t('messaging.phone.brand.appeal')}
        onConfirm={() => (category === '' ? undefined : void act('a2p-brands.appeal', { id: brand.id, category, explanation: explanation.trim() }, 'messaging.phone.brand.appealed'))}
        onClose={close}
        testId="brand-appeal"
        disabled={category === '' || explanation.trim().length < 20}
      >
        <FieldRow label={t('messaging.phone.brand.appealCategory')} htmlFor="brand-appeal-category">
          <Select value={category} onValueChange={(v) => setCategory(v as AppealCategory)} disabled={scoreAppeal}>
            <SelectTrigger id="brand-appeal-category">
              <SelectValue placeholder={t('messaging.phone.brand.appealCategoryPlaceholder')} />
            </SelectTrigger>
            <SelectContent>
              {brand.appealCategories.map((c) => (
                <SelectItem key={c} value={c}>
                  {t(`messaging.phone.brand.appealCategory.${c}`)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FieldRow>
        <FieldRow label={t('messaging.phone.brand.appealWhy')} htmlFor="brand-appeal-why">
          <Textarea id="brand-appeal-why" className="min-h-20" value={explanation} onChange={(e) => setExplanation(e.target.value)} placeholder={t('messaging.phone.brand.appealWhyPlaceholder')} data-testid="brand-appeal-why" />
        </FieldRow>
      </AskDialog>
      <AskDialog
        open={asking === 'delete'}
        title={t('messaging.phone.brand.deleteTitle')}
        lines={[t('messaging.phone.brand.delete.registry'), t('messaging.phone.brand.delete.campaigns'), t('messaging.phone.brand.delete.fee')]}
        fee={null}
        confirm={t('messaging.phone.brand.delete')}
        onConfirm={() => void act('a2p-brands.delete', { id: brand.id }, 'messaging.phone.brand.deleteAsked')}
        onClose={close}
        testId="brand-delete"
      />
    </>
  );
}
