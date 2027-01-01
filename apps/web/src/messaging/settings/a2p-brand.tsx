// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Dialog, DialogContent, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sheet, SheetContent, Switch, Textarea, cn } from '@mados/ui';
import { MoreHorizontal } from 'lucide-react';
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
import { TextsFields, useTexts, type Campaign, type TextsDraft } from './a2p-campaigns.tsx';
import { AddressFields, addressOf, draftOf, useNoAddress, type AddressDraft } from './address-fields.tsx';
import { AddressText } from './details.tsx';
import { useDraft } from '../../shared/drafts.ts';
import { contactOf, registrationOf } from './known-business.ts';
import { StatusBadge } from './phone-status.tsx';
import { splitDetails, withDetails } from '@mados/shared';
import { displayPhone } from '@mados/shared/phone';
import { ProviderText } from '../../shared/provider-text.tsx';
import { useWholeList } from '../../shared/pages.tsx';

export type BrandRead = ToolOutput<'a2p-brands.get'>;
type BrandType = BrandRead['type'];
type Feedback = BrandRead['feedback'][number];
type Money = { amountMicros: number; currency: string };

const REFRESH = ['a2p-brands.list', 'a2p-registrations.list', 'a2p-campaigns.list'] as const;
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

type HasNumber = 'yes' | 'no';
type Volume = 'few' | 'many';
const kindFor = (hasNumber: HasNumber, volume: Volume): BrandType => (hasNumber === 'no' ? 'sole-proprietor' : volume === 'many' ? 'standard' : 'low-volume');

interface BrandDraft {
  hasNumber: HasNumber;
  volume: Volume;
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
  texts: TextsDraft;
}

