// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, EmptyState, FieldRow, Icon, Input, Mono, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { Code2, Plus } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ReadOnlyNotice, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { SettingsCard, SettingsSection } from '../settings/section.tsx';
import { useToast } from '../shell/toasts.tsx';
import { AppApproval } from './install-app.tsx';
import { errorOf, FormDialog, Loaded, SecretOnce } from './parts.tsx';
import { ScopePicker } from './scope-picker.tsx';

interface DeveloperApp {
  id: string;
  clientId: string;
  name: string;
  redirectUris: string[];
  scopes: string[];
  webhookUrl: string | null;
  uninstallUrl: string | null;
  installsOn: 'sub-account' | 'account' | 'both';
  subAccountId: string | null;
}

const READS = ['developer-apps.list', 'marketplace.apps.list'] as const;
const LISTING_TONE = { private: 'neutral', 'in-review': 'warning', rejected: 'danger', listed: 'success', unlisted: 'neutral' } as const;
const INSTALLS_ON = ['both', 'sub-account', 'account'] as const;

const linesOf = (text: string) => [...new Set(text.split(/[\s,]+/).map((l) => l.trim()).filter((l) => l !== ''))];

type Shown = { kind: 'secret' | 'link' | 'token'; app: string; value: string };

export function DeveloperAppsSection() {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const apps = useToolQuery('developer-apps.list', {});
  const listings = useToolQuery('marketplace.apps.list', { mine: true });
  const [editing, setEditing] = useState<DeveloperApp | 'new' | null>(null);
  const [submitting, setSubmitting] = useState<DeveloperApp | null>(null);
  const [installing, setInstalling] = useState<DeveloperApp | null>(null);
  const [shown, setShown] = useState<Shown | null>(null);
  const { change } = useSettingsChange();
  const installs = useToolQuery('apps.list', {});
  const installedHere = (id: string) => installs.data?.apps.some((i) => i.developerAppId === id && (!api.accountScope || i.subAccountIds === null)) === true;
  const listingOf = (id: string) => listings.data?.apps.find((l) => l.developerAppId === id)?.listing ?? null;
  const rotate = async (app: DeveloperApp) => {
    try {
      const { data } = await api.change('developer-apps.secret.rotate', { id: app.id });
      setShown({ kind: 'secret', app: app.name, value: data.clientSecret });
      toast({ message: t('devApps.rotated', { name: app.name }) });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
  return (
    <SettingsSection width="form" data-testid="settings-developer-apps">
      <SectionHeader
        title={t('settings.section.developer-apps')}
        actions={
          <Button variant="primary" onClick={() => setEditing('new')} data-testid="dev-app-create-open">
            <Icon icon={Plus} size="sm" />
            {t('devApps.create')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      {shown ? (
        <SecretOnce
          title={t(`devApps.${shown.kind}Title`, { name: shown.app })}
          value={shown.value}
          testId={`dev-app-${shown.kind}`}
        />
      ) : null}
      <Loaded query={apps} rows={3}>
        {(data) =>
          data.apps.length === 0 ? (
            <SettingsCard>
              <EmptyState icon={Code2} title={t('devApps.empty')} />
            </SettingsCard>
          ) : (
            <ul className="flex flex-col gap-6" data-testid="dev-apps">
              {data.apps.map((a) => {
                const listing = listingOf(a.id);
                const state = listing === null ? 'private' : listing.pendingState === 'rejected' && listing.status !== 'listed' ? 'rejected' : listing.status;
                return (
                  <li key={a.id} data-testid="dev-app" data-app={a.name} data-listing={state}>
                    <SettingsCard
                      title={
                        <span className="inline-flex flex-wrap items-center gap-2">
                          {a.name}
                          <Badge tone={LISTING_TONE[state]}>{t(`devApps.listing.${state}` as MessageKey)}</Badge>
                          {state !== 'in-review' && listing?.pendingState === 'in-review' && !listing.withdrawn ? <Badge tone={LISTING_TONE['in-review']}>{t('devApps.listing.in-review')}</Badge> : null}
                          {installedHere(a.id) ? <Badge tone="success">{t('market.installed')}</Badge> : null}
                        </span>
                      }
                      aside={
                        <>
                          {installedHere(a.id) ? null : (
                            <Button size="sm" variant="ghost" onClick={() => setInstalling(a)} data-testid="dev-app-install-open">
                              {t('devApps.installHere')}
                            </Button>
                          )}
                          <Button size="sm" variant="ghost" onClick={() => setEditing(a)} data-testid="dev-app-edit">
                            {t('devApps.edit')}
                          </Button>
                          <Button
                            size="sm"
                            variant="ghost"
                            onClick={() => void change({ tool: 'developer-apps.delete', input: { id: a.id }, refresh: READS, done: () => t('devApps.deleted', { name: a.name }) })}
                            data-testid="dev-app-delete"
                          >
                            {t('devApps.delete')}
                          </Button>
                        </>
                      }
                      footer={
                        <>
                          <Button variant="ghost" onClick={() => void rotate(a)} data-testid="dev-app-rotate">
                            {t('devApps.rotate')}
                          </Button>
                          <Button variant="secondary" onClick={() => setSubmitting(a)} data-testid="dev-app-submit-open">
                            {listing === null ? t('devApps.submit') : t('devApps.submitAgain')}
                          </Button>
                        </>
                      }
                    >
                      <dl className="flex flex-col gap-3 px-6 py-4 text-body">
                        <Detail label={t('devApps.clientId')}>
                          <Mono className="break-all text-text" data-testid="dev-app-client-id">
                            {a.clientId}
                          </Mono>
                        </Detail>
                        <Detail label={t('devApps.redirects')}>
                          {a.redirectUris.map((u) => (
                            <Mono key={u} className="break-all text-text">
                              {u}
                            </Mono>
                          ))}
                        </Detail>
                        <Detail label={t('devApps.scopes')}>
                          <ul className="flex flex-wrap gap-1">
                            {a.scopes.map((s) => (
                              <li key={s}>
                                <Badge>{s}</Badge>
                              </li>
                            ))}
                          </ul>
                        </Detail>
                        {a.webhookUrl ? (
                          <Detail label={t('devApps.webhook')}>
                            <Mono className="break-all text-text">{a.webhookUrl}</Mono>
                          </Detail>
                        ) : null}
                        <Detail label={t('devApps.installsOn')}>
                          <span className="text-text">{t(`devApps.installsOn.${a.installsOn}` as MessageKey)}</span>
                        </Detail>
                      </dl>
                      {listing?.reviewNote ? <p className="px-6 pb-4 text-small text-text-secondary">{t('devApps.reviewNote', { note: listing.reviewNote })}</p> : null}
                    </SettingsCard>
                  </li>
                );
              })}
            </ul>
          )
        }
      </Loaded>
      {editing !== null ? (
        <AppDialog
          app={editing === 'new' ? null : editing}
          onClose={() => setEditing(null)}
          onCreated={(name, secret) => {
            setShown({ kind: 'secret', app: name, value: secret });
            setEditing(null);
          }}
        />
      ) : null}
      {submitting !== null ? (
        <SubmitDialog
          app={submitting}
          onClose={() => setSubmitting(null)}
          onLink={(token) => {
            setShown({ kind: 'link', app: submitting.name, value: `${window.location.origin}/install/${submitting.id}/${token}` });
            setSubmitting(null);
          }}
        />
      ) : null}
      {installing !== null ? (
        <Dialog open onOpenChange={(next) => (next ? null : setInstalling(null))}>
          <DialogContent title={t('devApps.installTitle', { name: installing.name })} closeLabel={t('shell.close')} data-testid="dev-app-install">
            <AppApproval
              developerAppId={installing.id}
              onInstalled={(made) => {
                if (made.credential) setShown({ kind: 'token', app: installing.name, value: made.credential.token });
                toast({ message: t('market.installedToast', { name: installing.name }) });
                setInstalling(null);
              }}
              onCancel={() => setInstalling(null)}
            />
          </DialogContent>
        </Dialog>
      ) : null}
    </SettingsSection>
  );
}

function Detail({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col gap-0.5">
      <dt className="text-small-medium text-text-secondary">{label}</dt>
      <dd className="flex min-w-0 flex-col gap-0.5">{children}</dd>
    </div>
  );
}

function AppDialog({ app, onClose, onCreated }: { app: DeveloperApp | null; onClose: () => void; onCreated: (name: string, secret: string) => void }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [name, setName] = useState(app?.name ?? '');
  const [redirects, setRedirects] = useState(app?.redirectUris.join('\n') ?? '');
  const [scopes, setScopes] = useState<string[]>(app?.scopes ?? []);
  const [webhookUrl, setWebhookUrl] = useState(app?.webhookUrl ?? '');
  const [uninstallUrl, setUninstallUrl] = useState('');
  const [installsOn, setInstallsOn] = useState<(typeof INSTALLS_ON)[number]>('both');
  return (
    <FormDialog
      open
      onClose={onClose}
      testId="dev-app-dialog"
      title={app ? t('devApps.editTitle', { name: app.name }) : t('devApps.create')}
      submit={app ? t('wallet.save') : t('devApps.createSubmit')}
      disabled={!name.trim() || linesOf(redirects).length === 0 || scopes.length === 0}
      fields={['name', 'redirectUris', 'scopes', 'webhookUrl', 'uninstallUrl']}
      onSubmit={async () => {
        const common = { name: name.trim(), redirectUris: linesOf(redirects), scopes };
        try {
          if (app) {
            await api.change('developer-apps.update', { id: app.id, ...common, webhookUrl: webhookUrl.trim() || null });
            toast({ message: t('devApps.saved', { name: common.name }) });
          } else {
            const { data } = await api.change('developer-apps.create', {
              ...common,
              installsOn,
              ...(webhookUrl.trim() ? { webhookUrl: webhookUrl.trim() } : {}),
              ...(uninstallUrl.trim() ? { uninstallUrl: uninstallUrl.trim() } : {}),
            });
            onCreated(common.name, data.clientSecret);
          }
          api.cache.invalidate(...READS);
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <>
          <FieldRow label={t('devApps.name')} htmlFor="dev-name" error={error?.fieldMessage('name') ?? null}>
            <Input id="dev-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('devApps.redirects')} htmlFor="dev-redirects" error={error?.fieldMessage('redirectUris') ?? null}>
            <Textarea id="dev-redirects" rows={2} placeholder={t('devApps.redirectsPlaceholder')} value={redirects} onChange={(e) => setRedirects(e.target.value)} />
          </FieldRow>
          <ScopePicker label={t('devApps.scopes')} value={scopes} onChange={setScopes} error={error?.fieldMessage('scopes') ?? null} testId="dev-app-scopes" />
          <FieldRow label={t('devApps.webhook')} htmlFor="dev-webhook" error={error?.fieldMessage('webhookUrl') ?? null}>
            <Input id="dev-webhook" type="url" inputMode="url" placeholder={t('devApps.optional')} value={webhookUrl} onChange={(e) => setWebhookUrl(e.target.value)} />
          </FieldRow>
          {app ? null : (
            <>
              <FieldRow label={t('devApps.uninstall')} htmlFor="dev-uninstall" error={error?.fieldMessage('uninstallUrl') ?? null}>
                <Input id="dev-uninstall" type="url" inputMode="url" placeholder={t('devApps.optional')} value={uninstallUrl} onChange={(e) => setUninstallUrl(e.target.value)} />
              </FieldRow>
              <FieldRow label={t('devApps.installsOn')} htmlFor="dev-installs-on">
                <Select value={installsOn} onValueChange={(v) => setInstallsOn(v as (typeof INSTALLS_ON)[number])}>
                  <SelectTrigger id="dev-installs-on">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {INSTALLS_ON.map((o) => (
                      <SelectItem key={o} value={o}>
                        {t(`devApps.installsOn.${o}` as MessageKey)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
            </>
          )}
        </>
      )}
    </FormDialog>
  );
}

function SubmitDialog({ app, onClose, onLink }: { app: DeveloperApp; onClose: () => void; onLink: (token: string) => void }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [tagline, setTagline] = useState('');
  const [description, setDescription] = useState('');
  const [email, setEmail] = useState('');
  const [url, setUrl] = useState('');
  return (
    <FormDialog
      open
      onClose={onClose}
      testId="dev-app-submit"
      title={t('devApps.submitTitle', { name: app.name })}
      submit={t('devApps.submitSubmit')}
      disabled={!description.trim() || (!email.trim() && !url.trim())}
      fields={['tagline', 'description', 'supportContact']}
      onSubmit={async () => {
        try {
          const { data } = await api.change('marketplace.listings.submit', {
            developerAppId: app.id,
            description: description.trim(),
            ...(tagline.trim() ? { tagline: tagline.trim() } : {}),
            supportContact: { ...(email.trim() ? { email: email.trim() } : {}), ...(url.trim() ? { url: url.trim() } : {}) },
          });
          api.cache.invalidate(...READS);
          toast({ message: t('devApps.submitted', { name: app.name }) });
          if (data.privateLinkToken) onLink(data.privateLinkToken);
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <>
          <FieldRow label={t('devApps.tagline')} htmlFor="dev-tagline" error={error?.fieldMessage('tagline') ?? null}>
            <Input id="dev-tagline" value={tagline} onChange={(e) => setTagline(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('devApps.what')} htmlFor="dev-description" error={error?.fieldMessage('description') ?? null}>
            <Textarea id="dev-description" rows={4} value={description} onChange={(e) => setDescription(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('devApps.supportEmail')} htmlFor="dev-support-email" error={error?.fieldMessage('supportContact') ?? null}>
            <Input id="dev-support-email" type="email" value={email} onChange={(e) => setEmail(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('devApps.supportUrl')} htmlFor="dev-support-url" error={error?.fieldMessage('supportContact.url') ?? null}>
            <Input id="dev-support-url" type="url" inputMode="url" value={url} onChange={(e) => setUrl(e.target.value)} />
          </FieldRow>
        </>
      )}
    </FormDialog>
  );
}
