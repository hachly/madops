// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Icon, Input, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sheet, SheetContent, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { FileCheck, Plus } from 'lucide-react';
import { own, splitName } from '@mados/shared';
import type { FormField } from '@mados/shared/form-fields';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useBootSession } from '../../api/boot.ts';
import type { ToolCallError } from '../../api/tools.ts';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadError, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard } from '../../settings/section.tsx';
import { base64Of } from '../../conversations/composer.tsx';
import { CountryPicker, useCountryName } from '../../shared/country-picker.tsx';
import { QuestionsForm, checkAnswers, type Answers, type Problem } from '../../shared/questions/questions-form.tsx';
import { DetailList, DetailRow, openRowDetails } from '../../money/payments/list-parts.tsx';
import { AddressText, lastDecision, useChanges } from './details.tsx';
import { useDraft } from '../../shared/drafts.ts';
import { contactOf, registrationOf } from './known-business.ts';
import { StatusBadge } from './phone-status.tsx';
import { ProviderText, plainOf } from '../../shared/provider-text.tsx';

export type NumberType = 'local' | 'mobile' | 'toll-free';

export type Bundle = ToolOutput<'regulatory-bundles.list'>['bundles'][number];

const MAX_DOCUMENT_BYTES = 5 * 1024 * 1024;
const BUNDLES = ['regulatory-bundles.list'] as const;

export const useNumberCountries = () => useToolQuery('phone-numbers.countries', {});

export function useHomeCountry(): string | null {
  const { subAccountId } = useParams({ strict: false });
  const profile = useToolQuery('clients.get', subAccountId ? { id: subAccountId } : null);
  return profile.data?.address?.country ?? profile.data?.country ?? null;
}

type Detail = ToolOutput<'regulatory-bundles.requirements'>['fields'][number];

const KNOWN_DETAILS: Readonly<Record<string, { help?: true; type?: 'email' | 'phone'; choices?: Readonly<Record<string, string>> }>> = {
  business_registration_identifier: { choices: { 'UK:CRN': 'ukCrn', 'US:EIN': 'usEin', 'CA:CBN': 'caCbn', 'AU:ACN': 'auAcn', OTHER: 'other' } },
  business_registration_number: {},
  business_website: { help: true },
  first_name: {},
  last_name: {},
  phone_number: { help: true, type: 'phone' },
  email: { help: true, type: 'email' },
  comments: {},
};
const ANSWERED_DETAILS: ReadonlySet<string> = new Set(['business_identity', 'is_subassigned']);

function useDetailWords() {
  const { t } = useApp();
  return {
    label: (key: string, theirs: string) => (KNOWN_DETAILS[key] ? t(`messaging.bundle.detail.${key}` as MessageKey) : theirs),
    help: (key: string, theirs: string) => {
      const known = KNOWN_DETAILS[key];
      if (!known) return theirs;
      return known.help ? t(`messaging.bundle.detail.${key}.help` as MessageKey) : '';
    },
    answer: (key: string, value: string) => {
      const word = KNOWN_DETAILS[key]?.choices?.[value];
      return word === undefined ? value : t(`messaging.bundle.detail.${key}.${word}` as MessageKey);
    },
  };
}
type DetailWords = ReturnType<typeof useDetailWords>;

function questionOf(f: Detail, words: DetailWords): FormField {
  const choices = f.choices ?? [];
  const help = words.help(f.key, f.description).trim();
  return {
    key: f.key,
    label: words.label(f.key, f.label),
    type: choices.length > 0 ? 'choice' : (KNOWN_DETAILS[f.key]?.type ?? 'text'),
    required: f.required,
    ...(choices.length > 0 ? { options: choices } : {}),
    ...(f.pattern !== null && f.pattern !== '' ? { pattern: f.pattern } : {}),
    ...(help !== '' ? { description: help } : {}),
  };
}