function useKnownBrand(enabled: boolean): Partial<Pick<BrandDraft, 'legalName' | 'taxId' | 'website' | 'name' | 'email' | 'phone' | 'address'>> | undefined {
  const { subAccountId } = useParams({ strict: false });
  const profile = useToolQuery('clients.get', enabled && subAccountId ? { id: subAccountId } : null);
  const businesses = useWholeList('sending-businesses.list', 'sendingBusinesses', enabled ? {} : null);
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

export function BrandDialog({ open, onClose, brand = null, campaign = null }: { open: boolean; onClose: () => void; brand?: BrandRead | null; campaign?: Campaign | null }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const fees = useBrandFees();
  const draft = useDraft<BrandDraft>(brand ? `brand:${brand.id}` : 'brand:new');
  const was = draft.start;
  const fixing = brand !== null && brand.status !== 'draft';
  const [hasNumber, setHasNumber] = useState<HasNumber>(was?.hasNumber ?? (brand?.type === 'sole-proprietor' ? 'no' : 'yes'));
  const [volume, setVolume] = useState<Volume>(was?.volume ?? (brand?.type === 'standard' ? 'many' : 'few'));
  const type: BrandType = fixing ? brand.type : kindFor(hasNumber, volume);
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
  const [busy, setBusy] = useState(false);
  const [made, setMade] = useState<string | null>(brand?.id ?? null);
  const [madeCampaign, setMadeCampaign] = useState<string | null>(campaign?.id ?? null);
  const texts = useTexts({ open: open && !fixing, brandId: null, type, businessName: legalName, campaign, start: was?.texts });
  useEffect(() => {
    if (open) draft.keep({ hasNumber, volume, legalName, taxId, website, name, email, phone, listed, exchange, ticker, address, entityType, industry, texts: texts.value });
  }, [open, hasNumber, volume, legalName, taxId, website, name, email, phone, listed, exchange, ticker, address, entityType, industry, texts.value]);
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
  const businessReady = legalName.trim() !== '' && postal !== null && name.trim() !== '' && email.trim() !== '' && phone.trim() !== '' && (sole || (taxId.trim() !== '' && entityType !== '' && industry !== '')) && (!listed || sole || stock !== null);
  const ready = businessReady && (fixing || texts.ready);
  const at = (field: string): Feedback[] => (brand?.feedback ?? []).filter((f) => f.field === field || (f.field === null && field === 'legalName' && brand?.rejectedField === null));
  const refused = (error: { message: string }) => {
    setProblem(error.message);
    return true;
  };
  const filed = {
    legalName: legalName.trim(),
    ...(taxId.trim() && !sole ? { taxId: taxId.trim() } : {}),
    ...(entityType !== '' && !sole ? { entityType } : {}),
    ...(industry !== '' ? { industry } : {}),
    ...(postal ? { address: postal } : {}),
    ...(website.trim() ? { website: website.trim() } : {}),
    contact: { name: name.trim(), email: email.trim(), phone: phone.trim() },
  };
  const resubmit = async () => {
    if (brand === null || busy) return;
    setBusy(true);
    setProblem(null);
    const done = await change({
      tool: 'a2p-brands.update',
      input: { id: brand.id, ...filed, stock, resubmit: true } satisfies ToolInput<'a2p-brands.update'>,
      done: () => t('messaging.phone.brand.resubmitted'),
      refresh: REFRESH,
      undoable: false,
      onError: refused,
    });
    setBusy(false);
    if (!done.ok) return;
    draft.clear();
    onClose();
  };
  const save = async (submit: boolean) => {
    if (busy) return;
    setBusy(true);
    setProblem(null);
    const saved = await saveAll(submit);
    setBusy(false);
    if (!saved) return;
    if (submit) track('a2p-brand.submitted', { type });
    draft.clear();
    onClose();
  };
  const saveAll = async (submit: boolean): Promise<boolean> => {
    const drafted = { done: () => t('messaging.phone.registrationDrafted'), refresh: REFRESH, undoable: false, onError: refused };
    const business = {
      ...filed,
      type,
      address: { lines: address.lines.split('\n').map((l) => l.trim()).filter(Boolean), city: address.city.trim(), region: address.region.trim() || null, postalCode: address.postal.trim() || null, country: address.country.trim() },
      ...(website.trim() || made ? { website: website.trim() } : {}),
    };
    const kept =
      made === null
        ? await change({ tool: 'a2p-brands.create', input: { ...business, ...(stock ? { stock } : {}), submit: false } satisfies ToolInput<'a2p-brands.create'>, ...drafted })
        : await change({ tool: 'a2p-brands.update', input: { id: made, ...business, stock } satisfies ToolInput<'a2p-brands.update'>, ...drafted });
    if (!kept.ok) return false;
    setMade(kept.value.id);
    if (texts.value.useCase !== '') {
      const what = madeCampaign === null
        ? await change({ tool: 'a2p-campaigns.create', input: { brandId: kept.value.id, ...texts.input(), submit } satisfies ToolInput<'a2p-campaigns.create'>, ...drafted })
        : await change({ tool: 'a2p-campaigns.update', input: { id: madeCampaign, ...texts.input(), submit } satisfies ToolInput<'a2p-campaigns.update'>, ...drafted });
      if (!what.ok) return false;
      setMadeCampaign(what.value.id);
    }
    if (!submit) return true;
    return (await change({ tool: 'a2p-brands.update', input: { id: kept.value.id, resubmit: true } satisfies ToolInput<'a2p-brands.update'>, ...drafted, done: () => t('messaging.phone.registrationSubmitted') })).ok;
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
  const businessFee = (fees.read.data?.types ?? []).find((k) => k.type === type)?.fee ?? null;
  const pickVolume = (next: Volume) => {
    setVolume(next);
    const { useCase } = texts.value;
    if (useCase === 'mixed' || useCase === 'low-volume-mixed') texts.set({ useCase: next === 'many' ? 'mixed' : 'low-volume-mixed' });
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent title={t(fixing ? 'messaging.phone.brand.fixTitle' : 'messaging.phone.a2p')} description={t(fixing ? 'messaging.phone.brand.fixHint' : 'messaging.phone.brandHint')} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3">
          {fixing ? null : <h3 className="text-body-medium text-text">{t('messaging.phone.yourBusiness')}</h3>}
          {brand?.rejectionReason && brand.feedback.every((f) => f.field === null && brand.rejectedField !== null) ? <Notice tone="danger" title={<ProviderText message={brand.rejectionReason} />} /> : null}
          {field('brand-legal', 'legalName', 'messaging.phone.legalName', legalName, setLegalName)}
          {fixing && sole ? null : (
            <div className="flex flex-col gap-1">
              {sole ? null : field('brand-tax', 'taxId', 'messaging.phone.taxId', taxId, setTaxId)}
              {fixing ? null : (
                <label className="flex min-h-control items-center gap-2 text-body text-text" htmlFor="brand-no-number">
                  <Checkbox id="brand-no-number" checked={sole} onCheckedChange={(on) => setHasNumber(on === true ? 'no' : 'yes')} data-testid="brand-no-number" />
                  {t('messaging.phone.noTaxNumber')}
                </label>
              )}
              {sole ? <p className="text-small text-text-muted">{t('messaging.phone.noTaxNumberHint')}</p> : null}
            </div>
          )}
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
          {fixing ? null : (
            <section className="flex flex-col gap-3 border-t border-border pt-4" data-testid="brand-texts">
              <h3 className="text-body-medium text-text">{t('messaging.phone.yourTexts')}</h3>
              {sole ? null : (
                <FieldRow label={t('messaging.phone.volume')} htmlFor="brand-volume">
                  <Select value={volume} onValueChange={(v) => pickVolume(v as Volume)}>
                    <SelectTrigger id="brand-volume" data-testid="brand-volume">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="few">{t('messaging.phone.volume.few')}</SelectItem>
                      <SelectItem value="many">{t('messaging.phone.volume.many')}</SelectItem>
                    </SelectContent>
                  </Select>
                </FieldRow>
              )}
              <TextsFields texts={texts} open={problem !== null} businessFee={businessFee} />
            </section>
          )}
          {problem ? <Notice tone="danger" title={t('messaging.phone.refused')} description={<ProviderText message={problem} />} /> : null}
          <div className="flex flex-wrap justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            {fixing ? null : (
              <Button variant="secondary" disabled={busy} onClick={() => void save(false)} data-testid="brand-draft">
                {t('messaging.phone.saveDraft')}
              </Button>
            )}
            <Button variant="primary" disabled={!ready || busy} onClick={() => void (fixing ? resubmit() : save(true))} data-testid="brand-save">
              {t(fixing ? 'messaging.phone.resubmit' : 'messaging.phone.submit')}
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

interface Said {
  key: string;
  text: string;
  tone?: 'danger' | 'success';
  quiet?: boolean;
}

function useSaid(brand: BrandRead, campaigns: readonly Campaign[]): Said[] {
  const { t, format } = useApp();
  const [drawnAt] = useState(() => Date.now());
  const date = (iso: string | null) => (iso === null ? '' : format.date(new Date(iso)));
  const said: Said[] = [];
  const found = brand.feedback.map((f) => f.message).join(' ');
  if (brand.status === 'rejected' || brand.status === 'suspended') {
    const reason = brand.rejectionReason ?? '';
    const text = found !== '' && brand.status === 'rejected' ? withDetails(found, splitDetails(reason).details) : reason;
    said.push({ key: 'reason', text: text === '' ? t(`messaging.phone.brand.state.${brand.status}`) : text, tone: 'danger' });
  } else if (found !== '') said.push({ key: 'feedback', text: found, quiet: true });
  if (brand.status === 'draft') said.push({ key: 'status', text: t('messaging.phone.next.draft') });
  if (brand.status === 'pending' || brand.status === 'in-review') said.push({ key: 'status', text: t(campaigns.some((c) => c.filesItself) ? 'messaging.phone.next.filesItself' : 'messaging.phone.next.brandReview') });
  if (brand.status === 'approved' && campaigns.length === 0) said.push({ key: 'status', text: t('messaging.phone.next.campaign') });
  if (brand.status === 'awaiting-code' && brand.code) {
    const expired = brand.code.expiresAt !== null && Date.parse(brand.code.expiresAt) < drawnAt;
    const phone = displayPhone(brand.code.phone);
    said.push({ key: 'code', text: expired ? t('messaging.phone.brand.codeExpired', { phone }) : t(brand.actions.includes('confirm-code') ? 'messaging.phone.brand.codeSent' : 'messaging.phone.brand.replySent', { phone, date: date(brand.code.expiresAt) }) });
  }
  if (brand.authentication) {
    const { status, email } = brand.authentication;
    said.push({ key: 'authentication', text: t(`messaging.phone.brand.authentication.${status}`, { email: email ?? '' }), ...(status === 'verified' ? { quiet: true } : status === 'pending' ? {} : { tone: 'danger' as const }) });
  }
  if (brand.vetting) said.push({ key: 'vetting', text: t(`messaging.phone.brand.vetting.${brand.vetting.status}`, { date: date(brand.vetting.requestedAt) }), ...(brand.vetting.status === 'vetted' ? { quiet: true } : brand.vetting.status === 'failed' ? { tone: 'danger' as const } : {}) });
  if (brand.appeal) said.push({ key: 'appeal', text: t(`messaging.phone.brand.appeal.${brand.appeal.status}`, { date: date(brand.appeal.filedAt) }), quiet: brand.appeal.status !== 'requested' });
  if (brand.request?.status === 'declined') said.push({ key: 'request', text: t('messaging.phone.brand.request.declined', { what: t(`messaging.phone.brand.request.kind.${brand.request.kind}`), reason: brand.request.reason ?? '' }), tone: 'danger' });
  if (brand.type === 'sole-proprietor') said.push({ key: 'sole', text: t('messaging.phone.brand.soleNote'), quiet: true });
  return said;
}

function Lines({ said }: { said: readonly Said[] }) {
  return said.map((l) => (
    <span key={l.key} className={cn('text-small', l.tone === 'danger' ? 'text-danger' : 'text-text-secondary')} data-testid={`brand-state-${l.key}`}>
      <ProviderText message={l.text} />
    </span>
  ));
}

function ConfirmCode({ brand, readOnly }: { brand: BrandRead; readOnly: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [code, setCode] = useState('');
  return (
    <>
      <Input className="w-32 font-mono" inputMode="numeric" aria-label={t('messaging.phone.code')} placeholder={t('messaging.phone.code')} value={code} onChange={(e) => setCode(e.target.value)} data-testid="brand-code" />
      <Button
        size="sm"
        disabled={readOnly || !code.trim()}
        onClick={() => void change({ tool: 'a2p-brands.update', input: { id: brand.id, code: code.trim() }, done: () => t('messaging.phone.brand.confirmed'), refresh: REFRESH, undoable: false }).then((r) => (r.ok ? setCode('') : undefined))}
        data-testid="brand-code-confirm"
      >
        {t('messaging.phone.confirm')}
      </Button>
    </>
  );
}

function BrandFacts({ brand }: { brand: BrandRead }) {
  const { t, format } = useApp();
  const parts = [
    brand.trustScore === null ? null : t('messaging.phone.brand.score', { score: String(brand.trustScore) }),
    brand.identity === null ? null : t(`messaging.phone.brand.identity.${brand.identity}`),
    brand.limits.perDay === null ? null : t('messaging.phone.brand.perDay', { count: format.number(brand.limits.perDay) }),
  ].filter((p): p is string => p !== null);
  return parts.length === 0 ? null : (
    <span className="text-small text-text-muted" data-testid="brand-facts">
      {parts.join(' · ')}
    </span>
  );
}

function BrandSheet({ brand, said, open, onClose }: { brand: BrandRead; said: readonly Said[]; open: boolean; onClose: () => void }) {
  const { t } = useApp();
  return (
    <Sheet open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <SheetContent title={brand.legalName} closeLabel={t('shell.close')} className="md:w-120" data-testid="brand-details">
        {open ? <BrandDetails brand={brand} said={said} /> : null}
      </SheetContent>
    </Sheet>
  );
}

function BrandDetails({ brand, said }: { brand: BrandRead; said: readonly Said[] }) {
  const { t } = useApp();
  const contact = brand.contact;
  return (
    <div className="flex flex-col gap-6">
      <div className="flex flex-col gap-3">
        <span data-testid="brand-details-status">
          <StatusBadge status={brand.status} />
        </span>
        <Lines said={said} />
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
            <span className="block"><bdi>{displayPhone(contact.phone)}</bdi></span>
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

interface BrandPanelProps {
  brand: BrandRead;
  campaign: Campaign | null;
  campaigns: readonly Campaign[];
  readOnly: boolean;
  settled: ReactNode;
  onText: (campaign: Campaign | null) => void;
  onAdd: () => void;
}

export function BrandPanel({ brand, campaign, campaigns, readOnly, settled, onText, onAdd }: BrandPanelProps) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const fees = useBrandFees();
  const said = useSaid(brand, campaigns);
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
  const off = readOnly || brand.contact === null;
  const drafted = brand.status === 'draft';
  const scoreAppeal = brand.appealCategories.length === 1 && brand.appealCategories[0] === 'score';
  const revets = category === 'score' && brand.scoreAppealRevets;
  const later = fees.later;
  const appealFee = revets ? later?.vetting : later?.appeal;
  const button = (key: string, label: MessageKey, onClick: () => void) => (
    <Button size="sm" disabled={off} onClick={onClick} data-testid={key}>
      {t(label)}
    </Button>
  );
  const item = (key: string, label: MessageKey, onSelect: () => void) => (
    <MenuItem onSelect={onSelect} data-testid={key}>
      {t(label)}
    </MenuItem>
  );
  const waits = campaign?.filesItself === true && !drafted;
  const more = !drafted && campaigns.length > 0 && brand.type !== 'sole-proprietor' && (brand.status === 'approved' || brand.status === 'pending' || brand.status === 'in-review');
  return (
    <>
      <div className="flex items-center justify-between gap-2">
        <span className="flex min-w-0 flex-wrap items-center gap-2">
          <button type="button" aria-haspopup="dialog" className="rounded-sm text-start text-body-medium text-text underline-offset-2 hover:underline focus-visible:underline" onClick={() => setShowing(true)} data-testid="brand-open">
            {brand.legalName === '' ? t('messaging.phone.unnamed') : brand.legalName}
          </button>
          <StatusBadge status={brand.status} />
          {settled}
        </span>
        {off ? null : (
          <Menu>
            <MenuTrigger asChild>
              <Button size="icon-sm" variant="ghost" aria-label={t('messaging.phone.more', { name: brand.legalName })} data-testid="brand-more">
                <Icon icon={MoreHorizontal} />
              </Button>
            </MenuTrigger>
            <MenuContent>
              {waits ? item('campaign-correct', 'messaging.phone.yourTexts', () => onText(campaign)) : null}
              {more ? item('campaign-add', 'messaging.phone.addCampaign', () => onText(null)) : null}
              {can('upgrade') ? item('brand-upgrade', 'messaging.phone.brand.upgrade', () => setAsking('upgrade')) : null}
              {can('appeal')
                ? item('brand-appeal', 'messaging.phone.brand.appeal', () => {
                    setCategory(scoreAppeal ? 'score' : '');
                    setAsking('appeal');
                  })
                : null}
              {item('brand-add', 'messaging.phone.addAnother', onAdd)}
              {can('delete') ? item('brand-delete', drafted ? 'messaging.phone.deleteDraft' : 'messaging.phone.brand.delete', () => setAsking('delete')) : null}
            </MenuContent>
          </Menu>
        )}
      </div>
      <Lines said={said.filter((l) => l.quiet !== true)} />
      <span className="flex flex-wrap items-center gap-2 empty:hidden" data-testid="brand-actions">
        {drafted ? button('brand-finish', 'messaging.phone.finishRegistration', () => setAsking('fix')) : null}
        {can('resubmit') ? button('brand-resubmit', 'messaging.phone.brand.fix', () => setAsking('fix')) : null}
        {can('confirm-code') ? <ConfirmCode brand={brand} readOnly={off} /> : null}
        {can('resend-code') ? button('brand-resend-code', 'messaging.phone.brand.resend', () => void act('a2p-brands.code.resend', { id: brand.id }, 'messaging.phone.brand.resent')) : null}
        {can('retry-authentication') ? button('brand-retry-authentication', 'messaging.phone.brand.retryAuthentication', () => setAsking('retry-authentication')) : null}
        {brand.status === 'approved' && campaigns.length === 0 ? button('campaign-add', 'messaging.phone.addCampaign.first', () => onText(null)) : null}
      </span>
      <BrandSheet brand={brand} said={said} open={showing} onClose={() => setShowing(false)} />
      {asking === 'fix' ? <BrandDialog open brand={brand} campaign={campaign} onClose={close} /> : null}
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
        title={t(drafted ? 'messaging.phone.deleteDraftTitle' : 'messaging.phone.brand.deleteTitle')}
        lines={drafted ? [t('messaging.phone.deleteCampaignDraft')] : [t('messaging.phone.brand.delete.registry'), ...(campaigns.length > 0 ? [t('messaging.phone.brand.delete.campaigns')] : []), t('messaging.phone.brand.delete.fee')]}
        fee={null}
        confirm={t(drafted ? 'messaging.phone.deleteDraft' : 'messaging.phone.brand.delete')}
        onConfirm={() => void act('a2p-brands.delete', { id: brand.id }, drafted ? 'messaging.phone.draftDeleted' : 'messaging.phone.brand.deleteAsked')}
        onClose={close}
        testId="brand-delete"
      />
    </>
  );
}
