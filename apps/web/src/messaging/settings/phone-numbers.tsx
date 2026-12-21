// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Badge,
  Button,
  Dialog,
  DialogContent,
  EmptyState,
  FieldRow,
  Icon,
  Input,
  Mono,
  Notice,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Skeleton,
  Switch,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  cn,
} from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { Phone, Plus, RotateCcw, Search, Settings2, Star } from 'lucide-react';
import { useState } from 'react';
import { track } from '../../api/analytics.ts';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useAllowed } from '../../api/boot.ts';
import { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { SettingsList, SettingsSection } from '../../settings/section.tsx';
import { CountryPicker, useCountryName } from '../../shared/country-picker.tsx';
import { ownName, type Address, type EmergencyAddressStatus, type OfferedNumber, type PhoneNumber } from '../phone/types.ts';
import { BundleNotice, useBundleGate, useHomeCountry, useNumberCountries, type NumberType } from './regulatory-bundle.tsx';
import { PlaceField, placeInput, type PlaceChoice } from './number-place.tsx';
import { displayPhone, phoneCountry } from '@mados/shared/phone';
import { ProviderText } from '../../shared/provider-text.tsx';
import { TopUpLink, useHere } from '../../conversations/not-sent.tsx';
import { useCaseText } from './a2p-campaigns.tsx';
import { walletReasonIn } from '@mados/shared';

const READS = ['phone-numbers.list', 'channel-accounts.list', 'channels.list'] as const;

function abilityWords(abilities: readonly string[], t: ReturnType<typeof useApp>['t']): string {
  return abilities.map((a) => t(`messaging.numbers.ability.${a}` as MessageKey) || a).join(', ');
}
const EMPTY_ADDRESS: Address = { lines: [''], city: '', region: '', postalCode: '', country: '' };

function AddressFields({ value, onChange }: { value: Address; onChange: (address: Address) => void }) {
  const { t } = useApp();
  return (
    <div className="flex flex-col gap-2">
      <FieldRow label={t('messaging.numbers.street')} htmlFor="address-street">
        <Input id="address-street" value={value.lines[0] ?? ''} onChange={(e) => onChange({ ...value, lines: [e.target.value] })} />
      </FieldRow>
      <div className="grid grid-cols-2 gap-2">
        <FieldRow label={t('messaging.numbers.city')} htmlFor="address-city">
          <Input id="address-city" value={value.city} onChange={(e) => onChange({ ...value, city: e.target.value })} />
        </FieldRow>
        <FieldRow label={t('messaging.numbers.region')} htmlFor="address-region">
          <Input id="address-region" value={value.region ?? ''} onChange={(e) => onChange({ ...value, region: e.target.value })} />
        </FieldRow>
        <FieldRow label={t('messaging.numbers.postalCode')} htmlFor="address-postal">
          <Input id="address-postal" value={value.postalCode ?? ''} onChange={(e) => onChange({ ...value, postalCode: e.target.value })} />
        </FieldRow>
        <FieldRow label={t('messaging.numbers.country')} htmlFor="address-country">
          <CountryPicker id="address-country" value={value.country} onChange={(country) => onChange({ ...value, country })} />
        </FieldRow>
      </div>
    </div>
  );
}

const takesEmergencyAddress = (n: { abilities: readonly string[] }) => n.abilities.includes('voice');

const ADDRESS_WORDS: Readonly<Record<EmergencyAddressStatus, MessageKey>> = {
  draft: 'messaging.numbers.address.draft',
  pending: 'messaging.numbers.address.pending',
  approved: 'messaging.numbers.address.approved',
  rejected: 'messaging.numbers.address.rejected',
};

const filled = (a: Address) => Boolean(a.lines[0]?.trim() && a.city.trim() && a.country.trim().length === 2);
const clean = (a: Address): Address => ({ lines: a.lines.map((l) => l.trim()).filter(Boolean), city: a.city.trim(), region: a.region?.trim() || null, postalCode: a.postalCode?.trim() || null, country: a.country.trim() });

function noneWords(
  asked: { country: string; type: 'any' | NumberType; narrowed: boolean } | null,
  offered: readonly { country: string; types: readonly { type: NumberType; bundle: boolean }[] }[],
  countryName: (code: string) => string,
  t: ReturnType<typeof useApp>['t'],
): string {
  if (asked === null || asked.narrowed) return t('messaging.numbers.noneOffered');
  const types = offered.find((c) => c.country === asked.country)?.types ?? [];
  const bundle = types.some((o) => (asked.type === 'any' || o.type === asked.type) && o.bundle);
  return t(bundle ? 'messaging.numbers.noneInCountryBundle' : 'messaging.numbers.noneInCountry', { country: countryName(asked.country) });
}

function BuyDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const offered = useNumberCountries().data?.countries ?? [];
  const sold = offered.map((c) => c.country);
  const home = useHomeCountry();
  const [chosen, setCountry] = useState<string | null>(null);
  const country = chosen ?? (home !== null && sold.includes(home) ? home : 'US');
  const [chosenType, setType] = useState<'any' | NumberType>('any');
  const [wantsTexts, setWantsTexts] = useState(true);
  const types = offered.find((c) => c.country === country)?.types.map((o) => o.type) ?? [];
  const type = chosenType !== 'any' && types.includes(chosenType) ? chosenType : 'any';
  const [chosenPlace, setPlace] = useState<{ at: string; place: PlaceChoice } | null>(null);
  const place = chosenPlace?.at === `${country}:${type}` ? chosenPlace.place : null;
  const [digits, setDigits] = useState('');
  const [found, setFound] = useState<OfferedNumber[] | null>(null);
  const [asked, setAsked] = useState<{ country: string; type: 'any' | NumberType; narrowed: boolean } | null>(null);
  const countryName = useCountryName();
  const [picked, setPicked] = useState<OfferedNumber | null>(null);
  const [name, setName] = useState('');
  const [problem, setProblem] = useState<string | null>(null);
  const [walletStop, setWalletStop] = useState<{ message: string; reason: NonNullable<ReturnType<typeof walletReasonIn>> } | null>(null);
  const gate = useBundleGate(picked?.country ?? null, picked?.type ?? null);
  const countryTypes = offered.find((c) => c.country === country)?.types ?? [];
  const aimed: NumberType | null = type !== 'any' ? type : wantsTexts && countryTypes.some((o) => o.type === 'mobile') ? 'mobile' : null;
  const upfront = useBundleGate(picked === null && aimed !== null ? country : null, aimed);
  const here = useHere();
  const texting = picked !== null && picked.number.startsWith('+1') && picked.type !== 'toll-free' && picked.abilities.includes('sms');
  const campaigns = useToolQuery('a2p-campaigns.list', texting ? { limit: 100 } : null);
  const registered = (campaigns.data?.campaigns ?? []).some((c) => c.status === 'approved');
  const [emergency, setEmergency] = useState<Address | null>(null);
  const needsEmergency = picked !== null && takesEmergencyAddress(picked) && offered.find((c) => c.country === picked.country)?.emergencyAddress === true;
  const approvedAddress = gate.bundle?.status === 'approved' ? gate.bundle.address : null;
  const emergencyAddress = emergency ?? approvedAddress ?? { ...EMPTY_ADDRESS, country: picked?.country ?? home ?? '' };
  const search = async () => {
    setProblem(null);
    setPicked(null);
    try {
      const answer = await api.call('phone-numbers.search', { country, ...placeInput(place), ...(digits.trim() ? { contains: digits.trim() } : {}), ...(type === 'any' ? {} : { type }), ...(wantsTexts ? { abilities: ['sms' as const] } : {}), limit: 20 });
      setAsked({ country, type, narrowed: place !== null || digits.trim() !== '' });
      setFound(answer.numbers);
      track('numbers.searched', { country, type, found: answer.numbers.length });
    } catch (error) {
      setProblem(error instanceof ToolCallError ? error.message : String(error));
    }
  };
  const buy = async () => {
    if (!picked) return;
    const done = await change({
      tool: 'phone-numbers.buy',
      input: { number: picked.number, ...(name.trim() ? { name: name.trim() } : {}), ...(needsEmergency && filled(emergencyAddress) ? { emergencyAddress: clean(emergencyAddress) } : {}) },
      done: (n) => t('messaging.numbers.bought', { number: displayPhone(n.number) }),
      refresh: READS,
      onError: (error) => {
        setProblem(error.message);
        const reason = error.code === 'quota_exceeded' ? walletReasonIn(error.message) : null;
        setWalletStop(reason === null ? null : { message: error.message, reason });
        return true;
      },
    });
    if (done.ok) {
      track('number.bought', { country: picked.country, type: picked.type });
      onOpenChange(false);
    }
  };
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent title={t('messaging.numbers.buy')} description={t('messaging.numbers.buyDescription')} closeLabel={t('shell.close')} className="max-w-2xl">
        <div className="flex flex-col gap-3">
          <div className="flex flex-col">
            <FieldRow label={t('messaging.numbers.country')} htmlFor="buy-country">
              <CountryPicker id="buy-country" value={country} onChange={setCountry} countries={sold} />
            </FieldRow>
            <FieldRow label={t('messaging.numbers.does')} htmlFor="buy-does">
              <Select value={wantsTexts ? 'texts' : 'calls'} onValueChange={(v) => setWantsTexts(v === 'texts')}>
                <SelectTrigger id="buy-does" className="w-full" data-testid="buy-does">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="texts">{t('messaging.numbers.does.texts')}</SelectItem>
                  <SelectItem value="calls">{t('messaging.numbers.does.calls')}</SelectItem>
                </SelectContent>
              </Select>
            </FieldRow>
            <FieldRow label={t('messaging.numbers.type')} htmlFor="buy-type">
              <Select value={type} onValueChange={(v) => setType(v as typeof type)}>
                <SelectTrigger id="buy-type" className="w-full">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="any">{t('messaging.numbers.anyType')}</SelectItem>
                  {types.map((kind) => (
                    <SelectItem key={kind} value={kind}>
                      {t(`messaging.numbers.type.${kind}` as MessageKey)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FieldRow>
            <PlaceField id="buy-place" country={country} {...(type === 'any' ? {} : { type })} value={place} onChange={(picked) => setPlace(picked === null ? null : { at: `${country}:${type}`, place: picked })} testId="buy-place" />
            <FieldRow label={t('messaging.numbers.contains')} htmlFor="buy-contains">
              <Input id="buy-contains" value={digits} placeholder={t('messaging.numbers.containsHint')} onChange={(e) => setDigits(e.target.value)} data-testid="buy-contains" />
            </FieldRow>
            {aimed !== null && picked === null && upfront.needs && !upfront.loading ? (
              <div className="pt-2" data-testid="buy-upfront">
                <BundleNotice country={country} numberType={aimed} bundle={upfront.bundle} readOnly={false} />
              </div>
            ) : null}
            <div className="flex justify-end pt-1">
              <Button onClick={() => void search()} data-testid="buy-search">
                <Icon icon={Search} size="sm" />
                {t('messaging.numbers.search')}
              </Button>
            </div>
          </div>
          {found === null ? null : found.length === 0 ? (
            <p className="text-small text-text-muted" data-testid="buy-none">
              {noneWords(asked, offered, countryName, t)}
            </p>
          ) : (
            <ul className="flex max-h-60 flex-col overflow-y-auto rounded-md border border-border" role="listbox" aria-label={t('messaging.numbers.offered')}>
              {found.map((n) => (
                <li key={n.number} role="option" aria-selected={picked?.number === n.number}>
                  <button
                    type="button"
                    className={cn('flex w-full items-center justify-between gap-3 border-b border-border px-3 py-2 text-start hover:bg-hover', picked?.number === n.number ? 'bg-selected' : '')}
                    onClick={() => {
                      setPicked(n);
                      setEmergency(null);
                    }}
                    data-testid="offered-number"
                  >
                    <Mono>{displayPhone(n.number)}</Mono>
                    <span className="text-small text-text-muted">{[n.locality, n.region, abilityWords(n.abilities, t)].filter(Boolean).join(' · ')}</span>
                    {n.monthlyPrice ? <Mono className="text-mono-meta">{t('messaging.numbers.perMonth', { price: format.micros(n.monthlyPrice.amountMicros, n.monthlyPrice.currency) })}</Mono> : null}
                  </button>
                </li>
              ))}
            </ul>
          )}
          {picked ? (
            <>
              <FieldRow label={t('messaging.numbers.name')} htmlFor="buy-name">
                <Input id="buy-name" value={name} onChange={(e) => setName(e.target.value)} />
              </FieldRow>
              {needsEmergency ? (
                <div className="flex flex-col gap-1" data-testid="buy-emergency">
                  <p className="text-small-medium text-text">{t('messaging.numbers.emergency')}</p>
                  <p className="text-caption text-text-muted">{t(approvedAddress && emergency === null ? 'messaging.numbers.emergencyFromBundle' : 'messaging.numbers.emergencyHint')}</p>
                  <AddressFields value={emergencyAddress} onChange={setEmergency} />
                </div>
              ) : null}
            </>
          ) : null}
          {picked && gate.needs && !gate.loading ? <BundleNotice country={picked.country} numberType={picked.type} bundle={gate.bundle} readOnly={false} /> : null}
          {texting && campaigns.data && !registered ? (
            <Notice
              tone="info"
              title={t('messaging.numbers.registerFirst')}
              description={t('messaging.numbers.registerFirstHint')}
              action={
                <Button asChild size="sm" variant="secondary">
                  <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId: api.subAccountId, section: 'phone-registration' }} data-testid="buy-register">
                    {t('messaging.numbers.registerStart')}
                  </Link>
                </Button>
              }
              data-testid="buy-register-notice"
            />
          ) : null}
          {problem ? (
            <Notice
              tone="danger"
              title={t('messaging.numbers.refused')}
              description={<ProviderText message={problem} />}
              action={walletStop !== null && walletStop.message === problem ? <TopUpLink reason="wallet-empty" detail={problem} back={here} testId="buy-top-up" /> : undefined}
            />
          ) : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={() => onOpenChange(false)}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!picked || gate.blocked} onClick={() => void buy()} data-testid="buy-go">
              {picked?.monthlyPrice ? t('messaging.numbers.buyNumber', { number: displayPhone(picked.number), price: format.micros(picked.monthlyPrice.amountMicros, picked.monthlyPrice.currency) }) : t('messaging.numbers.buy')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

const NAME_TONE = { approved: 'success', rejected: 'danger', pending: 'warning', draft: 'neutral' } as const;

function BusinessName({ number }: { number: PhoneNumber }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [name, setName] = useState(number.displayName?.name ?? '');
  const [problem, setProblem] = useState<string | null>(null);
  const same = name.trim() === (number.displayName?.name ?? '') && number.displayName?.status !== 'rejected';
  const register = async () => {
    setProblem(null);
    await change({
      tool: 'phone-numbers.display-name.set',
      input: { id: number.id, name: name.trim() },
      done: (n) => t(n.displayName?.status === 'approved' ? 'messaging.numbers.businessNameApproved' : 'messaging.numbers.businessNameSent', { name: name.trim() }),
      refresh: READS,
      onError: (error) => {
        setProblem(error.message);
        return true;
      },
    });
  };
  return (
    <div className="flex flex-col gap-2" data-testid="business-name">
      <h3 className="text-body-medium text-text">{t('messaging.numbers.businessName')}</h3>
      <div className="flex flex-wrap items-center gap-2">
        <Input className="w-full sm:w-56" maxLength={15} aria-label={t('messaging.numbers.businessName')} placeholder={t('messaging.numbers.businessNamePlaceholder')} value={name} onChange={(e) => setName(e.target.value)} data-testid="business-name-input" />
        <Button size="sm" disabled={!name.trim() || same} onClick={() => void register()} data-testid="business-name-save">
          {t('messaging.numbers.businessNameSave')}
        </Button>
        {number.displayName ? (
          <Badge tone={NAME_TONE[number.displayName.status]} data-testid="business-name-status">
            {t(`messaging.numbers.businessName.${number.displayName.status}` as MessageKey)}
          </Badge>
        ) : null}
      </div>
      {problem ? <Notice tone="danger" title={t('messaging.numbers.refused')} description={<ProviderText message={problem} />} /> : null}
    </div>
  );
}

function EditDialog({ number, onClose }: { number: PhoneNumber | null; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [name, setName] = useState(number ? (ownName(number.name, number.number) ?? '') : '');
  const [record, setRecord] = useState(number?.recording.record ?? false);
  const [transcribe, setTranscribe] = useState(number?.recording.transcribe ?? false);
  const [forward, setForward] = useState(number?.forwarding?.to ?? '');
  const [when, setWhen] = useState<'unanswered' | 'always'>(number?.forwarding?.when ?? 'unanswered');
  const [address, setAddress] = useState<Address>(number?.emergencyAddress?.address ?? { ...EMPTY_ADDRESS, country: (number ? phoneCountry(number.number) : null) ?? '' });
  const [problem, setProblem] = useState<string | null>(null);
  if (!number) return null;
  const onError = (error: ToolCallError) => {
    setProblem(error.message);
    return true;
  };
  const save = async () => {
    setProblem(null);
    const updated = await change({
      tool: 'phone-numbers.update',
      input: { id: number.id, name: name.trim() || number.name, recording: { record, transcribe }, forwarding: forward.trim() ? { to: forward.trim(), when } : null },
      done: () => t('messaging.numbers.saved', { number: displayPhone(number.number) }),
      refresh: READS,
      onError,
    });
    if (!updated.ok) return;
    const before = number.emergencyAddress?.address;
    const unfiled = number.emergencyAddress?.status === 'draft';
    if (takesEmergencyAddress(number) && filled(address) && (unfiled || JSON.stringify(clean(address)) !== JSON.stringify(before ? clean(before) : null))) {
      const saved = await change({ tool: 'phone-numbers.emergency-address.set', input: { id: number.id, address: clean(address) }, done: () => t('messaging.numbers.addressSaved'), refresh: READS, onError });
      if (!saved.ok) return;
    }
    onClose();
  };
  return (
    <Dialog open onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent title={t('messaging.numbers.editTitle', { number: number.number })} closeLabel={t('shell.close')} className="max-w-xl">
        <div className="flex flex-col gap-3">
          <FieldRow label={t('messaging.numbers.name')} htmlFor="number-name">
            <Input id="number-name" value={name} onChange={(e) => setName(e.target.value)} data-testid="number-name" />
          </FieldRow>
          {number.abilities.includes('voice') ? (
            <>
              <label className="flex items-center gap-2 text-small text-text-secondary">
                <Switch checked={record} onCheckedChange={setRecord} data-testid="number-record" />
                {t('messaging.numbers.record')}
              </label>
              <label className="flex items-center gap-2 text-small text-text-secondary">
                <Switch checked={transcribe} onCheckedChange={setTranscribe} />
                {t('messaging.numbers.transcribe')}
              </label>
              {record || transcribe ? <p className="text-caption text-text-muted">{t('messaging.numbers.noticeHint')}</p> : null}
              {number.voiceMode === 'telnyx-call-control' ? <p className="text-small text-text-secondary">{t('messaging.numbers.callControl')}</p> : null}
              <div className="grid grid-cols-2 gap-2">
                <FieldRow label={t('messaging.numbers.forwardTo')} htmlFor="number-forward">
                  <Input id="number-forward" type="tel" value={forward} onChange={(e) => setForward(e.target.value)} />
                </FieldRow>
                <FieldRow label={t('messaging.numbers.forwardWhen')}>
                  <Select value={when} onValueChange={(v) => setWhen(v as 'unanswered' | 'always')}>
                    <SelectTrigger aria-label={t('messaging.numbers.forwardWhen')}>
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="unanswered">{t('messaging.numbers.forward.unanswered')}</SelectItem>
                      <SelectItem value="always">{t('messaging.numbers.forward.always')}</SelectItem>
                    </SelectContent>
                  </Select>
                </FieldRow>
              </div>
              {takesEmergencyAddress(number) ? (
                <>
                  <h3 className="text-body-medium text-text">{t('messaging.numbers.emergency')}</h3>
                  <AddressFields value={address} onChange={setAddress} />
                </>
              ) : null}
            </>
          ) : null}
          {number.abilities.includes('voice') && number.source !== 'own-provider' ? <BusinessName number={number} /> : null}
          {problem ? <Notice tone="danger" title={t('messaging.numbers.refused')} description={<ProviderText message={problem} />} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" onClick={() => void save()} data-testid="number-save">
              {t('records.save')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function ReleaseDialog({ number, onClose }: { number: PhoneNumber; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const { allowed, failed } = useAllowed(['call-tracking.sources.list', 'workflows.map.get', 'a2p-campaigns.list']);
  const may = (tool: string) => allowed?.has(tool) === true;
  const sources = useToolQuery('call-tracking.sources.list', may('call-tracking.sources.list') ? { limit: 100 } : null);
  const map = useToolQuery('workflows.map.get', may('workflows.map.get') ? {} : null);
  const campaigns = useToolQuery('a2p-campaigns.list', number.campaignId !== null && may('a2p-campaigns.list') ? { limit: 100 } : null);
  const campaign = number.campaignId === null ? null : (campaigns.data?.campaigns.find((c) => c.id === number.campaignId) ?? null);
  const workflows = [...new Map((map.data?.uses ?? []).filter((u) => u.kind === 'channel-account' && u.ref === number.id).map((u) => [u.workflowId, u.workflowName])).entries()];
  const uses = [
    ...number.usedBy.filter((u) => u.kind !== 'workflow' || !workflows.some(([id]) => id === u.id)).map((u) => ({ key: `${u.kind}:${u.id}`, text: t(`messaging.numbers.releaseUse.${u.kind}` as MessageKey, { name: u.name }) })),
    ...workflows.map(([id, name]) => ({ key: `workflow:${id}`, text: t('messaging.numbers.releaseUse.workflow', { name }) })),
    ...(sources.data?.sources ?? []).filter((s) => s.numberId === number.id).map((s) => ({ key: `source:${s.id}`, text: t('messaging.numbers.releaseUse.source', { name: s.name }) })),
    ...(number.campaignId === null ? [] : [{ key: 'campaign', text: campaign ? t('messaging.numbers.releaseUse.campaign', { name: t(useCaseText(campaign.useCase)) }) : t('messaging.numbers.releaseUse.aCampaign') }]),
  ];
  const unread = (tool: string, read: { error: unknown; data: unknown }) => failed || (allowed !== undefined && !may(tool)) || (read.error !== null && read.data === undefined);
  const unchecked = [
    ...(unread('call-tracking.sources.list', sources) ? [t('messaging.numbers.releaseUnchecked.sources')] : []),
    ...(unread('workflows.map.get', map) ? [t('messaging.numbers.releaseUnchecked.workflows')] : []),
  ];
  const loading = allowed === undefined && !failed ? true : sources.loading || map.loading;
  const release = async () => {
    const done = await change({ tool: 'phone-numbers.release', input: { id: number.id }, done: () => t('messaging.numbers.released', { number: displayPhone(number.number) }), refresh: READS });
    if (done.ok) onClose();
  };
  return (
    <Dialog open onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent title={t('messaging.numbers.releaseTitle', { number: displayPhone(number.number) })} description={t('messaging.numbers.releaseHint')} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3" data-testid="release-dialog">
          {loading ? null : uses.length > 0 ? (
            <>
              <p className="text-small-medium text-text">{t('messaging.numbers.releaseStops')}</p>
              <ul className="flex list-disc flex-col gap-1 ps-5 text-small text-text" data-testid="release-uses">
                {uses.map((u) => (
                  <li key={u.key}>{u.text}</li>
                ))}
              </ul>
            </>
          ) : unchecked.length === 0 ? (
            <p className="text-small text-text-muted" data-testid="release-unused">{t('messaging.numbers.releaseUnused')}</p>
          ) : null}
          {loading || unchecked.length === 0 ? null : (
            <p className="text-small text-warning" data-testid="release-unchecked">
              {t('messaging.numbers.releaseUnchecked', { what: unchecked.join(', ') })}
            </p>
          )}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="danger" onClick={() => void release()} data-testid="release-confirm">
              {t('messaging.numbers.release')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function PhoneNumbersSection() {
  const { t, format } = useApp();
  const { refused } = useSettingsAccess();
  const { change } = useSettingsChange();
  const [showReleased, setShowReleased] = useState(false);
  const list = useToolQuery('phone-numbers.list', showReleased ? { includeReleased: true } : {});
  const [buying, setBuying] = useState(false);
  const [editing, setEditing] = useState<PhoneNumber | null>(null);
  const [releasing, setReleasing] = useState<PhoneNumber | null>(null);
  const readOnly = refused !== null;
  const numbers = list.data?.numbers ?? [];

  return (
    <SettingsSection data-testid="settings-phone-numbers">
      <SectionHeader
        title={t('settings.section.phone-numbers')}
        actions={
          <Button variant="primary" disabled={readOnly} onClick={() => setBuying(true)} data-testid="buy-number">
            <Icon icon={Plus} size="sm" />
            {t('messaging.numbers.buy')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      {list.error ? <ReadError error={list.error} onRetry={() => void list.refresh()} /> : null}
      <SettingsList
        toolbar={
          <label className="flex items-center gap-2 text-body text-text-secondary">
            <Switch checked={showReleased} onCheckedChange={setShowReleased} />
            {t('messaging.numbers.showReleased')}
          </label>
        }
      >
      {list.loading ? (
        <Skeleton className="m-4 h-16" />
      ) : numbers.length === 0 ? (
        <EmptyState icon={Phone} title={t('messaging.numbers.empty')} />
      ) : (
          <Table aria-label={t('settings.section.phone-numbers')}>
            <TableHeader>
              <tr>
                <TableHead className="ps-4">{t('messaging.numbers.number')}</TableHead>
                <TableHead>{t('messaging.numbers.abilities')}</TableHead>
                <TableHead>{t('messaging.numbers.status')}</TableHead>
                <TableHead>{t('messaging.numbers.emergency')}</TableHead>
                <TableHead>{t('messaging.numbers.price')}</TableHead>
                <TableHead className="w-48 pe-4">
                  <span className="sr-only">{t('settings.actions')}</span>
                </TableHead>
              </tr>
            </TableHeader>
            <TableBody>
              {numbers.map((n) => (
                <tr key={n.id} data-testid="phone-number-row">
                  <TableCell className="ps-4">
                    <span className="flex items-center gap-2">
                      <Mono>{displayPhone(n.number)}</Mono>
                      {n.default ? <Badge tone="accent">{t('messaging.numbers.default')}</Badge> : null}
                    </span>
                    {ownName(n.name, n.number) ? <span className="block text-caption text-text-muted" data-testid="number-name">{n.name}</span> : null}
                    {n.displayName ? (
                      <span className="block text-caption text-text-muted" data-testid="number-business-name">
                        {t('messaging.numbers.showsAs', { name: n.displayName.name, status: t(`messaging.numbers.businessName.${n.displayName.status}` as MessageKey) })}
                      </span>
                    ) : null}
                  </TableCell>
                  <TableCell className="text-small text-text-secondary">{abilityWords(n.abilities, t)}</TableCell>
                  <TableCell>
                    <Badge tone={n.status === 'active' ? 'success' : 'neutral'}>{t(`messaging.numbers.state.${n.status}` as MessageKey)}</Badge>
                    {n.campaignId ? <span className="block text-caption text-text-muted">{t('messaging.numbers.inCampaign')}</span> : null}
                    {n.recording.record ? <span className="block text-caption text-text-muted">{t('messaging.numbers.recorded')}</span> : null}
                  </TableCell>
                  <TableCell>
                    {takesEmergencyAddress(n) && n.emergencyAddress ? (
                      <Badge tone={n.emergencyAddress.status === 'approved' ? 'success' : 'warning'}>
                        {t(ADDRESS_WORDS[n.emergencyAddress.status])}
                      </Badge>
                    ) : null}
                  </TableCell>
                  <TableCell>
                    {n.monthlyPrice ? <Mono className="text-mono-meta">{format.micros(n.monthlyPrice.amountMicros, n.monthlyPrice.currency)}</Mono> : null}
                  </TableCell>
                  <TableCell className="pe-4">
                    <span className="flex justify-end gap-1">
                      {n.status === 'active' ? (
                        <>
                          {n.default ? null : (
                            <Button
                              size="icon-sm"
                              variant="ghost"
                              aria-label={t('messaging.numbers.makeDefault')}
                              disabled={readOnly}
                              onClick={() => void change({ tool: 'phone-numbers.assign', input: { id: n.id, default: true }, done: () => t('messaging.numbers.defaultSet', { number: displayPhone(n.number) }), refresh: READS })}
                            >
                              <Icon icon={Star} size="sm" />
                            </Button>
                          )}
                          <Button size="icon-sm" variant="ghost" aria-label={t('messaging.numbers.edit')} disabled={readOnly} onClick={() => setEditing(n)} data-testid="number-edit">
                            <Icon icon={Settings2} size="sm" />
                          </Button>
                          <Button
                            size="sm"
                            variant="danger"
                            disabled={readOnly}
                            onClick={() => setReleasing(n)}
                            data-testid="number-release"
                          >
                            {t('messaging.numbers.release')}
                          </Button>
                        </>
                      ) : n.status === 'released' ? (
                        <Button
                          size="sm"
                          disabled={readOnly}
                          onClick={() => void change({ tool: 'phone-numbers.restore', input: { id: n.id }, done: () => t('messaging.numbers.restored', { number: displayPhone(n.number) }), refresh: READS })}
                        >
                          <Icon icon={RotateCcw} size="sm" />
                          {t('messaging.numbers.restore')}
                        </Button>
                      ) : null}
                    </span>
                  </TableCell>
                </tr>
              ))}
            </TableBody>
          </Table>
      )}
      </SettingsList>
      <BuyDialog open={buying} onOpenChange={setBuying} />
      {editing ? <EditDialog key={editing.id} number={numbers.find((n) => n.id === editing.id) ?? editing} onClose={() => setEditing(null)} /> : null}
      {releasing ? <ReleaseDialog key={releasing.id} number={numbers.find((n) => n.id === releasing.id) ?? releasing} onClose={() => setReleasing(null)} /> : null}
    </SettingsSection>
  );
}