function useKnownDetails(enabled: boolean): Record<string, string> | undefined {
  const { subAccountId } = useParams({ strict: false });
  const profile = useToolQuery('clients.get', enabled && subAccountId ? { id: subAccountId } : null);
  const businesses = useToolQuery('sending-businesses.list', enabled ? { limit: 100 } : null);
  const session = useBootSession().data;
  if (!enabled || profile.loading || businesses.loading) return undefined;
  const p = profile.data;
  const business = businesses.data?.sendingBusinesses.find((b) => subAccountId !== undefined && b.subAccountIds.includes(subAccountId)) ?? null;
  const registration = registrationOf(business?.country ?? p?.address?.country ?? p?.country ?? null, business?.companyNumber ?? null, business?.taxId ?? null);
  const contact = contactOf(p, session?.user);
  const person = splitName(contact?.name ?? '');
  const known: Record<string, string | null | undefined> = {
    business_registration_identifier: registration?.register,
    business_registration_number: registration?.number,
    business_website: p?.website,
    first_name: person.firstName,
    last_name: person.lastName,
    email: contact?.email,
  };
  return Object.fromEntries(Object.entries(known).filter((e): e is [string, string] => typeof e[1] === 'string' && e[1].trim() !== ''));
}

const detailPath = (key: string) => `details.${key}`;
const NO_PROBLEMS: readonly Problem[] = [];

const useRequirements = (country: string, numberType: NumberType | null) => useToolQuery('regulatory-bundles.requirements', country && numberType ? { country, numberType } : null);

type Picked = { kind: string; fileName: string; contentType: string; contentBase64: string };

interface BundleDraft {
  country: string;
  numberType: NumberType;
  businessName: string;
  details: Answers;
  lines: string;
  city: string;
  region: string;
  postal: string;
  addressCountry: string;
  addressFor: string | null | undefined;
  files: Record<string, Picked>;
  kinds: Record<string, string>;
}

