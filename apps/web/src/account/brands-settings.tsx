// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, EmptyState, FieldRow, FieldRowsStacked, Icon, Input, Mono, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { CheckCircle2, Globe, ImageUp, Mail, Palette, Plus, Trash2, XCircle } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { Link } from '@tanstack/react-router';
import { useAllowed } from '../api/boot.ts';
import { useApi, useToolQuery, useEvery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { languageName } from '../i18n/translator.ts';
import { ReadOnlyNotice, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { DnsRecords, FoundBadge, type DnsRecordRow } from '../settings/dns-records.tsx';
import { useToast } from '../shell/toasts.tsx';
import { featureLabel } from '../shell/features.ts';
import { accentHex, ColourInput } from '../shared/colour-input.tsx';
import { errorOf, FormDialog, Loaded } from './parts.tsx';
import { FEATURE_GROUPS } from './selling-plan-editor.tsx';
import { paymentAccountNames } from '../shared/payment-account-name.ts';

interface Domain {
  host: string;
  purpose: string;
  status: 'pending' | 'verified' | 'failing';
  verification: { type: 'TXT'; name: string; value: string };
  zone: string;
  records: { type: 'TXT' | 'CNAME'; name: string; enterHost: string; value: string }[];
  certificate: string;
}

interface Brand {
  id: string;
  name: string;
  isDefault: boolean;
  logoUrl: string | null;
  faviconUrl: string | null;
  paymentAccountId: string | null;
  colours: { primary: string; accent?: string; background?: string };
  defaultLocale: string;
  helpUrl: string | null;
  termsUrl: string | null;
  privacyUrl: string | null;
  appHost: string;
  domains: Domain[];
  linkHost: string;
  email: { domain: string; fromName: string; neutral: boolean };
  layout: { kind: 'side' | 'top'; collapsed: boolean };
  css: string;
  words: Record<string, Record<string, string>>;
}

const WORD_KEYS: readonly string[] = FEATURE_GROUPS.flatMap((g) => g.modules).map((m) => `module.${m}`);

function BrandCss({ brand }: { brand: Brand }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [css, setCss] = useState(brand.css);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const save = async () => {
    setBusy(true);
    setError(null);
    await change({
      tool: 'brands.css.set',
      input: { brandId: brand.id, css },
      done: () => t('brands.cssSaved'),
      refresh: ['brands.list', 'brands.theme.get'],
      onError: (refused) => {
        const message = refused.fieldMessage('css');
        if (message === null) return false;
        setError(message);
        return true;
      },
    });
    setBusy(false);
  };
  return (
    <form
      className="flex flex-col gap-2 border-t border-border pt-3"
      onSubmit={(e) => {
        e.preventDefault();
        if (css !== brand.css && !busy) void save();
      }}
      data-testid="brand-css"
    >
      <FieldRow label={t('brands.css')} htmlFor={`brand-css-${brand.id}`} error={error}>
        <Textarea id={`brand-css-${brand.id}`} className="font-mono" rows={6} value={css} onChange={(e) => setCss(e.target.value)} spellCheck={false} data-testid="brand-css-input" />
      </FieldRow>
      <p className="text-small text-text-muted">{t('brands.cssHint')}</p>
      <div>
        <Button type="submit" disabled={css === brand.css || busy} data-testid="brand-css-save">
          {t('wallet.save')}
        </Button>
      </div>
    </form>
  );
}

function BrandWording({ brand }: { brand: Brand }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const saved = brand.words[brand.defaultLocale] ?? {};
  const [words, setWords] = useState<Record<string, string>>(saved);
  const [adding, setAdding] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const label = (key: string) => (key.startsWith('module.') ? t(featureLabel(key.slice('module.'.length))) || key : key);
  const keys = [...new Set([...Object.keys(saved), ...Object.keys(words)])];
  const changed = Object.fromEntries(keys.flatMap((key) => ((words[key] ?? '').trim() === (saved[key] ?? '') ? [] : [[key, (words[key] ?? '').trim()]])));
  const free = WORD_KEYS.filter((key) => !(key in words));
  const save = async () => {
    setBusy(true);
    setError(null);
    await change({
      tool: 'brands.wording.set',
      input: { brandId: brand.id, words: changed },
      done: () => t('brands.wordingSaved'),
      refresh: ['brands.list', 'brands.theme.get'],
      onError: (refused) => {
        const message = refused.fieldMessage('words');
        if (message === null) return false;
        setError(message);
        return true;
      },
    });
    setBusy(false);
  };
  return (
    <form
      className="flex flex-col gap-2 border-t border-border pt-3"
      onSubmit={(e) => {
        e.preventDefault();
        if (Object.keys(changed).length > 0 && !busy) void save();
      }}
      data-testid="brand-wording"
    >
      <span className="text-body-medium text-text">{t('brands.wording')}</span>
      <p className="text-small text-text-muted">{t('brands.wordingHint', { language: languageName(brand.defaultLocale) })}</p>
      {Object.keys(words).map((key) => (
        <div key={key} className="flex flex-wrap items-center gap-2" data-testid="brand-word">
          <span className="w-48 text-body text-text" title={key}>
            {label(key)}
          </span>
          <Input
            className="w-64"
            aria-label={t('brands.wordFor', { word: label(key) })}
            value={words[key] ?? ''}
            onChange={(e) => setWords((now) => ({ ...now, [key]: e.target.value }))}
            data-testid={`brand-word-${key}`}
          />
          <Button
            size="sm"
            variant="ghost"
            onClick={() => setWords((now) => Object.fromEntries(Object.entries(now).filter(([k]) => k !== key)))}
          >
            {t('brands.wordRemove')}
          </Button>
        </div>
      ))}
      {free.length > 0 ? (
        <div className="flex flex-wrap items-center gap-2">
          <Select value={adding} onValueChange={setAdding}>
            <SelectTrigger className="w-64" aria-label={t('brands.wordAdd')} data-testid="brand-word-add">
              <SelectValue placeholder={t('brands.wordAdd')} />
            </SelectTrigger>
            <SelectContent>
              {free.map((key) => (
                <SelectItem key={key} value={key}>
                  {label(key)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Button
            size="sm"
            disabled={adding === ''}
            onClick={() => {
              if (adding === '') return;
              setWords((now) => ({ ...now, [adding]: '' }));
              setAdding('');
            }}
          >
            {t('brands.wordAddButton')}
          </Button>
        </div>
      ) : null}
      {error ? (
        <p className="text-small text-danger" role="alert" data-testid="brand-wording-error">
          {error}
        </p>
      ) : null}
      <div>
        <Button type="submit" disabled={Object.keys(changed).length === 0 || busy} data-testid="brand-wording-save">
          {t('wallet.save')}
        </Button>
      </div>
    </form>
  );
}

const HEX = /^#[0-9a-fA-F]{6}$/;

function httpsOrEmpty(value: string): boolean {
  return value.trim() === '' || /^https:\/\/\S+$/i.test(value.trim());
}
const PURPOSES = ['app', 'portal', 'help', 'mcp', 'links'] as const;

const IMAGE_TYPES = ['image/png', 'image/svg+xml', 'image/jpeg', 'image/x-icon', 'image/webp'] as const;
type ImageType = (typeof IMAGE_TYPES)[number];
const IMAGE_MAX_BYTES = 2_500_000;

function readImage(file: File): Promise<{ contentType: ImageType; contentBase64: string }> {
  return new Promise((resolve, reject) => {
    const type = IMAGE_TYPES.find((t) => t === file.type);
    if (!type) return reject(new Error('type'));
    if (file.size > IMAGE_MAX_BYTES) return reject(new Error('size'));
    const reader = new FileReader();
    reader.onload = () => {
      const url = typeof reader.result === 'string' ? reader.result : '';
      resolve({ contentType: type, contentBase64: url.slice(url.indexOf(',') + 1) });
    };
    reader.onerror = () => reject(new Error('read'));
    reader.readAsDataURL(file);
  });
}

function BrandImage({ brand, field }: { brand: Brand; field: 'logo' | 'favicon' }) {
  const { t } = useApp();
  const toast = useToast();
  const { change } = useSettingsChange();
  const input = useRef<HTMLInputElement>(null);
  const url = field === 'logo' ? brand.logoUrl : brand.faviconUrl;
  const pick = async (file: File | undefined) => {
    if (!file) return;
    try {
      const image = await readImage(file);
      void change({
        tool: 'brands.update',
        input: { id: brand.id, [field]: image },
        done: () => t(field === 'logo' ? 'brands.logoSaved' : 'brands.faviconSaved'),
        refresh: ['brands.list', 'brands.theme.get'],
      });
    } catch (caught) {
      const why = caught instanceof Error ? caught.message : 'read';
      toast({ message: t(why === 'size' ? 'brands.imageTooLarge' : why === 'type' ? 'brands.imageType' : 'brands.imageUnread'), tone: 'danger' });
    }
  };
  return (
    <div className="flex items-center gap-3" data-testid={`brand-${field}`}>
      <div className={field === 'logo' ? 'flex h-14 w-36 items-center justify-center rounded-md border border-border bg-surface-subtle p-1' : 'flex size-14 items-center justify-center rounded-md border border-border bg-surface-subtle p-1'}>
        {url ? <img src={url} alt={t(field === 'logo' ? 'brands.logo' : 'brands.favicon')} className="max-h-full max-w-full object-contain" /> : <Icon icon={ImageUp} className="text-text-muted" />}
      </div>
      <div className="flex flex-col gap-1">
        <span className="text-body-medium text-text">{t(field === 'logo' ? 'brands.logo' : 'brands.favicon')}</span>
        <span className="text-small text-text-muted">{t(field === 'logo' ? 'brands.logoHint' : 'brands.faviconHint')}</span>
        <input
          ref={input}
          type="file"
          accept={IMAGE_TYPES.join(',')}
          className="sr-only"
          aria-label={t(field === 'logo' ? 'brands.logoUpload' : 'brands.faviconUpload')}
          data-testid={`brand-${field}-file`}
          onChange={(e) => {
            void pick(e.target.files?.[0]);
            e.target.value = '';
          }}
        />
        <span>
          <Button size="sm" onClick={() => input.current?.click()} data-testid={`brand-${field}-upload`}>
            <Icon icon={ImageUp} size="sm" />
            {url ? t('brands.replace') : t('brands.upload')}
          </Button>
        </span>
      </div>
    </div>
  );
}

const providerName = (id: string) => id.charAt(0).toUpperCase() + id.slice(1);

function BrandPayments({ brand }: { brand: Brand }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const list = useToolQuery('payments.accounts.list', {});
  const accounts = (list.data?.accounts ?? []).filter((a) => a.subAccountId === null && a.status !== 'disconnected');
  const current = (list.data?.accounts ?? []).find((a) => a.id === brand.paymentAccountId);
  return (
    <div className="flex flex-wrap items-center gap-3 border-t border-border pt-3" data-testid="brand-payment-account">
      <span className="text-body-medium text-text">{t('brands.sellsThrough')}</span>
      {list.data === undefined ? (
        <div className="min-w-48 flex-1">
          <Loaded query={list} rows={1}>{() => null}</Loaded>
        </div>
      ) : accounts.length === 0 && !current ? (
        <span className="text-body text-text-muted">
          {t('brands.noPaymentAccount')}{' '}
          <Link to="/agency/settings/$section" params={{ section: 'payment-accounts' }} className="text-accent hover:underline">
            {t('brands.connectPaymentAccount')}
          </Link>
        </span>
      ) : (
        <>
          <Select
            value={brand.paymentAccountId ?? ''}
            onValueChange={(paymentAccountId) =>
              void change({ tool: 'brands.payment-account.set', input: { brandId: brand.id, paymentAccountId }, done: () => t('brands.paymentAccountSaved', { name: brand.name }), refresh: ['brands.list'] })
            }
          >
            <SelectTrigger className="w-72" aria-label={t('brands.sellsThrough')} data-testid="brand-payment-account-select">
              <SelectValue placeholder={t('brands.choosePaymentAccount')} />
            </SelectTrigger>
            <SelectContent>
              {accounts.map((a) => (
                <SelectItem key={a.id} value={a.id} disabled={!a.canTakePayments}>
                  {`${paymentAccountNames(accounts, providerName)(a)}${a.canTakePayments ? '' : ` (${t('brands.paymentAccountFinish')})`}`}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          {current && !current.canTakePayments ? <Badge tone="warning">{t('brands.paymentAccountNotReady')}</Badge> : null}
          {brand.paymentAccountId === null && !accounts.some((a) => a.canTakePayments) ? (
            <span className="text-small text-text-muted">
              {t('brands.paymentAccountWaiting')}{' '}
              <Link to="/agency/settings/$section" params={{ section: 'payment-accounts' }} className="text-accent hover:underline">
                {t('settings.section.payment-accounts')}
              </Link>
            </span>
          ) : null}
        </>
      )}
    </div>
  );
}

const LOOK_AGAIN_MS = 20_000;

function BrandDomainRecords({ brandId, domain, sender }: { brandId: string; domain: Brand['domains'][number]; sender: string }) {
  const { t } = useApp();
  const check = useToolQuery('brands.domains.check', { brandId, host: domain.host });
  const ready = check.data?.ready === true;
  useEvery(!ready, check.refresh, LOOK_AGAIN_MS);
  const rows = (check.data?.records ?? domain.records.map((r) => ({ ...r, found: null, holds: [], note: null }))).map((r): DnsRecordRow => ({
    type: r.type,
    name: r.name,
    enterHost: r.enterHost,
    value: r.value,
    status: <FoundBadge found={r.found} />,
    note: r.note ?? (r.found === false && r.holds.length > 0 ? t('brands.dnsHolds', { value: r.holds.join(', ') }) : null),
  }));
  return (
    <div className="flex flex-col gap-2" data-testid="brand-domain-records">
      <p className="text-small text-text-secondary">
        {domain.purpose === 'email' ? t(ready ? 'brands.emailReady' : 'brands.emailRecords', { from: sender }) : t(ready ? 'brands.recordsReady' : 'brands.recordsNeeded', { count: domain.records.length })}
      </p>
      <DnsRecords zone={domain.zone} records={rows} testId="brand-dns" />
    </div>
  );
}

function BrandEmail({ brand }: { brand: Brand }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const waiting = brand.domains.filter((d) => d.purpose === 'email' && d.host !== brand.email.domain);
  const [domain, setDomain] = useState(brand.email.neutral ? (waiting[0]?.host ?? '') : brand.email.domain);
  const [fromName, setFromName] = useState(brand.email.fromName);
  const [error, setError] = useState<string | null>(null);
  const [checking, setChecking] = useState(false);
  const check = useToolQuery('brands.email-domain.check', checking ? { brandId: brand.id } : null);
  const save = async () => {
    setError(null);
    try {
      const host = domain.trim().toLowerCase().replace(/\.$/, '');
      if (!brand.domains.some((d) => d.host === host)) {
        await api.change('brands.domains.add', { brandId: brand.id, host, purpose: 'email' });
        api.cache.invalidate('brands.list');
        return;
      }
      await api.change('brands.email-domain.set', { brandId: brand.id, domain: host, ...(fromName.trim() ? { fromName: fromName.trim() } : {}) });
      api.cache.invalidate('brands.list', 'brands.email-domain.check');
      toast({ message: t('brands.emailSaved', { domain: domain.trim() }) });
    } catch (caught) {
      setError(errorOf(caught).message);
      api.cache.invalidate('brands.domains.check');
    }
  };
  return (
    <div id={brand.isDefault ? 'brand-email' : undefined} tabIndex={brand.isDefault ? -1 : undefined} className="flex scroll-mt-6 flex-col gap-2 rounded-sm border-t border-border pt-3 outline-none transition-shadow data-[linked=true]:ring-2 data-[linked=true]:ring-focus" data-testid="brand-email">
      <span className="flex items-center gap-2 text-body-medium text-text">
        <Icon icon={Mail} size="sm" className="text-text-muted" />
        {t('brands.email')}
      </span>
      <p className="text-small text-text-muted">
        {t('brands.emailNeutral', { domain: brand.email.domain, name: brand.email.fromName })}
      </p>
      <form
        className="flex flex-wrap items-end gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          if (domain.trim()) void save();
        }}
      >
        <FieldRowsStacked.Provider value={true}>
          <FieldRow label={t('brands.emailDomain')} htmlFor={`brand-email-${brand.id}`} className="w-72">
            <Input id={`brand-email-${brand.id}`} placeholder={t('brands.emailDomainPlaceholder')} value={domain} onChange={(e) => setDomain(e.target.value)} data-testid="brand-email-domain" />
          </FieldRow>
          <FieldRow label={t('brands.fromName')} htmlFor={`brand-from-${brand.id}`} className="w-56">
            <Input id={`brand-from-${brand.id}`} value={fromName} onChange={(e) => setFromName(e.target.value)} data-testid="brand-email-from" />
          </FieldRow>
        </FieldRowsStacked.Provider>
        <Button type="submit" disabled={!domain.trim()} data-testid="brand-email-save">
          {t('brands.emailUse')}
        </Button>
        {brand.email.neutral ? null : (
          <Button type="button" variant="ghost" onClick={() => (checking ? void check.refresh() : setChecking(true))} data-testid="brand-email-check">
            {t('brands.emailCheck')}
          </Button>
        )}
      </form>
      {error ? <p role="alert" className="text-small text-danger">{error}</p> : null}
      {checking && check.data ? (
        <div className="flex flex-col gap-2" data-testid="brand-email-checks">
          <ul className="flex flex-col gap-1 text-small">
            {check.data.checks.map((c, i) => (
              <li key={`${c.check}-${i}`} className="flex items-start gap-2">
                <Icon icon={c.passed ? CheckCircle2 : XCircle} size="sm" className={c.passed ? 'text-success' : 'text-danger'} />
                <span className="min-w-0">
                  <span className="text-text">{c.check}</span>
                  {c.fix ? <span className="text-text-muted"> {c.fix}</span> : null}
                </span>
              </li>
            ))}
          </ul>
          {check.data.checks.some((c) => c.record) ? <DnsRecords zone={check.data.zone} records={check.data.checks.flatMap((c) => c.record ?? [])} testId="brand-email-dns" /> : null}
        </div>
      ) : null}
      {waiting.map((d) => (
        <BrandDomainRecords key={d.host} brandId={brand.id} domain={d} sender={brand.email.domain} />
      ))}
    </div>
  );
}

function BrandLinks({ brand }: { brand: Brand }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const verified = brand.domains.filter((d) => d.purpose === 'links' && d.status === 'verified');
  if (verified.length === 0) return null;
  return (
    <div className="flex flex-wrap items-center gap-3" data-testid="brand-link-domain">
      <span className="text-body-medium text-text">{t('brands.linkDomain')}</span>
      <Select value={verified.some((d) => d.host === brand.linkHost) ? brand.linkHost : ''} onValueChange={(host) => void change({ tool: 'brands.links.set', input: { brandId: brand.id, host }, done: () => t('brands.linkDomainSaved', { host }), refresh: ['brands.list'] })}>
        <SelectTrigger className="w-72" aria-label={t('brands.linkDomain')}>
          <SelectValue placeholder={brand.linkHost} />
        </SelectTrigger>
        <SelectContent>
          {verified.map((d) => (
            <SelectItem key={d.host} value={d.host}>
              {d.host}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </div>
  );
}

function BrandCard({ brand }: { brand: Brand }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const { change } = useSettingsChange();
  const [name, setName] = useState(brand.name);
  const [colour, setColour] = useState(brand.colours.primary);
  const [help, setHelp] = useState(brand.helpUrl ?? '');
  const [terms, setTerms] = useState(brand.termsUrl ?? '');
  const [privacy, setPrivacy] = useState(brand.privacyUrl ?? '');
  const [host, setHost] = useState('');
  const [purpose, setPurpose] = useState<(typeof PURPOSES)[number]>('app');
  const [hostError, setHostError] = useState<string | null>(null);
  const refresh = ['brands.list', 'brands.menu.get'] as const;
  const dirty =
    name.trim() !== brand.name ||
    colour !== brand.colours.primary ||
    help.trim() !== (brand.helpUrl ?? '') ||
    terms.trim() !== (brand.termsUrl ?? '') ||
    privacy.trim() !== (brand.privacyUrl ?? '');
  const save = () =>
    void change({
      tool: 'brands.update',
      input: {
        id: brand.id,
        ...(name.trim() !== brand.name ? { name: name.trim() } : {}),
        ...(colour !== brand.colours.primary ? { colours: { ...brand.colours, primary: colour } } : {}),
        ...(help.trim() !== (brand.helpUrl ?? '') ? { helpUrl: help.trim() || null } : {}),
        ...(terms.trim() !== (brand.termsUrl ?? '') ? { termsUrl: terms.trim() || null } : {}),
        ...(privacy.trim() !== (brand.privacyUrl ?? '') ? { privacyUrl: privacy.trim() || null } : {}),
      },
      done: () => t('brands.saved', { name: name.trim() }),
      refresh,
    });
  const clientCount = useToolQuery('clients.list', { brandId: brand.id, limit: 1 }).data?.count;
  const addDomain = async () => {
    setHostError(null);
    try {
      await api.change('brands.domains.add', { brandId: brand.id, host: host.trim(), purpose });
      api.cache.invalidate(...refresh);
      setHost('');
      toast({ message: t('brands.domainAdded') });
    } catch (caught) {
      setHostError(errorOf(caught).message);
    }
  };
  return (
    <Card
      data-flat
      className="-mx-4"
      data-testid={`brand-${brand.name}`}
      title={
        <span className="inline-flex items-center gap-2">
          {brand.name}
          {brand.isDefault ? <Badge>{t('brands.default')}</Badge> : null}
          {clientCount === undefined ? null : <span className="text-small text-text-muted">{t('brands.clients', { count: clientCount })}</span>}
        </span>
      }
      actions={
        brand.isDefault ? undefined : (
          <Button size="sm" variant="ghost" onClick={() => void change({ tool: 'brands.delete', input: { id: brand.id }, done: () => t('brands.deleted', { name: brand.name }), refresh })}>
            <Icon icon={Trash2} size="sm" />
            {t('snapshots.delete')}
          </Button>
        )
      }
    >
      <div className="flex flex-col gap-4 px-3 pb-3">
        <div className="flex flex-wrap gap-6">
          <BrandImage brand={brand} field="logo" />
          <BrandImage brand={brand} field="favicon" />
        </div>
        <form
          className="grid grid-cols-1 gap-3 border-t border-border pt-3 md:grid-cols-2"
          onSubmit={(e) => {
            e.preventDefault();
            if (dirty && name.trim() && HEX.test(colour) && httpsOrEmpty(terms) && httpsOrEmpty(privacy)) save();
          }}
        >
          <FieldRow label={t('brands.name')} htmlFor={`brand-name-${brand.id}`}>
            <Input id={`brand-name-${brand.id}`} value={name} onChange={(e) => setName(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('brands.colour')} htmlFor={`brand-colour-${brand.id}`} error={HEX.test(colour) ? null : t('brands.colourHint')}>
            <ColourInput id={`brand-colour-${brand.id}`} label={t('brands.colour')} value={colour} onChange={setColour} testId="brand-colour" />
          </FieldRow>
          <FieldRow label={t('brands.help')} htmlFor={`brand-help-${brand.id}`}>
            <Input id={`brand-help-${brand.id}`} type="url" placeholder={t('brands.helpPlaceholder')} value={help} onChange={(e) => setHelp(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('brands.terms')} htmlFor={`brand-terms-${brand.id}`} error={httpsOrEmpty(terms) ? null : t('brands.legalHint')}>
            <Input id={`brand-terms-${brand.id}`} type="url" placeholder={t('brands.termsPlaceholder')} value={terms} onChange={(e) => setTerms(e.target.value)} data-testid="brand-terms" />
          </FieldRow>
          <FieldRow label={t('brands.privacy')} htmlFor={`brand-privacy-${brand.id}`} error={httpsOrEmpty(privacy) ? null : t('brands.legalHint')}>
            <Input id={`brand-privacy-${brand.id}`} type="url" placeholder={t('brands.privacyPlaceholder')} value={privacy} onChange={(e) => setPrivacy(e.target.value)} data-testid="brand-privacy" />
          </FieldRow>
          <div className="md:col-span-2">
            <Button variant="primary" type="submit" disabled={!dirty || !name.trim() || !HEX.test(colour) || !httpsOrEmpty(terms) || !httpsOrEmpty(privacy)}>
              {t('wallet.save')}
            </Button>
          </div>
        </form>

        <BrandPayments brand={brand} />
        <BrandEmail brand={brand} />
        <BrandCss key={brand.css} brand={brand} />
        <BrandWording key={JSON.stringify(brand.words[brand.defaultLocale] ?? {})} brand={brand} />

        <div id={brand.isDefault ? 'brand-domains' : undefined} tabIndex={brand.isDefault ? -1 : undefined} className="flex scroll-mt-6 flex-col gap-2 rounded-sm border-t border-border pt-3 outline-none transition-shadow data-[linked=true]:ring-2 data-[linked=true]:ring-focus" data-testid="brand-domains">
          <span className="text-body-medium text-text">{t('brands.domains')}</span>
          <p className="text-small text-text-muted">{t('brands.hosts', { app: brand.appHost, email: brand.email.domain })}</p>
          <BrandLinks brand={brand} />
          {brand.domains.map((d) => (
            <div key={d.host} className="flex flex-wrap items-center gap-2 rounded-md border border-border p-2 text-body">
              <Icon icon={Globe} size="sm" className="text-text-muted" />
              <Mono>{d.host}</Mono>
              <Badge>{t(`brands.purpose.${d.purpose}` as Parameters<typeof t>[0])}</Badge>
              {d.purpose === 'email' && d.host !== brand.email.domain ? <Badge>{t('brands.emailUnused')}</Badge> : <Badge tone={d.status === 'verified' ? 'success' : d.status === 'failing' ? 'danger' : 'warning'}>{t(`brands.status.${d.status}`)}</Badge>}
              {d.status !== 'verified' && d.purpose !== 'email' ? (
                <div className="order-last basis-full pt-1">
                  <BrandDomainRecords brandId={brand.id} domain={d} sender={brand.email.domain} />
                </div>
              ) : null}
              <span className="ms-auto flex gap-1">
                {d.status !== 'verified' && d.purpose !== 'email' ? (
                  <Button size="sm" onClick={() => void change({ tool: 'brands.domains.verify', input: { brandId: brand.id, host: d.host }, done: () => t('brands.verified', { host: d.host }), refresh })}>
                    {t('brands.verify')}
                  </Button>
                ) : null}
                <Button size="sm" variant="ghost" onClick={() => void change({ tool: 'brands.domains.remove', input: { brandId: brand.id, host: d.host }, done: () => t('brands.domainRemoved', { host: d.host }), refresh })}>
                  {t('brands.remove')}
                </Button>
              </span>
            </div>
          ))}
          <form
            className="flex flex-wrap items-end gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              if (host.trim()) void addDomain();
            }}
          >
            <FieldRowsStacked.Provider value={true}>
              <FieldRow label={t('brands.domain')} htmlFor={`brand-host-${brand.id}`} error={hostError} className="w-72">
                <Input id={`brand-host-${brand.id}`} placeholder={t('brands.domainPlaceholder')} value={host} onChange={(e) => setHost(e.target.value)} />
              </FieldRow>
              <FieldRow label={t('brands.purpose')} htmlFor={`brand-purpose-${brand.id}`} className="w-56">
                <Select value={purpose} onValueChange={(v) => setPurpose(PURPOSES.find((p) => p === v) ?? 'app')}>
                  <SelectTrigger id={`brand-purpose-${brand.id}`} className="min-w-52">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {PURPOSES.map((p) => (
                      <SelectItem key={p} value={p}>
                        {t(`brands.purpose.${p}`)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
            </FieldRowsStacked.Provider>
            <Button type="submit" disabled={!host.trim()}>
              {t('brands.addDomain')}
            </Button>
          </form>
        </div>
      </div>
    </Card>
  );
}

export function BrandsSection() {
  const { allowed } = useAllowed(['brands.create']);
  const canCreate = allowed?.has('brands.create') === true;
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const brands = useToolQuery('brands.list', {});
  const [creating, setCreating] = useState(false);
  const [name, setName] = useState('');
  const [colour, setColour] = useState(accentHex);
  const loaded = brands.data !== undefined;
  useEffect(() => {
    const target = window.location.hash.slice(1);
    if (!loaded || (target !== 'brand-domains' && target !== 'brand-email')) return;
    const section = document.getElementById(target);
    if (!section) return;
    section.scrollIntoView({ block: 'start' });
    section.focus({ preventScroll: true });
    section.dataset['linked'] = 'true';
    const done = window.setTimeout(() => delete section.dataset['linked'], 2400);
    return () => window.clearTimeout(done);
  }, [loaded]);
  return (
    <div className="flex max-w-240 flex-col gap-4" data-testid="settings-brands">
      <SectionHeader
        title={t('settings.section.brands')}
        actions={canCreate ? (
          <Button variant="primary" onClick={() => setCreating(true)} data-testid="brand-create-open">
            <Icon icon={Plus} size="sm" />
            {t('brands.create')}
          </Button>
        ) : null}
      />
      <ReadOnlyNotice />
      <Loaded query={brands}>
        {(data) =>
          data.brands.length === 0 ? (
            <EmptyState icon={Palette} title={t('brands.empty')} />
          ) : (
            <div className="flex flex-col gap-4">
              {data.brands.map((b) => (
                <BrandCard key={`${b.id}-${b.name}-${b.colours.primary}-${b.email.domain}`} brand={b} />
              ))}
            </div>
          )
        }
      </Loaded>
      <FormDialog
        open={creating && canCreate}
        onClose={() => setCreating(false)}
        testId="brand-create"
        title={t('brands.create')}
        submit={t('brands.createSubmit')}
        disabled={!name.trim() || !HEX.test(colour)}
        fields={['name', 'colours']}
        onSubmit={async () => {
          try {
            await api.change('brands.create', { name: name.trim(), colours: { primary: colour } });
            api.cache.invalidate('brands.list');
            toast({ message: t('brands.created', { name: name.trim() }) });
            setName('');
            return null;
          } catch (caught) {
            return errorOf(caught);
          }
        }}
      >
        {(error) => (
          <>
            <FieldRow label={t('brands.name')} htmlFor="new-brand-name" error={error?.fieldMessage('name') ?? null}>
              <Input id="new-brand-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} />
            </FieldRow>
            <FieldRow label={t('brands.colour')} htmlFor="new-brand-colour" error={error?.fieldMessage('colours') ?? (colour === '' || HEX.test(colour) ? null : t('brands.colourHint'))}>
              <ColourInput id="new-brand-colour" label={t('brands.colour')} value={colour} onChange={setColour} testId="new-brand-colour" />
            </FieldRow>
          </>
        )}
      </FormDialog>
    </div>
  );
}
