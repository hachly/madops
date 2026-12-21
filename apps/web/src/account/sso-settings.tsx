// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, EmptyState, FieldRow, Icon, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch } from '@mados/ui';
import { KeyRound, Plus } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { ReadOnlyNotice, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { errorOf, FormDialog, Loaded } from './parts.tsx';

interface BrandRef {
  id: string;
  name: string;
  isDefault: boolean;
}

const READS = ['auth.sso.list'] as const;

function hostOf(issuer: string): string {
  try {
    return new URL(issuer).host;
  } catch {
    return issuer;
  }
}

const domainsOf = (text: string) => [...new Set(text.split(/[\s,;]+/).map((d) => d.trim().replace(/^@/, '')).filter((d) => d !== ''))];

export function SsoSection() {
  const { t } = useApp();
  const { change } = useSettingsChange();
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
                <li key={c.id} data-testid="sso-connection" data-issuer={hostOf(c.issuer)} data-enforced={c.enforced}>
                  <Card
                    title={
                      <span className="inline-flex flex-wrap items-center gap-2">
                        {hostOf(c.issuer)}
                        {brandList.length > 1 ? <Badge>{brandName(c.brandId)}</Badge> : null}
                      </span>
                    }
                  >
                    <div className="flex flex-col gap-3 px-3 py-3">
                      <div className="flex flex-col gap-1">
                        <p className="text-small-medium text-text-secondary">{t('sso.domains')}</p>
                        <ul className="flex flex-wrap gap-1">
                          {c.emailDomains.map((d) => (
                            <li key={d}>
                              <Badge className="font-mono">{d}</Badge>
                            </li>
                          ))}
                        </ul>
                      </div>
                      <label className="flex items-start gap-3 text-body text-text">
                        <Switch
                          checked={c.enforced}
                          aria-label={t('sso.require')}
                          data-testid="sso-enforce"
                          onCheckedChange={(enforced) =>
                            void change({ tool: 'auth.sso.enforce', input: { id: c.id, enforced }, refresh: READS, done: () => (enforced ? t('sso.required', { host: hostOf(c.issuer) }) : t('sso.optional', { host: hostOf(c.issuer) })) })
                          }
                        />
                        <span>{t('sso.require')}</span>
                      </label>
                    </div>
                  </Card>
                </li>
              ))}
            </ul>
          )
        }
      </Loaded>
      {connecting ? <ConnectDialog brands={brandList} onClose={() => setConnecting(false)} /> : null}
    </div>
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
