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
  Textarea,
  cn,
} from '@mados/ui';
import { Link, useSearch, useNavigate, useRouterState } from '@tanstack/react-router';
import { Phone, Plus, RotateCcw, Search, Settings2, Star } from 'lucide-react';
import { useState } from 'react';
import { track } from '../../api/analytics.ts';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useAllowed } from '../../api/boot.ts';
import { type ToolCallError, errorOf } from '../../api/tools.ts';
import { AppLink } from '../../account/parts.tsx';
import { useApp } from '../../app-context.tsx';
import { languageName, type MessageKey } from '../../i18n/translator.ts';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { SettingsList, SettingsSection } from '../../settings/section.tsx';
import { useOfficeHours } from '../../automation/calendars/office-hours.tsx';
import { CountryPicker, useCountryName } from '../../shared/country-picker.tsx';
import { AnswerPicker, UNANSWERED_KINDS, answeringComplete } from '../phone/target-picker.tsx';
import { ownName, type Address, type EmergencyAddressStatus, type NoticeWords, type OfferedNumber, type PhoneNumber } from '../phone/types.ts';
import { BundleNotice, useBundleGate, useBusinessAddress, useHomeCountry, useNumberCountries, type NumberType } from './regulatory-bundle.tsx';
import { PlaceField, placeInput, type PlaceChoice } from './number-place.tsx';
import { PortDialog, Ports } from './phone-ports.tsx';
import { HoursEditor } from './phone-menus.tsx';
import { displayPhone, phoneCountry } from '@mados/shared/phone';
import { toppingUpFixes } from '@mados/shared';
import { ProviderText } from '../../shared/provider-text.tsx';
import { TopUpLink, useHere } from '../../conversations/not-sent.tsx';
import { useCaseText } from './a2p-campaigns.tsx';
import { useWholeList } from '../../shared/pages.tsx';

const NOTICE_LANGUAGES = ['en', 'ar', 'de', 'es', 'fr', 'it', 'nl', 'pt', 'ru'] as const;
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

const takesEmergencyAddress = (n: { abilities: readonly string[]; channel?: string }) => n.abilities.includes('voice') && n.channel !== 'whatsapp';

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
  papersApproved: boolean,
  t: ReturnType<typeof useApp>['t'],
): string {
  if (asked === null || asked.narrowed) return t('messaging.numbers.noneOffered');
  const types = offered.find((c) => c.country === asked.country)?.types ?? [];
  const bundle = !papersApproved && types.some((o) => (asked.type === 'any' || o.type === asked.type) && o.bundle);
  return t(bundle ? 'messaging.numbers.noneInCountryBundle' : 'messaging.numbers.noneInCountry', { country: countryName(asked.country) });
}

