// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, EmptyState, FieldRow, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch } from '@mados/ui';
import { KeyRound, Plus, RefreshCw } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { noteDisconnected } from '../api/session.ts';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { DnsRecords } from '../settings/dns-records.tsx';
import { ReadOnlyNotice, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { errorOf, FormDialog, Loaded } from './parts.tsx';

interface BrandRef {
  id: string;
  name: string;
  isDefault: boolean;
}

type Connection = ToolOutput<'auth.sso.list'>['connections'][number];

const READS = ['auth.sso.list', 'needs-attention.list', 'users.list'] as const;

function hostOf(issuer: string): string {
  try {
    return new URL(issuer).host;
  } catch {
    return issuer;
  }
}

export function useDisconnectWords(): (domains: string[]) => string {
  const { t } = useApp();
  const mine = useToolQuery('users.get', { id: useApi().session.userId }).data?.email.split('@').pop()?.toLowerCase();
  return (domains) => (domains.length === 0 ? t('sso.disconnectUnused') : t(mine !== undefined && domains.includes(mine) ? 'sso.disconnectWhatYou' : 'sso.disconnectWhat', { domains: domains.join(', ') }));
}

const domainsOf = (text: string) => [...new Set(text.split(/[\s,;]+/).map((d) => d.trim().replace(/^@/, '')).filter((d) => d !== ''))];

export function SsoSection() {
  const { t } = useApp();
  const sso = useToolQuery('auth.sso.list', {});
  const brands = useToolQuery('brands.list', {});
  const [connecting, setConnecting] = useState(false);
  const brandList = brands.data?.brands ?? [];
  const brandName = (id: string) => brandList.find((b) => b.id === id)?.name ?? '';
  return (
    <div className="flex max-w-200 flex-col gap-4" data-testid="settings-sso">
      <SectionHeader
        title={t('settings.section.sso')}
        actions={
          <Button variant="primary" onClick={() => setConnecting(true)} disabled={brandList.length === 0} data-testid="sso-connect-open">
            <Icon icon={Plus} size="sm" />
            {t('sso.connect')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      <Loaded query={sso} rows={2}>
        {(data) =>
          data.connections.length === 0 ? (
            <EmptyState icon={KeyRound} title={t('sso.empty')} />
          ) : (
            <ul className="flex flex-col gap-3" data-testid="sso-connections">
              {data.connections.map((c) => (
                <ConnectionCard key={c.id} connection={c} brandName={brandList.length > 1 ? brandName(c.brandId) : null} />
              ))}
            </ul>
          )
        }
      </Loaded>
      {connecting ? <ConnectDialog brands={brandList} onClose={() => setConnecting(false)} /> : null}
    </div>
  );
}

function ConnectionCard({ connection: c, brandName }: { connection: Connection; brandName: string | null }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const [ending, setEnding] = useState(false);
  const [suggested, setSuggested] = useState(false);
  const host = hostOf(c.issuer);
  const names = c.emailDomains.join(', ');
  const before = c.connectedBefore !== null;
  const waiting = c.domains.filter((d) => !d.proven);
  const working = c.domains.filter((d) => before || d.proven).map((d) => d.domain);
  const disconnectWords = useDisconnectWords();
  const on = format.date(new Date(c.connectedAt));
  const made = c.connectedBy ? t('sso.connectedBy', { name: c.connectedBy.name, date: on }) : c.connectedBefore !== null ? t('sso.connectedBefore', { date: format.date(new Date(c.connectedBefore)) }) : t('sso.connectedOn', { date: on });
  return (
    <li data-testid="sso-connection" data-issuer={host} data-enforced={c.enforced}>
      <Card
        title={
          <span className="inline-flex flex-wrap items-center gap-2">
            {host}
            {brandName === null ? null : <Badge>{brandName}</Badge>}
          </span>
        }
        actions={
          c.ownerLeft ? null : (
            <Button size="sm" variant="ghost" onClick={() => setEnding(true)} data-testid="sso-disconnect">
              {t('sso.disconnect')}
            </Button>
          )
        }
      >
        <div className="flex flex-col gap-4 px-4 pb-4">
          {c.ownerLeft ? (
            <Notice
              tone="warning"
              title={t('sso.ownerLeft', { name: c.connectedBy?.name ?? '' })}
              description={t('sso.ownerLeftWhy', { domains: names })}
              data-testid="sso-owner-left"
              action={
                <span className="flex flex-wrap gap-2">
                  <Button size="sm" onClick={() => setEnding(true)} data-testid="sso-left-disconnect">
                    {t('sso.disconnect')}
                  </Button>
                  <Button size="sm" variant="ghost" onClick={() => void change({ tool: 'auth.sso.keep', input: { id: c.id }, refresh: READS, done: () => t('sso.kept', { host }) })} data-testid="sso-left-keep">
                    {t('sso.keep')}
                  </Button>
                </span>
              }
            />
          ) : null}
          <p className="text-small text-text-muted" data-testid="sso-made">
            {made}
          </p>
          <div className="flex flex-col gap-1">
            <p className="text-small-medium text-text-secondary">{t('sso.domains')}</p>
            <ul className="flex flex-wrap gap-1">
              {c.domains.map((d) => (
                <li key={d.domain} data-testid="sso-domain" data-proven={d.proven}>
                  <Badge className="font-mono" tone={d.proven ? 'success' : before ? 'neutral' : 'warning'}>
                    {d.domain}
                  </Badge>
                </li>
              ))}
            </ul>
          </div>
          {waiting.length > 0 && before && !suggested ? (
            <div className="flex flex-wrap items-center justify-between gap-2">
              <p className="text-small text-text-secondary">{t('sso.suggestProof')}</p>
              <Button size="sm" variant="ghost" onClick={() => setSuggested(true)} data-testid="sso-show-record">
                {t('sso.showRecord')}
              </Button>
            </div>
          ) : waiting.length > 0 ? (
            <div className="flex flex-col gap-3 rounded-md border border-border p-3" data-testid="sso-proof">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <p className="text-body-medium text-text">{t(before ? 'sso.proveHint' : 'sso.addRecord', { count: waiting.length })}</p>
                <Button
                  size="sm"
                  onClick={() =>
                    void change({ tool: 'auth.sso.check', input: { id: c.id }, refresh: READS, undoable: false, done: (r) => (r.domains.every((d) => d.proven) ? t('sso.found', { host }) : t('sso.notFound')) })
                  }
                  data-testid="sso-check"
                >
                  <Icon icon={RefreshCw} size="sm" />
                  {t('sso.checkNow')}
                </Button>
              </div>
              {waiting.map((d) => (
                <DnsRecords key={d.domain} zone={d.zone} records={[d.record]} testId="sso-dns" />
              ))}
            </div>
          ) : null}
          <label className="flex items-start gap-3 text-body text-text">
            <Switch
              checked={c.enforced}
              aria-label={t('sso.require')}
              data-testid="sso-enforce"
              onCheckedChange={(enforced) => void change({ tool: 'auth.sso.enforce', input: { id: c.id, enforced }, refresh: READS, done: () => (enforced ? t('sso.required', { host }) : t('sso.optional', { host })) })}
            />
            <span className="flex flex-col gap-0.5">
              {t('sso.require')}
              {c.enforced && waiting.length > 0 && !before ? <span className="text-small text-text-muted">{t('sso.requireWaits')}</span> : null}
            </span>
          </label>
        </div>
      </Card>
      <FormDialog
        open={ending}
        onClose={() => setEnding(false)}
        testId="sso-disconnect-dialog"
        tone="danger"
        title={t('sso.disconnectTitle', { host })}
        description={disconnectWords(working)}
        submit={t('sso.disconnect')}
        onSubmit={async () => {
          await change({ tool: 'auth.sso.disconnect', input: { id: c.id }, refresh: READS, apply: () => noteDisconnected({ host, domains: working }), done: () => t('sso.disconnected', { host }) });
          return null;
        }}
      >
        {() => null}
      </FormDialog>
    </li>
  );
}

function ConnectDialog({ brands, onClose }: { brands: BrandRef[]; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const [brandId, setBrandId] = useState(brands.find((b) => b.isDefault)?.id ?? brands[0]?.id ?? '');
  const [issuer, setIssuer] = useState('');
  const [clientId, setClientId] = useState('');
  const [clientSecret, setClientSecret] = useState('');
  const [domains, setDomains] = useState('');
  return (
    <FormDialog
      open
      onClose={onClose}
      testId="sso-connect"
      title={t('sso.connect')}
      description={t('sso.connectDescription')}
      submit={t('sso.connectSubmit')}
      disabled={!issuer.trim() || !clientId.trim() || !clientSecret}
      fields={['brandId', 'issuer', 'clientId', 'clientSecret', 'emailDomains']}
      onSubmit={async () => {
        try {
          await api.change('auth.sso.connect', { brandId, issuer: issuer.trim(), clientId: clientId.trim(), clientSecret, emailDomains: domainsOf(domains) });
          api.cache.invalidate(...READS);
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <>
          {brands.length > 1 ? (
            <FieldRow label={t('sso.brand')} htmlFor="sso-brand" error={error?.fieldMessage('brandId') ?? null}>
              <Select value={brandId} onValueChange={setBrandId}>
                <SelectTrigger id="sso-brand">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {brands.map((b) => (
                    <SelectItem key={b.id} value={b.id}>
                      {b.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FieldRow>
          ) : error?.fieldMessage('brandId') ? (
            <p className="text-small text-danger">{error.fieldMessage('brandId')}</p>
          ) : null}
          <FieldRow label={t('sso.issuer')} htmlFor="sso-issuer" error={error?.fieldMessage('issuer') ?? null}>
            <Input id="sso-issuer" type="url" inputMode="url" autoFocus placeholder={t('sso.issuerPlaceholder')} value={issuer} onChange={(e) => setIssuer(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('sso.clientId')} htmlFor="sso-client" error={error?.fieldMessage('clientId') ?? null}>
            <Input id="sso-client" autoComplete="off" value={clientId} onChange={(e) => setClientId(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('sso.clientSecret')} htmlFor="sso-secret" error={error?.fieldMessage('clientSecret') ?? null}>
            <Input id="sso-secret" type="password" autoComplete="new-password" value={clientSecret} onChange={(e) => setClientSecret(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('sso.domains')} htmlFor="sso-domains" error={error?.fieldMessage('emailDomains') ?? null}>
            <Input id="sso-domains" placeholder={t('sso.domainsPlaceholder')} value={domains} onChange={(e) => setDomains(e.target.value)} />
          </FieldRow>
        </>
      )}
    </FormDialog>
  );
}
