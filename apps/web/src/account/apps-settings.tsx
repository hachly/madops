// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, EmptyState, Icon, Input, Label, Notice, Sheet, SheetContent, Textarea } from '@mados/ui';
import { Blocks, Search, ShieldAlert, Star, Store } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { SettingsCard, SettingsSection } from '../settings/section.tsx';
import { PersonName } from '../shared/people.tsx';
import { Unparked } from '../shell/parked.tsx';
import { useToast } from '../shell/toasts.tsx';
import { errorOf, Loaded } from './parts.tsx';

const READS = ['apps.list', 'marketplace.apps.list'] as const;

function scopeWords(scope: string): string {
  const [module = '', action = ''] = scope.split('.');
  return `${module.replace(/-/g, ' ')}: ${action.replace(/-/g, ' ')}`;
}

export function AppsSection() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const apps = useToolQuery('apps.list', {});
  return (
    <SettingsSection width="form" data-testid="settings-apps">
      <SectionHeader title={t('settings.section.apps')} />
      <Loaded query={apps} rows={3}>
        {(data) =>
          data.apps.length === 0 ? (
            <SettingsCard>
              <EmptyState icon={Blocks} title={t('apps.empty')} />
            </SettingsCard>
          ) : (
            <ul className="flex flex-col gap-6" data-testid="apps-installed">
              {data.apps.map((a) => (
                <li key={a.id} data-app={a.name}>
                  <SettingsCard
                    title={
                      <span className="inline-flex flex-wrap items-center gap-2">
                        <Icon icon={Blocks} size="sm" className="text-text-muted" />
                        {a.name}
                        <Badge>{t(`apps.kind.${a.kind}` as MessageKey)}</Badge>
                        {a.status === 'needs-approval' ? <Badge tone="warning">{t('apps.needsApproval')}</Badge> : null}
                      </span>
                    }
                    aside={
                      <div className="flex flex-wrap justify-end gap-1">
                        {a.status === 'needs-approval' ? (
                          <Button size="sm" variant="primary" onClick={() => void change({ tool: 'apps.scopes.approve', input: { id: a.id }, refresh: READS, manage: false, done: () => t('apps.approved', { name: a.name }) })} data-testid={`app-approve-${a.name}`}>
                            {t('apps.approve')}
                          </Button>
                        ) : null}
                        <Button size="sm" variant="ghost" onClick={() => void change({ tool: 'apps.uninstall', input: { id: a.id }, refresh: READS, manage: false, done: () => t('apps.uninstalled', { name: a.name }) })} data-testid={`app-uninstall-${a.name}`}>
                          {t('apps.uninstall')}
                        </Button>
                      </div>
                    }
                  >
                    <div className="flex flex-col gap-3 px-6 py-4">
                      <p className="text-small text-text-muted">
                        {t('apps.installedBy')} <PersonName userId={a.installedBy} />
                      </p>
                      <ul className="flex flex-wrap gap-1">
                        {a.scopes.map((s) => (
                          <li key={s}>
                            <Badge tone={s.startsWith('sensitive.') ? 'warning' : 'neutral'}>{scopeWords(s)}</Badge>
                          </li>
                        ))}
                      </ul>
                    </div>
                  </SettingsCard>
                </li>
              ))}
            </ul>
          )
        }
      </Loaded>
    </SettingsSection>
  );
}

export function MarketplaceSection() {
  return (
    <Unparked module="marketplace">
      <Marketplace />
    </Unparked>
  );
}