export function BundleDialog({ country: fixed, numberType: fixedType, bundle, onClose }: { country?: string; numberType?: NumberType; bundle?: Bundle; onClose: () => void }) {
  const { t } = useApp();
  const name = useCountryName();
  const words = useDetailWords();
  const { change } = useSettingsChange();
  const countries = useNumberCountries();
  const needing = (countries.data?.countries ?? []).map((c) => ({ country: c.country, types: c.types.filter((o) => o.bundle).map((o) => o.type) })).filter((c) => c.types.length > 0);
  const draft = useDraft<BundleDraft>(bundle ? `bundle:${bundle.id}` : `bundle:new:${fixed ?? ''}:${fixedType ?? ''}`);
  const was = draft.start;
  const [country, setCountry] = useState(was?.country ?? bundle?.country ?? fixed ?? '');
  const [chosenType, setNumberType] = useState<NumberType>(was?.numberType ?? bundle?.numberType ?? fixedType ?? 'local');
  const typesHere = needing.find((c) => c.country === country)?.types ?? [];
  const numberType = bundle || fixedType || typesHere.includes(chosenType) ? chosenType : (typesHere[0] ?? chosenType);
  const rules = useRequirements(country, country ? numberType : null);
  const asked = rules.data;
  const [businessName, setBusinessName] = useState(was?.businessName ?? bundle?.businessName ?? '');
  const [details, setDetails] = useState<Answers>(was?.details ?? bundle?.details ?? {});
  const [lines, setLines] = useState(was?.lines ?? bundle?.address?.lines.join('\n') ?? '');
  const [city, setCity] = useState(was?.city ?? bundle?.address?.city ?? '');
  const [region, setRegion] = useState(was?.region ?? bundle?.address?.region ?? '');
  const [postal, setPostal] = useState(was?.postal ?? bundle?.address?.postalCode ?? '');
  const [addressCountry, setAddressCountry] = useState(was?.addressCountry ?? bundle?.address?.country ?? '');
  const [addressFor, setAddressFor] = useState<string | null | undefined>(was === undefined ? undefined : was.addressFor);
  const [files, setFiles] = useState<Record<string, Picked>>(was?.files ?? {});
  const [kinds, setKinds] = useState<Record<string, string>>(was?.kinds ?? {});
  useEffect(() => {
    draft.keep({ country, numberType: chosenType, businessName, details, lines, city, region, postal, addressCountry, addressFor, files, kinds });
  }, [country, chosenType, businessName, details, lines, city, region, postal, addressCountry, addressFor, files, kinds]);
  const chooseKind = (key: string, kind: string) => {
    setKinds((now) => ({ ...now, [key]: kind }));
    setFiles((now) => {
      const file = now[key];
      return file === undefined ? now : { ...now, [key]: { ...file, kind } };
    });
  };
  const [problem, setProblem] = useState<string | null>(null);
  const [detailProblems, setDetailProblems] = useState<readonly Problem[]>(NO_PROBLEMS);
  const anywhere = asked !== undefined && asked.needed && asked.addressIn === null;
  const placeOfAddress = anywhere ? addressCountry || country : (asked?.addressIn ?? country);
  const address = { lines: lines.split('\n').map((l) => l.trim()).filter(Boolean), city: city.trim(), region: region.trim() || null, postalCode: postal.trim() || null, country: placeOfAddress };
  const fields = asked?.fields ?? [];
  const questions = useMemo(() => (asked?.fields ?? []).map((f) => questionOf(f, words)), [asked]);
  const fresh = bundle === undefined && was === undefined;
  const { subAccountId } = useParams({ strict: false });
  const profile = useToolQuery('clients.get', fresh && subAccountId ? { id: subAccountId } : null).data;
  const known = useKnownDetails(fresh);
  const namePrefilled = useRef(false);
  useEffect(() => {
    if (!fresh || !profile || namePrefilled.current) return;
    namePrefilled.current = true;
    setBusinessName((now) => (now.trim() === '' ? profile.name : now));
  }, [fresh, profile]);
  useEffect(() => {
    if (!fresh || !known || !asked) return;
    const fill = Object.fromEntries(asked.fields.flatMap((f) => {
      const value = known[f.key];
      return value === undefined || (f.choices !== null && f.choices.length > 0 && !f.choices.includes(value)) ? [] : [[f.key, value] as const];
    }));
    if (Object.keys(fill).length === 0) return;
    setDetails((now) => ({ ...fill, ...Object.fromEntries(Object.entries(now).filter(([, v]) => typeof v !== 'string' || v.trim() !== '')) }));
  }, [fresh, known === undefined ? null : JSON.stringify(known), asked]);
  const required = asked === undefined ? undefined : anywhere ? null : (asked.addressIn ?? country);
  const addressPrefilled = useRef(false);
  useEffect(() => {
    if (required === undefined || required === addressFor) return;
    if (addressFor !== undefined) {
      setLines('');
      setCity('');
      setRegion('');
      setPostal('');
      setAddressCountry('');
      addressPrefilled.current = false;
    }
    setAddressFor(required);
  }, [required, addressFor]);
  useEffect(() => {
    const from = profile?.address;
    if (!fresh || !from || required === undefined) return;
    const put = { lines: from.lines.join('\n'), city: from.city, region: from.region ?? '', postal: from.postalCode ?? '' };
    const fits = required === null || from.country === required;
    if (fits && !addressPrefilled.current) {
      addressPrefilled.current = true;
      setLines((now) => (now.trim() === '' ? put.lines : now));
      setCity((now) => (now.trim() === '' ? put.city : now));
      setRegion((now) => (now.trim() === '' ? put.region : now));
      setPostal((now) => (now.trim() === '' ? put.postal : now));
      setAddressCountry((now) => (now === '' ? from.country : now));
    } else if (!fits && addressPrefilled.current) {
      addressPrefilled.current = false;
      setLines((now) => (now === put.lines ? '' : now));
      setCity((now) => (now === put.city ? '' : now));
      setRegion((now) => (now === put.region ? '' : now));
      setPostal((now) => (now === put.postal ? '' : now));
      setAddressCountry((now) => (now === from.country ? '' : now));
    }
  }, [fresh, profile, required]);
  const uploads = (asked?.documents ?? []).filter((d) => d.accepted.length > 0 && d.accepted.every((a) => a.file));
  const fromAddress = (asked?.documents ?? []).filter((d) => d.accepted.some((a) => !a.file));
  const onFile = (accepted: readonly string[]) => bundle?.documents?.find((d) => accepted.includes(d.kind))?.fileName;
  const hasFile = (d: (typeof uploads)[number]) => files[d.key] !== undefined || onFile(d.accepted.map((a) => a.kind)) !== undefined;
  const value = (key: string) => {
    const typed = own(details, key);
    return typeof typed === 'string' ? typed : '';
  };
  const ready = country !== '' && asked !== undefined && address.lines.length > 0 && address.city !== '' && uploads.every(hasFile) && businessName.trim() !== '';
  const pick = (key: string, kind: string, file: File | undefined) => {
    setProblem(null);
    if (!file) return setFiles((now) => Object.fromEntries(Object.entries(now).filter(([k]) => k !== key)));
    if (file.size > MAX_DOCUMENT_BYTES) return setProblem(t('messaging.bundle.tooLarge', { name: file.name }));
    void base64Of(file).then((contentBase64) => setFiles((now) => ({ ...now, [key]: { kind, fileName: file.name, contentType: file.type || 'application/pdf', contentBase64 } })));
  };
  const submit = async () => {
    setProblem(null);
    const missing = checkAnswers(questions, details, t, detailPath);
    setDetailProblems(missing.length > 0 ? missing : NO_PROBLEMS);
    if (missing.length > 0) return;
    const given = Object.values(files);
    const sent = Object.fromEntries(fields.map((f) => [f.key, value(f.key).trim()] as const).filter(([, v]) => bundle !== undefined || v !== ''));
    const done = await change(
      bundle
        ? { tool: 'regulatory-bundles.update', input: { id: bundle.id, businessName: businessName.trim(), address, details: sent, ...(given.length ? { documents: given } : {}) }, done: () => t('messaging.bundle.resubmitted'), refresh: BUNDLES, onError }
        : { tool: 'regulatory-bundles.create', input: { country, numberType, businessName: businessName.trim(), address, details: sent, documents: given }, done: () => t('messaging.bundle.filed'), refresh: BUNDLES, onError },
    );
    if (!done.ok) return;
    draft.clear();
    onClose();
  };
  function onError(error: ToolCallError) {
    const atDetails = (error.body.fields ?? []).filter((f) => f.path.startsWith('details.')).map((f) => ({ path: f.path, message: f.message }));
    setDetailProblems(atDetails.length > 0 ? atDetails : NO_PROBLEMS);
    setProblem(atDetails.length > 0 && questions.length > 0 ? error.beyond('details') : error.message);
    return true;
  }
  const field = (id: string, label: MessageKey, text: string, set: (v: string) => void) => (
    <FieldRow label={t(label)} htmlFor={id}>
      <Input id={id} value={text} onChange={(e) => set(e.target.value)} />
    </FieldRow>
  );
  return (
    <Dialog open onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent title={t(bundle ? 'messaging.bundle.fixTitle' : 'messaging.bundle.title')} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3" data-testid="bundle-form">
          {bundle || fixed ? (
            <p className="text-small text-text-secondary">{t('messaging.bundle.for', { country: name(country), type: t(`messaging.numbers.type.${numberType}` as MessageKey) })}</p>
          ) : (
            <>
              <FieldRow label={t('messaging.numbers.country')} htmlFor="bundle-country">
                <CountryPicker id="bundle-country" value={country} onChange={setCountry} countries={needing.map((c) => c.country)} />
              </FieldRow>
              <FieldRow label={t('messaging.numbers.type')} htmlFor="bundle-type">
                <Select value={numberType} onValueChange={(v) => setNumberType(v as NumberType)}>
                  <SelectTrigger id="bundle-type" className="w-full">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {typesHere.map((type) => (
                      <SelectItem key={type} value={type}>
                        {t(`messaging.numbers.type.${type}` as MessageKey)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
            </>
          )}
          {bundle?.status === 'rejected' && bundle.rejectionReason ? <Notice tone="danger" title={t('messaging.bundle.rejected')} description={<ProviderText message={bundle.rejectionReason} />} /> : null}
          <FieldRow label={t('messaging.bundle.businessName')} htmlFor="bundle-business">
            <Input id="bundle-business" value={businessName} onChange={(e) => setBusinessName(e.target.value)} data-testid="bundle-business" />
          </FieldRow>
          {country && rules.error ? <ReadError error={rules.error} onRetry={() => void rules.refresh()} /> : null}
          {country && asked ? (
            <>
              {asked.needed ? null : <Notice tone="info" title={t('messaging.bundle.notNeeded', { country: name(country), type: t(`messaging.numbers.type.${numberType}` as MessageKey) })} />}
              {questions.length > 0 ? (
                <QuestionsForm fields={questions} value={details} onChange={setDetails} problems={detailProblems} pathOf={detailPath} idPrefix="bundle-detail" optionLabel={(f, option) => words.answer(f.key, option)} lettered={false} />
              ) : null}
              <p className="text-small-medium text-text">{t('messaging.bundle.address')}</p>
              {anywhere ? (
                <FieldRow label={t('messaging.numbers.country')} htmlFor="bundle-address-country">
                  <CountryPicker id="bundle-address-country" value={placeOfAddress} onChange={setAddressCountry} />
                </FieldRow>
              ) : (
                <p className="text-caption text-text-muted">{t('messaging.bundle.addressIn', { country: name(placeOfAddress) })}</p>
              )}
              <FieldRow label={t('messaging.bundle.street')} htmlFor="bundle-lines">
                <Textarea id="bundle-lines" value={lines} onChange={(e) => setLines(e.target.value)} className="min-h-16" data-testid="bundle-street" />
              </FieldRow>
              {field('bundle-city', 'messaging.numbers.city', city, setCity)}
              {field('bundle-region', 'messaging.numbers.region', region, setRegion)}
              {field('bundle-postal', 'messaging.numbers.postalCode', postal, setPostal)}
              {fromAddress.map((d) => (
                <p key={d.key} className="text-caption text-text-muted" data-testid={`bundle-from-address-${d.key}`}>
                  {t('messaging.bundle.fromAddress', { document: d.label })}
                  {d.description ? ` ${d.description}` : ''}
                </p>
              ))}
              {uploads.map((d) => {
                const chosen = kinds[d.key] ?? d.accepted[0]?.kind ?? '';
                const kept = onFile(d.accepted.map((a) => a.kind));
                return (
                  <FieldRow key={d.key} label={d.label} htmlFor={`bundle-doc-${d.key}`}>
                    <div className="flex flex-col gap-1">
                      {d.accepted.length > 1 ? (
                        <Select value={chosen} onValueChange={(kind) => chooseKind(d.key, kind)}>
                          <SelectTrigger className="w-full" aria-label={t('messaging.bundle.documentKind')}>
                            <SelectValue />
                          </SelectTrigger>
                          <SelectContent>
                            {d.accepted.map((a) => (
                              <SelectItem key={a.kind} value={a.kind}>
                                {a.label}
                              </SelectItem>
                            ))}
                          </SelectContent>
                        </Select>
                      ) : null}
                      <Input id={`bundle-doc-${d.key}`} type="file" accept="application/pdf,image/png,image/jpeg" onChange={(e) => pick(d.key, chosen, e.target.files?.[0])} data-testid={`bundle-doc-${d.key}`} />
                      <span className="text-caption text-text-muted">
                        {kept ? t('messaging.bundle.onFile', { name: kept }) : `${d.description ? `${d.description} ` : ''}${t('messaging.bundle.documentHint')}`}
                      </span>
                    </div>
                  </FieldRow>
                );
              })}
            </>
          ) : null}
          {problem ? <Notice tone="danger" title={t('messaging.phone.refused')} description={<ProviderText message={problem} />} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!ready} onClick={() => void submit()} data-testid="bundle-submit">
              {t(bundle ? 'messaging.bundle.resubmit' : 'messaging.bundle.submit')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function useBundleGate(country: string | null, numberType: NumberType | null) {
  const countries = useNumberCountries();
  const needs = country !== null && (countries.data?.countries.find((c) => c.country === country)?.types.find((o) => o.type === numberType)?.bundle ?? false);
  const list = useToolQuery('regulatory-bundles.list', needs && country ? { country, limit: 100 } : null);
  const bundles = (list.data?.bundles ?? []).filter((b) => b.numberType === numberType);
  const bundle = bundles.find((b) => b.status === 'approved') ?? bundles[0] ?? null;
  return { needs, bundle, blocked: needs && bundle?.status !== 'approved', loading: needs && list.loading };
}

export function BundleNotice({ country, numberType, bundle, readOnly }: { country: string; numberType: NumberType; bundle: Bundle | null; readOnly: boolean }) {
  const { t } = useApp();
  const name = useCountryName();
  const [open, setOpen] = useState(false);
  const what = { country: name(country), type: t(`messaging.numbers.type.${numberType}` as MessageKey) };
  const words = useDetailWords();
  const rules = useRequirements(country, bundle === null ? numberType : null).data;
  const asks = rules ? [...rules.fields.filter((f) => f.required).map((f) => words.label(f.key, f.label)), ...rules.documents.map((d) => d.label)] : [];
  if (bundle?.status === 'approved') return null;
  const withheld = bundle !== null && bundle.details === null;
  const action = (label: MessageKey) => (
    <Button size="sm" disabled={readOnly || withheld} onClick={() => setOpen(true)} data-testid="bundle-start">
      <Icon icon={FileCheck} size="sm" />
      {t(label)}
    </Button>
  );
  return (
    <div className="flex flex-col gap-2" data-testid="bundle-notice">
      {bundle === null ? (
        <Notice tone="warning" title={t('messaging.bundle.needed', what)} description={asks.length ? t('messaging.bundle.neededList', { items: asks.join('; ') }) : t('messaging.bundle.neededHint')} />
      ) : bundle.status === 'rejected' ? (
        <Notice tone="danger" title={t('messaging.bundle.rejectedFor', what)} description={bundle.rejectionReason ? <ProviderText message={bundle.rejectionReason} /> : t('messaging.bundle.noReason')} />
      ) : (
        <Notice tone="info" title={t('messaging.bundle.inReview', what)} description={t('messaging.bundle.inReviewHint')} />
      )}
      {bundle === null ? <span>{action('messaging.bundle.start')}</span> : bundle.status === 'rejected' ? <span>{action('messaging.bundle.resubmit')}</span> : null}
      {open ? bundle ? <BundleDialog bundle={bundle} onClose={() => setOpen(false)} /> : <BundleDialog country={country} numberType={numberType} onClose={() => setOpen(false)} /> : null}
    </div>
  );
}


function useFieldName(rules: ToolOutput<'regulatory-bundles.requirements'> | undefined): (field: string) => string {
  const { t } = useApp();
  const words = useDetailWords();
  return (field) => {
    const detail = /^details\.(.+)$/.exec(field)?.[1];
    if (detail !== undefined) return words.label(detail, rules?.fields.find((f) => f.key === detail)?.label ?? detail);
    if (field === 'address' || field.startsWith('address.')) return t('messaging.bundle.address');
    if (field === 'businessName') return t('messaging.bundle.businessName');
    if (field === 'documents' || field.startsWith('documents.')) return t('messaging.bundle.documents');
    return field;
  };
}

function BundleSheet({ bundle, readOnly, onFix, onClose }: { bundle: Bundle | null; readOnly: boolean; onFix: (bundle: Bundle) => void; onClose: () => void }) {
  const { t } = useApp();
  const name = useCountryName();
  return (
    <Sheet open={bundle !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <SheetContent
        title={bundle ? t('messaging.bundle.detailsTitle', { type: t(`messaging.numbers.type.${bundle.numberType}` as MessageKey), country: name(bundle.country) }) : ''}
        closeLabel={t('shell.close')}
        className="md:w-120"
        data-testid="bundle-details"
      >
        {bundle ? <BundleDetails key={bundle.id} bundle={bundle} readOnly={readOnly} onFix={onFix} /> : null}
      </SheetContent>
    </Sheet>
  );
}

function BundleDetails({ bundle: b, readOnly, onFix }: { bundle: Bundle; readOnly: boolean; onFix: (bundle: Bundle) => void }) {
  const { t, format } = useApp();
  const words = useDetailWords();
  const rules = useRequirements(b.country, b.numberType).data;
  const fieldName = useFieldName(rules);
  const changes = useChanges(b.id);
  const changedAt = changes?.[0]?.at ?? null;
  const decidedAt = lastDecision(changes, b.id, ['approved', 'rejected']);
  const when = (at: string) => format.dateTime(new Date(at));
  const filed = b.details !== null;
  const documentKind = (kind: string) => rules?.documents.flatMap((d) => d.accepted).find((a) => a.kind === kind)?.label ?? kind;
  return (
    <div className="flex flex-col gap-6">
      <div className="flex flex-col gap-3">
        <span data-testid="bundle-status">
          <StatusBadge status={b.status} />
        </span>
        {b.status === 'rejected' ? (
          <Notice
            tone="danger"
            title={t('messaging.bundle.rejected')}
            description={
              <>
                <span className="block">{b.rejectionReason ? <ProviderText message={b.rejectionReason} /> : t('messaging.bundle.noReason')}</span>
                {b.rejectedField ? <span className="block">{t('messaging.bundle.atField', { field: fieldName(b.rejectedField) })}</span> : null}
              </>
            }
            data-testid="bundle-rejection"
          />
        ) : null}
        {b.status === 'in-review' ? <Notice tone="info" title={t('messaging.bundle.reviewing')} /> : null}
        {(b.status === 'rejected' || b.status === 'draft') && filed && !readOnly ? (
          <Button size="sm" className="self-start" onClick={() => onFix(b)} data-testid="bundle-details-fix">
            {t('messaging.bundle.resubmit')}
          </Button>
        ) : null}
      </div>
      {filed ? (
        <DetailList title={t('messaging.bundle.detailsList')}>
          <DetailRow label={t('messaging.bundle.businessName')} testId="bundle-business-name">
            {b.businessName}
          </DetailRow>
          {Object.entries(b.details ?? {})
            .filter(([key]) => !ANSWERED_DETAILS.has(key))
            .map(([key, value]) => (
              <DetailRow key={key} label={words.label(key, rules?.fields.find((f) => f.key === key)?.label ?? key)} testId="bundle-detail">
                <span className="wrap-anywhere">{words.answer(key, value)}</span>
              </DetailRow>
            ))}
          {b.address ? (
            <DetailRow label={t('messaging.bundle.address')} testId="bundle-address">
              <AddressText address={b.address} />
            </DetailRow>
          ) : null}
          {(b.documents ?? []).map((d) => (
            <DetailRow key={d.id} label={documentKind(d.kind)} testId="bundle-document">
              <span className="wrap-anywhere">{d.fileName}</span>
            </DetailRow>
          ))}
        </DetailList>
      ) : null}
      <DetailList title={t('messaging.bundle.reviewTitle')}>
        {changedAt === null ? null : (
          <DetailRow label={t('messaging.bundle.changedAt')} testId="bundle-changed">
            {when(changedAt)}
          </DetailRow>
        )}
        {decidedAt === null ? null : (
          <DetailRow label={t('messaging.bundle.decidedAt')} testId="bundle-decided">
            {when(decidedAt)}
          </DetailRow>
        )}
        <DetailRow label={t('messaging.bundle.carrierRef')} testId="bundle-carrier-ref">
          {b.carrierRef === null ? <span className="text-text-muted">{t('messaging.bundle.noCarrierRef')}</span> : <Mono className="text-mono-meta wrap-anywhere">{b.carrierRef}</Mono>}
        </DetailRow>
      </DetailList>
    </div>
  );
}

export function Bundles({ readOnly }: { readOnly: boolean }) {
  const { t } = useApp();
  const name = useCountryName();
  const list = useToolQuery('regulatory-bundles.list', { limit: 100 });
  const [editing, setEditing] = useState<Bundle | 'new' | null>(null);
  const [openId, setOpenId] = useState<string | null>(null);
  const rows = list.data?.bundles ?? [];
  const opened = rows.find((b) => b.id === openId) ?? null;
  return (
    <SettingsCard
      title={t('messaging.bundle.list')}
      data-testid="phone-bundles"
      aside={
        <Button size="sm" disabled={readOnly} onClick={() => setEditing('new')} data-testid="bundle-add">
          <Icon icon={Plus} size="sm" />
          {t('messaging.bundle.title')}
        </Button>
      }
    >
      {list.error ? (
        <div className="px-6 py-4">
          <ReadError error={list.error} onRetry={() => void list.refresh()} />
        </div>
      ) : null}
      {list.data && rows.length === 0 ? <p className="px-6 py-4 text-small text-text-muted">{t('messaging.bundle.none')}</p> : null}
      {rows.length ? (
          <Table aria-label={t('messaging.bundle.list')}>
            <TableHeader>
              <TableRow>
                <TableHead className="ps-6">{t('messaging.numbers.country')}</TableHead>
                <TableHead>{t('messaging.numbers.type')}</TableHead>
                <TableHead>{t('messaging.phone.state')}</TableHead>
                <TableHead className="pe-6">
                  <span className="sr-only">{t('settings.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {rows.map((b) => (
                <TableRow key={b.id} className="cursor-pointer" {...openRowDetails(() => setOpenId(b.id))} data-testid="phone-bundle" data-status={b.status}>
                  <TableCell className="ps-6 text-small text-text">{name(b.country)}</TableCell>
                  <TableCell className="text-small text-text-secondary">{t(`messaging.numbers.type.${b.numberType}` as MessageKey)}</TableCell>
                  <TableCell>
                    <StatusBadge status={b.status} />
                    {b.status === 'rejected' && b.rejectionReason ? <span className="block text-caption text-danger">{plainOf(b.rejectionReason)}</span> : null}
                  </TableCell>
                  <TableCell className="pe-6 text-end" onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
                    {b.status === 'rejected' || b.status === 'draft' ? (
                      <Button size="sm" disabled={readOnly || b.details === null} onClick={() => setEditing(b)} data-testid="bundle-fix">
                        {t('messaging.bundle.resubmit')}
                      </Button>
                    ) : null}
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
      ) : null}
      <BundleSheet
        bundle={opened}
        readOnly={readOnly}
        onFix={(b) => {
          setOpenId(null);
          setEditing(b);
        }}
        onClose={() => setOpenId(null)}
      />
      {editing === 'new' ? <BundleDialog onClose={() => setEditing(null)} /> : editing ? <BundleDialog key={editing.id} bundle={editing} onClose={() => setEditing(null)} /> : null}
    </SettingsCard>
  );
}