function BuyDialog({ papers, open, onOpenChange }: { papers: { country: string; numberType: NumberType } | null; open: boolean; onOpenChange: (open: boolean) => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const offered = useNumberCountries().data?.countries ?? [];
  const sold = offered.map((c) => c.country);
  const home = useHomeCountry();
  const [chosen, setCountry] = useState<string | null>(null);
  const country = chosen ?? papers?.country ?? (home !== null && sold.includes(home) ? home : 'US');
  const [chosenType, setType] = useState<'any' | NumberType>(papers?.numberType ?? 'any');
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
  const [problem, setProblem] = useState<ToolCallError | null>(null);
  const gate = useBundleGate(picked?.country ?? null, picked?.type ?? null);
  const countryTypes = offered.find((c) => c.country === country)?.types ?? [];
  const aimed: NumberType | null = type !== 'any' ? type : wantsTexts && countryTypes.some((o) => o.type === 'mobile') ? 'mobile' : null;
  const upfront = useBundleGate(picked === null && aimed !== null ? country : null, aimed);
  const here = useHere();
  const texting = picked !== null && picked.number.startsWith('+1') && picked.type !== 'toll-free' && picked.abilities.includes('sms');
  const campaigns = useWholeList('a2p-campaigns.list', 'campaigns', texting ? {} : null);
  const registered = (campaigns.data?.campaigns ?? []).some((c) => c.status === 'approved');
  const [emergency, setEmergency] = useState<Address | null>(null);
  const needsEmergency = picked !== null && takesEmergencyAddress(picked) && offered.find((c) => c.country === picked.country)?.emergencyAddress === true;
  const approvedAddress = gate.bundle?.status === 'approved' ? gate.bundle.address : null;
  const businessAddress = useBusinessAddress(needsEmergency ? picked.country : null);
  const emergencyAddress = emergency ?? approvedAddress ?? businessAddress ?? { ...EMPTY_ADDRESS, country: picked?.country ?? home ?? '' };
  const search = async () => {
    setProblem(null);
    setPicked(null);
    try {
      const answer = await api.call('phone-numbers.search', { country, ...placeInput(place), ...(digits.trim() ? { contains: digits.trim() } : {}), ...(type === 'any' ? {} : { type }), ...(wantsTexts ? { abilities: ['sms' as const] } : {}), limit: 20 });
      setAsked({ country, type, narrowed: place !== null || digits.trim() !== '' });
      setFound(answer.numbers);
      track('numbers.searched', { country, type, found: answer.numbers.length });
    } catch (error) {
      setProblem(errorOf(error));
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
        setProblem(error);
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
          <div className="flex flex-col gap-3">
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
              <div data-testid="buy-upfront">
                <BundleNotice country={country} numberType={aimed} bundle={upfront.bundle} readOnly={false} />
              </div>
            ) : null}
            <div className="flex justify-end">
              <Button onClick={() => void search()} data-testid="buy-search">
                <Icon icon={Search} size="sm" />
                {t('messaging.numbers.search')}
              </Button>
            </div>
          </div>
          {found === null ? null : found.length === 0 ? (
            <p className="text-small text-text-muted" data-testid="buy-none">
              {noneWords(asked, offered, countryName, upfront.bundle?.status === 'approved', t)}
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
                    <Mono className="whitespace-nowrap">{displayPhone(n.number)}</Mono>
                    <span className="text-small text-text-muted">{[n.locality, n.region, abilityWords(n.abilities, t)].filter(Boolean).join(' · ')}</span>
                    {n.monthlyPrice ? <Mono className="text-mono-meta whitespace-nowrap">{t('messaging.numbers.perMonth', { price: format.micros(n.monthlyPrice.amountMicros, n.monthlyPrice.currency) })}</Mono> : null}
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
                  <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId: api.subAccountId, section: 'phone-registration' }} hash="us" data-testid="buy-register">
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
              description={<ProviderText message={problem.message} />}
              action={toppingUpFixes(problem.body.reason) ? <TopUpLink reason={problem.body.reason} back={here} testId="buy-top-up" /> : undefined}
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
  const { t, prefs } = useApp();
  const { change } = useSettingsChange();
  const [name, setName] = useState(number ? (ownName(number.name, number.number) ?? '') : '');
  const [record, setRecord] = useState(number?.recording.record ?? false);
  const [transcribe, setTranscribe] = useState(number?.recording.transcribe ?? false);
  const suggested = (recording: boolean) => t(recording ? 'messaging.numbers.recordedNotice' : 'messaging.numbers.transcribedNotice');
  const ownNotice: NoticeWords = { text: suggested(record), language: NOTICE_LANGUAGES.find((l) => l === prefs.locale) ?? 'en' };
  const [notice, setNotice] = useState<NoticeWords | null>(number?.recording.noticeWords ?? null);
  const switchRecord = (on: boolean) => {
    setRecord(on);
    if (notice?.text === suggested(!on)) setNotice({ ...notice, text: suggested(on) });
  };
  const [routing, setRouting] = useState(number?.routing ?? null);
  const [greetingText, setGreeting] = useState<string | null>(null);
  const office = useOfficeHours();
  const voice = number?.abilities.includes('voice') === true;
  const menus = useWholeList('ivr.list', 'menus', voice ? {} : null).data?.menus ?? [];
  const onWhatsApp = number?.channel === 'whatsapp';
  const greeting = useToolQuery('phone-settings.get', voice && !onWhatsApp ? { numberId: number.id } : null).data?.greeting ?? null;
  const country = number ? phoneCountry(number.number) : null;
  const asksAddress = useNumberCountries().data?.countries.some((c) => c.country === country && c.emergencyAddress) === true;
  const businessAddress = useBusinessAddress(asksAddress && !number?.emergencyAddress ? country : null);
  const [typedAddress, setAddress] = useState<Address | null>(null);
  const address = typedAddress ?? number?.emergencyAddress?.address ?? businessAddress ?? { ...EMPTY_ADDRESS, country: country ?? '' };
  const [problem, setProblem] = useState<string | null>(null);
  if (!number || !routing) return null;
  const savedGreeting = greeting?.text ?? '';
  const outside = routing.outsideHours ?? { kind: 'voicemail' as const };
  const ready = [routing.ring, routing.unanswered, outside].every(answeringComplete);
  const rerouted = Object.fromEntries(Object.entries(routing).filter(([key, value]) => JSON.stringify(value) !== JSON.stringify(number.routing[key as keyof typeof routing])));
  const words = notice?.text.trim() ? { ...notice, text: notice.text.trim() } : null;
  const onError = (error: ToolCallError) => {
    setProblem(error.message);
    return true;
  };
  const save = async () => {
    setProblem(null);
    const updated = await change({
      tool: 'phone-numbers.update',
      input: { id: number.id, name: name.trim() || number.name, recording: { record, transcribe, ...(JSON.stringify(words) !== JSON.stringify(number.recording.noticeWords ?? null) ? { noticeWords: words } : {}) }, ...(Object.keys(rerouted).length ? { routing: rerouted } : {}) },
      done: () => t('messaging.numbers.saved', { number: displayPhone(number.number) }),
      refresh: READS,
      onError,
    });
    if (!updated.ok) return;
    if (greetingText !== null && (greeting?.kind === 'recording' || greetingText.trim() !== savedGreeting)) {
      const kept = await change({ tool: 'voicemail.greeting.set', input: { numberId: number.id, text: greetingText.trim() || null }, done: () => t(greetingText.trim() ? 'messaging.phone.greetingSaved' : 'messaging.phone.greetingRemoved'), refresh: ['phone-settings.get'], onError });
      if (!kept.ok) return;
    }
    const before = number.emergencyAddress?.address;
    const unfiled = number.emergencyAddress?.status === 'draft' || number.emergencyAddress?.status === 'rejected';
    if (takesEmergencyAddress(number) && filled(address) && (unfiled || JSON.stringify(clean(address)) !== JSON.stringify(before ? clean(before) : null))) {
      const saved = await change({ tool: 'phone-numbers.emergency-address.set', input: { id: number.id, address: clean(address) }, done: () => t('messaging.numbers.addressSaved'), refresh: READS, onError });
      if (!saved.ok) return;
    }
    onClose();
  };
  return (
    <Dialog open onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent title={t('messaging.numbers.editTitle', { number: displayPhone(number.number) })} closeLabel={t('shell.close')} className="max-w-xl">
        <div className="flex flex-col gap-3">
          {onWhatsApp ? null : (
            <FieldRow label={t('messaging.numbers.name')} htmlFor="number-name">
              <Input id="number-name" value={name} onChange={(e) => setName(e.target.value)} data-testid="number-name" />
            </FieldRow>
          )}
          {voice ? (
            <>
              <h3 className="text-body-medium text-text">{t('messaging.numbers.answering')}</h3>
              <FieldRow label={t('messaging.numbers.ring')}>
                <AnswerPicker id="number-ring" label={t('messaging.numbers.ring')} value={routing.ring} menus={menus} onChange={(ring) => setRouting({ ...routing, ring })} />
              </FieldRow>
              <FieldRow label={t('messaging.numbers.unanswered')}>
                <AnswerPicker id="number-unanswered" label={t('messaging.numbers.unanswered')} kinds={UNANSWERED_KINDS} value={routing.unanswered} menus={menus} onChange={(unanswered) => setRouting({ ...routing, unanswered })} />
              </FieldRow>
              <label className="flex items-center gap-2 text-small text-text-secondary">
                <Switch
                  checked={routing.hours !== null}
                  onCheckedChange={(on) => (on ? office.take((hours) => setRouting({ ...routing, hours, outsideHours: outside })) : setRouting({ ...routing, hours: null, outsideHours: null }))}
                  data-testid="number-hours"
                />
                {t('messaging.numbers.useHours')}
              </label>
              {office.question}
              {routing.hours ? (
                <>
                  <HoursEditor hours={routing.hours} disabled={false} onChange={(hours) => setRouting({ ...routing, hours })} />
                  <FieldRow label={t('messaging.ivr.outsideHours')}>
                    <AnswerPicker id="number-outside" label={t('messaging.ivr.outsideHours')} value={outside} menus={menus} onChange={(outsideHours) => setRouting({ ...routing, outsideHours })} />
                  </FieldRow>
                </>
              ) : null}
              {onWhatsApp ? null : (
                <FieldRow label={t('messaging.numbers.greeting')} htmlFor="number-greeting">
                  <Textarea id="number-greeting" className="min-h-16" value={greetingText ?? savedGreeting} placeholder={t('messaging.numbers.greetingPlaceholder')} onChange={(e) => setGreeting(e.target.value)} data-testid="number-greeting" />
                  {greeting?.kind === 'recording' && greetingText === null ? (
                    <p className="flex items-center justify-between gap-2 pt-1 text-caption text-text-muted">
                      {t('messaging.phone.greetingRecorded')}
                      <Button size="sm" variant="ghost" onClick={() => setGreeting('')} data-testid="number-greeting-remove">
                        {t('messaging.phone.greetingRemove')}
                      </Button>
                    </p>
                  ) : null}
                </FieldRow>
              )}
              <label className="flex items-center gap-2 text-small text-text-secondary">
                <Switch checked={record} onCheckedChange={switchRecord} data-testid="number-record" />
                {t('messaging.numbers.record')}
              </label>
              <label className="flex items-center gap-2 text-small text-text-secondary">
                <Switch checked={transcribe} onCheckedChange={setTranscribe} />
                {t('messaging.numbers.transcribe')}
              </label>
              {record || transcribe ? (
                <>
                  <label className="flex items-center gap-2 text-small text-text-secondary">
                    <Switch checked={notice !== null} onCheckedChange={(on) => setNotice(on ? (number.recording.noticeWords ?? ownNotice) : null)} data-testid="number-notice-switch" />
                    {t('ai.builder.recordingNoticeOn')}
                  </label>
                  {notice ? (
                    <div className="flex flex-col gap-2">
                      <Textarea className="min-h-16" value={notice.text} maxLength={300} aria-label={t('ai.builder.recordingNoticeOn')} onChange={(e) => setNotice({ ...notice, text: e.target.value })} data-testid="number-notice" />
                      <Select value={notice.language} onValueChange={(language) => setNotice({ ...notice, language: language as NoticeWords['language'] })}>
                        <SelectTrigger aria-label={t('messaging.templates.language')} data-testid="number-notice-language">
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          {NOTICE_LANGUAGES.map((l) => (
                            <SelectItem key={l} value={l}>
                              {languageName(l)}
                            </SelectItem>
                          ))}
                        </SelectContent>
                      </Select>
                    </div>
                  ) : null}
                </>
              ) : null}
              {number.voiceMode === 'telnyx-call-control' ? <p className="text-small text-text-secondary">{t('messaging.numbers.callControl')}</p> : null}
              {takesEmergencyAddress(number) ? (
                <>
                  <h3 className="text-body-medium text-text">{t('messaging.numbers.emergency')}</h3>
                  {number.emergencyAddress?.status === 'rejected' ? <Notice tone="danger" title={t(ADDRESS_WORDS.rejected)} description={<ProviderText message={number.emergencyAddress.rejectionReason ?? ''} />} /> : null}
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
            <Button variant="primary" disabled={voice && !ready} onClick={() => void save()} data-testid="number-save">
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
  const { allowed, failed } = useAllowed(['call-tracking.sources.list', 'workflows.map.get', 'a2p-campaigns.list', 'own-providers.list']);
  const may = (tool: string) => allowed?.has(tool) === true;
  const sources = useWholeList('call-tracking.sources.list', 'sources', may('call-tracking.sources.list') ? {} : null);
  const map = useToolQuery('workflows.map.get', may('workflows.map.get') ? {} : null);
  const campaigns = useWholeList('a2p-campaigns.list', 'campaigns', number.campaignId !== null && may('a2p-campaigns.list') ? {} : null);
  const own = useToolQuery('own-providers.list', may('own-providers.list') ? {} : null);
  const atOwnTwilio = own.data?.providers.some((p) => p.provider === 'twilio' && p.status !== 'disconnected' && p.numbers.includes(number.number));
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
          {atOwnTwilio ? <p className="text-small text-text-secondary">{t('messaging.providers.numbers.stillHere', { numbers: displayPhone(number.number) })}</p> : null}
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

function CannotText({ stop, readOnly }: { stop: NonNullable<PhoneNumber['cannotText']>; readOnly: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const { fix } = stop;
  const { id, campaignId } = fix.input ?? {};
  return (
    <span className="flex flex-col items-start gap-0.5" data-testid="number-cannot-text">
      <Badge tone="warning">{t('messaging.numbers.cannotText')}</Badge>
      {fix.url ? (
        <AppLink href={fix.url} className="text-caption text-text-accent hover:underline">
          {fix.label}
        </AppLink>
      ) : fix.tool === 'phone-numbers.link-campaign' && typeof id === 'string' && typeof campaignId === 'string' ? (
        <button
          type="button"
          disabled={readOnly}
          className="text-start text-caption text-text-accent hover:underline"
          onClick={() => void change({ tool: 'phone-numbers.link-campaign', input: { id, campaignId }, done: (n) => t('messaging.phone.linked', { number: displayPhone(n.number) }), refresh: ['a2p-campaigns.list', ...READS] })}
        >
          {fix.label}
        </button>
      ) : null}
    </span>
  );
}

export function PhoneNumbersSection() {
  const { t, format } = useApp();
  const { refused } = useSettingsAccess();
  const { change } = useSettingsChange();
  const [showReleased, setShowReleased] = useState(false);
  const list = useToolQuery('phone-numbers.list', { includeWhatsApp: true, ...(showReleased ? { includeReleased: true } : {}) });
  const [buying, setBuying] = useState(false);
  const search: { number?: string } = useSearch({ strict: false });
  const [editingId, setEditingId] = useState<string | null>(search.number ?? null);
  const [bringing, setBringing] = useState(false);
  const navigate = useNavigate();
  const wanted = useRouterState({ select: (s) => /^buy-(.+)$/.exec(s.location.hash)?.[1] ?? null });
  const papers = useToolQuery('regulatory-bundles.get', wanted === null ? null : { id: wanted });
  const [releasing, setReleasing] = useState<PhoneNumber | null>(null);
  const readOnly = refused !== null;
  const numbers = list.data?.numbers ?? [];
  const editing = numbers.find((n) => n.id === editingId && n.status === 'active') ?? null;

  return (
    <SettingsSection data-testid="settings-phone-numbers">
      <SectionHeader
        title={t('settings.section.phone-numbers')}
        actions={
          <>
            <Button disabled={readOnly} onClick={() => setBringing(true)} data-testid="port-add">
              {t('messaging.phone.addPort')}
            </Button>
            <Button variant="primary" disabled={readOnly} onClick={() => setBuying(true)} data-testid="buy-number">
              <Icon icon={Plus} size="sm" />
              {t('messaging.numbers.buy')}
            </Button>
          </>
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
                  <TableCell className="text-small text-text-secondary">{n.channel === 'whatsapp' ? t('messaging.numbers.whatsapp') : abilityWords(n.abilities, t)}</TableCell>
                  <TableCell>
                    {n.cannotText ? (
                      <CannotText stop={n.cannotText} readOnly={readOnly} />
                    ) : (
                      <Badge tone={n.status === 'active' ? 'success' : 'neutral'}>{t(`messaging.numbers.state.${n.status}` as MessageKey)}</Badge>
                    )}
                    {n.campaignId ? <span className="block text-caption text-text-muted">{t('messaging.numbers.inCampaign')}</span> : null}
                    {n.recording.record ? <span className="block text-caption text-text-muted">{t('messaging.numbers.recorded')}</span> : null}
                  </TableCell>
                  <TableCell>
                    {takesEmergencyAddress(n) && n.emergencyAddress ? (
                      <Badge tone={n.emergencyAddress.status === 'approved' ? 'success' : n.emergencyAddress.status === 'rejected' ? 'danger' : 'warning'}>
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
                          {n.default || n.channel === 'whatsapp' ? null : (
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
                          <Button size="icon-sm" variant="ghost" aria-label={t('messaging.numbers.edit')} disabled={readOnly} onClick={() => setEditingId(n.id)} data-testid="number-edit">
                            <Icon icon={Settings2} size="sm" />
                          </Button>
                          {n.channel === 'whatsapp' ? null : (
                            <Button size="sm" variant="danger" disabled={readOnly} onClick={() => setReleasing(n)} data-testid="number-release">
                              {t('messaging.numbers.release')}
                            </Button>
                          )}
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
      <Ports />
      <BuyDialog
        key={papers.data?.id ?? 'any'}
        papers={papers.data ?? null}
        open={buying || (!readOnly && papers.data !== undefined)}
        onOpenChange={(open) => {
          setBuying(open);
          if (!open && wanted !== null) void navigate({ to: '.', hash: '', replace: true });
        }}
      />
      <PortDialog key={String(bringing)} open={bringing} onClose={() => setBringing(false)} />
      {editing && !readOnly ? <EditDialog key={editing.id} number={editing} onClose={() => setEditingId(null)} /> : null}
      {releasing ? <ReleaseDialog key={releasing.id} number={numbers.find((n) => n.id === releasing.id) ?? releasing} onClose={() => setReleasing(null)} /> : null}
    </SettingsSection>
  );
}