function Marketplace() {
  const { t, format } = useApp();
  const [typed, setTyped] = useState('');
  const [query, setQuery] = useState('');
  const [open, setOpen] = useState<string | null>(null);
  const apps = useToolQuery('marketplace.apps.list', query ? { query } : {});
  return (
    <SettingsSection data-testid="settings-marketplace">
      <SectionHeader title={t('settings.section.marketplace')} />
      <form
        role="search"
        className="relative w-full sm:w-80"
        onSubmit={(e) => {
          e.preventDefault();
          setQuery(typed.trim());
        }}
      >
        <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
        <Input type="search" className="ps-8" aria-label={t('market.search')} placeholder={t('market.search')} value={typed} onChange={(e) => setTyped(e.target.value)} data-testid="market-search" />
      </form>
      <Loaded query={apps} rows={4}>
        {(data) =>
          data.apps.length === 0 ? (
            <SettingsCard>
              <EmptyState icon={Store} title={query ? t('market.noMatch') : t('market.empty')} />
            </SettingsCard>
          ) : (
            <ul className="grid grid-cols-1 gap-6 md:grid-cols-2 xl:grid-cols-3 2xl:grid-cols-4" data-testid="market-apps">
              {data.apps.map((a) => (
                <li key={a.developerAppId}>
                  <button type="button" onClick={() => setOpen(a.developerAppId)} className="flex h-full w-full flex-col gap-2 rounded-lg border border-border bg-surface p-6 text-start shadow-card hover:bg-surface-hover" data-market-app={a.name}>
                    <span className="flex flex-wrap items-center gap-2 text-body-medium text-text">
                      {a.name}
                      {a.installed ? <Badge tone="success">{t('market.installed')}</Badge> : null}
                      {a.blocked ? <Badge tone="danger">{t('market.blocked')}</Badge> : null}
                    </span>
                    {a.tagline ? <span className="text-small text-text-secondary">{a.tagline}</span> : null}
                    <span className="mt-auto flex items-center gap-2 text-small text-text-muted">
                      <Icon icon={Star} size="xs" />
                      {a.rating.average === null ? t('market.noReviews') : t('market.rating', { stars: format.number(Math.round(a.rating.average * 10) / 10), count: format.number(a.rating.count) })}
                      <span>·</span>
                      {a.price.kind === 'free' ? t('market.free') : t('market.price', { amount: format.micros(a.price.amount.amountMicros, a.price.amount.currency), interval: t(`market.per.${a.price.interval}` as MessageKey) })}
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          )
        }
      </Loaded>
      <AppPage id={open} onClose={() => setOpen(null)} />
    </SettingsSection>
  );
}

function AppPage({ id, onClose }: { id: string | null; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const page = useToolQuery('marketplace.apps.list', id ? { developerAppId: id } : null);
  const app = page.data?.apps[0] ?? null;
  const [screen, setScreen] = useState<{ scope: string; title: string; sensitive: boolean }[] | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [stars, setStars] = useState(5);
  const [review, setReview] = useState('');

  const run = async (fn: (developerAppId: string) => Promise<void>) => {
    if (id === null) return;
    setBusy(true);
    setError(null);
    try {
      await fn(id);
    } catch (caught) {
      setError(errorOf(caught));
    }
    setBusy(false);
  };
  const preview = () => run(async (developerAppId) => setScreen((await api.call('apps.install', { developerAppId, preview: true })).screen));
  const install = () =>
    run(async (developerAppId) => {
      await api.change('apps.install', { developerAppId });
      api.cache.invalidate(...READS);
      setScreen(null);
      toast({ message: t('market.installedToast', { name: app?.name ?? '' }) });
    });
  const block = (blocked: boolean) =>
    run(async (developerAppId) => {
      await api.change('marketplace.apps.block', { developerAppId, blocked });
      api.cache.invalidate(...READS);
      toast({ message: blocked ? t('market.blockedToast', { name: app?.name ?? '' }) : t('market.unblockedToast', { name: app?.name ?? '' }) });
    });
  const sendReview = () =>
    run(async (developerAppId) => {
      await api.change('marketplace.reviews.create', { developerAppId, stars, text: review.trim() });
      api.cache.invalidate(...READS);
      setReview('');
      toast({ message: t('market.reviewed') });
    });

  return (
    <Sheet
      open={id !== null}
      onOpenChange={(next) => {
        if (!next) {
          setScreen(null);
          setError(null);
          onClose();
        }
      }}
    >
      <SheetContent title={app?.name ?? t('settings.section.marketplace')} closeLabel={t('shell.close')} className="w-full overflow-y-auto sm:w-120" data-testid="market-app">
        <Loaded query={page} rows={5}>
          {() =>
            app === null ? null : (
              <div className="flex flex-col gap-4">
                {app.tagline ? <p className="text-body text-text-secondary">{app.tagline}</p> : null}
                {app.notice ? <Notice tone="warning" title={app.notice} /> : null}
                {error ? <Notice tone="danger" title={t('account.refused')} description={error.message} data-testid="market-refused" /> : null}
                {screen ? (
                  <div className="flex flex-col gap-2 rounded-md border border-border p-3" data-testid="install-screen">
                    <p className="text-body-medium text-text">{t('market.screenTitle', { name: app.name })}</p>
                    <ul className="flex flex-col gap-1">
                      {screen.map((s) => (
                        <li key={s.scope} className="flex items-start gap-2 text-body" data-sensitive={s.sensitive}>
                          {s.sensitive ? <Icon icon={ShieldAlert} size="sm" className="mt-0.5 text-warning" /> : <span className="mt-2 size-1.5 shrink-0 rounded-full bg-text-muted" />}
                          <span className={s.sensitive ? 'text-text' : 'text-text-secondary'}>
                            {s.title}
                            {s.sensitive ? <span className="block text-small text-warning">{t('market.sensitive')}</span> : null}
                          </span>
                        </li>
                      ))}
                    </ul>
                    <div className="flex gap-2 pt-1">
                      <Button variant="primary" disabled={busy} onClick={() => void install()} data-testid="install-confirm">
                        {t('market.installNow')}
                      </Button>
                      <Button variant="ghost" onClick={() => setScreen(null)}>
                        {t('records.cancel')}
                      </Button>
                    </div>
                  </div>
                ) : (
                  <div className="flex flex-wrap gap-2">
                    {app.installed ? (
                      <Badge tone="success">{t('market.installed')}</Badge>
                    ) : (
                      <Button variant="primary" disabled={busy || app.blocked} onClick={() => void preview()} data-testid="market-install">
                        {t('market.install')}
                      </Button>
                    )}
                    {api.accountScope ? (
                      <Button variant="ghost" disabled={busy} onClick={() => void block(!app.blocked)} data-testid="market-block">
                        {app.blocked ? t('market.unblock') : t('market.block')}
                      </Button>
                    ) : null}
                  </div>
                )}
                <p className="whitespace-pre-line text-body text-text">{app.description}</p>
                <div className="flex flex-col gap-1">
                  <p className="text-small-medium text-text-secondary">{t('market.asksFor')}</p>
                  <ul className="flex flex-wrap gap-1">
                    {app.scopes.map((s) => (
                      <li key={s.scope}>
                        <Badge tone={s.sensitive ? 'warning' : 'neutral'}>{scopeWords(s.scope)}</Badge>
                      </li>
                    ))}
                  </ul>
                </div>
                {app.supportContact.email || app.supportContact.url ? (
                  <p className="text-small text-text-muted">{t('market.support', { contact: [app.supportContact.email, app.supportContact.url].filter(Boolean).join(' · ') })}</p>
                ) : null}
                <div className="flex flex-col gap-2">
                  <p className="text-small-medium text-text-secondary">{t('market.reviews')}</p>
                  {app.reviews.length === 0 ? <p className="text-body text-text-muted">{t('market.noReviews')}</p> : null}
                  {app.reviews.map((r, i) => (
                    <div key={`${r.at}-${i}`} className="flex flex-col gap-0.5 border-t border-border pt-2">
                      <span className="text-small text-text-muted">{t('market.stars', { stars: String(r.stars), date: format.date(new Date(r.at)) })}</span>
                      <span className="text-body text-text">{r.text}</span>
                    </div>
                  ))}
                  {app.installed ? (
                    <form
                      className="flex flex-col gap-2 border-t border-border pt-2"
                      onSubmit={(e) => {
                        e.preventDefault();
                        void sendReview();
                      }}
                    >
                      <Label htmlFor="market-review">{t('market.yourReview')}</Label>
                      <div className="flex gap-1" role="radiogroup" aria-label={t('market.yourStars')}>
                        {[1, 2, 3, 4, 5].map((n) => (
                          <button key={n} type="button" role="radio" aria-checked={stars === n} aria-label={t('market.starsN', { n: String(n) })} onClick={() => setStars(n)} className="rounded-sm p-0.5">
                            <Icon icon={Star} size="sm" className={n <= stars ? 'text-warning' : 'text-text-muted'} />
                          </button>
                        ))}
                      </div>
                      <Textarea id="market-review" value={review} onChange={(e) => setReview(e.target.value)} rows={3} />
                      <Button size="sm" className="self-start" disabled={busy} type="submit" data-testid="market-review-send">
                        {t('market.sendReview')}
                      </Button>
                    </form>
                  ) : null}
                </div>
              </div>
            )
          }
        </Loaded>
      </SheetContent>
    </Sheet>
  );
}
