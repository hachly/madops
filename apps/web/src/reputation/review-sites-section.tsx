// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Checkbox, Dialog, DialogContent, Icon, Input, Label, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { ExternalLink, Plus, Star } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { CopyLine, StatusBadge } from '../marketing/common.tsx';
import { ReadState } from '../money/common.tsx';
import { ReadOnlyNotice, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { usePeople } from '../shared/people.tsx';
import { approvalOf, signInFromAddress } from '../shared/sign-in-window.ts';
import { BusyIcon, SignInWaiting, useSignInWait } from '../shared/sign-in-wait.tsx';
import { googleFeatureOf, useGoogleDisclosure } from '../shared/google-disclosure.tsx';
import { SOURCE_READS, type Channel, type RequestSettings, type ReviewSource } from './types.ts';

const READS = [...SOURCE_READS];
const MAX_LOCATIONS = 25;
type Connected = ToolOutput<'review-sources.connect'>;
interface Choice {
  pending: string;
  choices: Connected['choices'];
  leftOut: Connected['leftOut'];
}

export function ReviewSitesSection() {
  const { t, format } = useApp();
  const list = useToolQuery('review-sources.list', {});
  const [connecting, setConnecting] = useState<string | null>(null);
  const [leaving, setLeaving] = useState<ReviewSource | null>(null);
  return (
    <div className="flex flex-col gap-4" data-testid="review-sites">
      <SectionHeader title={t('settings.section.review-sites')} />
      <div className="flex flex-wrap gap-2">
        <Button variant="primary" onClick={() => setConnecting('')} data-testid="connect-review-site">
          <Icon icon={Plus} size="sm" />
          {t('reputation.sites.connect')}
        </Button>
      </div>
      <ReadOnlyNotice />
      <ReadState query={list} empty={(d) => d.sources.length === 0} icon={Star} emptyTitle={t('reputation.sites.empty')} testId="review-sources">
        {(d) => (
          <Card>
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>{t('reputation.site')}</TableHead>
                  <TableHead>{t('marketing.col.status')}</TableHead>
                  <TableHead>{t('reputation.sites.share')}</TableHead>
                  <TableHead>{t('reputation.sites.synced')}</TableHead>
                  <TableHead className="w-40">
                    <span className="sr-only">{t('marketing.actions')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {d.sources.map((s) => (
                  <TableRow key={s.id} data-testid={`review-source-${s.site}`}>
                    <TableCell>
                      {s.siteLabel} <span className="text-text-muted">· {s.name}</span>
                    </TableCell>
                    <TableCell>
                      <StatusBadge status={s.status} />
                      {s.statusReason ? <p className="pt-1 text-small whitespace-normal text-text-muted">{s.statusReason}</p> : null}
                    </TableCell>
                    <TableCell>{s.status === 'connected' ? <Mono>{String(s.share)}</Mono> : '—'}</TableCell>
                    <TableCell>{s.syncedAt ? format.dateTime(new Date(s.syncedAt)) : '—'}</TableCell>
                    <TableCell className="text-end">
                      {s.status !== 'connected' ? (
                        <Button size="sm" onClick={() => setConnecting(s.site)}>
                          {t('marketing.accounts.reconnect')}
                        </Button>
                      ) : null}
                      {s.status !== 'disconnected' ? (
                        <Button size="sm" variant="ghost" onClick={() => setLeaving(s)}>
                          {t('marketing.accounts.disconnect')}
                        </Button>
                      ) : null}
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </Card>
        )}
      </ReadState>
      <RequestSettingsCard sources={list.data?.sources.filter((s) => s.status === 'connected') ?? []} />
      <ReviewPageCard />
      <ConnectSiteDialog site={connecting} onClose={() => setConnecting(null)} />
      <DisconnectDialog source={leaving} onClose={() => setLeaving(null)} />
    </div>
  );
}

export function DisconnectDialog({ source, onClose }: { source: ReviewSource | null; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const [leaving, setLeaving] = useState(false);
  const disconnect = async () => {
    const s = source;
    if (!s) return;
    setLeaving(true);
    const left = await change({
      tool: 'review-sources.disconnect',
      input: { id: s.id },
      manage: true,
      done: () => t('marketing.accounts.disconnected', { name: s.siteLabel }),
      apply: () => api.cache.update<{ sources: ReviewSource[] }>('review-sources.list', (d) => ({ ...d, sources: d.sources.map((x) => (x.id === s.id ? { ...x, status: 'disconnected' } : x)) })),
      refresh: [...READS, 'review-sources.sites'],
    });
    setLeaving(false);
    if (left.ok) onClose();
  };
  return (
    <Dialog open={source !== null} onOpenChange={(o) => (o || leaving ? null : onClose())}>
      <DialogContent title={t('marketing.accounts.disconnectTitle', { name: source?.siteLabel ?? '' })} description={t('reputation.sites.disconnectDescription')} closeLabel={t('shell.close')}>
        <div className="flex justify-end gap-2">
          <Button variant="ghost" disabled={leaving} onClick={onClose}>
            {t('records.cancel')}
          </Button>
          <Button
            variant="danger"
            disabled={leaving}
            aria-busy={leaving || undefined}
            onClick={() => void disconnect()}
            data-testid="disconnect-site-confirm"
          >
            <BusyIcon busy={leaving} />
            {t('marketing.accounts.disconnect')}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function ConnectSiteDialog({ site: start, onClose }: { site: string | null; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const sites = useToolQuery('review-sources.sites', {});
  const [site, setSite] = useState('');
  const [link, setLink] = useState<string | null>(null);
  const [code, setCode] = useState('');
  const [error, setError] = useState<string | null>(null);
  const chosen = sites.data?.sites.find((s) => s.name === site);
  useEffect(() => {
    wait.stop();
    if (start !== null) {
      setSite(start);
      setLink(null);
      setCode('');
      setError(null);
      setChoice(null);
      setMissed([]);
    }
  }, [start]);
  const wait = useSignInWait();
  const disclosure = useGoogleDisclosure();
  const [choice, setChoice] = useState<Choice | null>(null);
  const [picked, setPicked] = useState<readonly string[]>([]);
  const [missed, setMissed] = useState<readonly string[]>([]);
  const connectWith = async (input: ToolInput<'review-sources.connect'>) => {
    const live = wait.connect();
    setError(null);
    const result = await change({
      tool: 'review-sources.connect',
      input,
      manage: true,
      done: (r) => (r.pending !== null ? t('reputation.sites.pickLocations') : t('reputation.sites.connected', { count: r.imported })),
      refresh: [...READS, 'reviews.list'],
      onError: (e) => {
        if (live()) setError(e.message);
        return live();
      },
    });
    if (!live()) return;
    wait.rest();
    if (!result.ok) return;
    const answer = result.value;
    if (answer.pending !== null) {
      setChoice({ pending: answer.pending, choices: answer.choices, leftOut: answer.leftOut });
      setPicked(answer.choices.slice(0, MAX_LOCATIONS).map((c) => c.ref));
      return;
    }
    if (answer.notConnected.length > 0) {
      setChoice(null);
      setMissed(answer.notConnected.map((ref) => choice?.choices.find((c) => c.ref === ref)?.name ?? ref));
      return;
    }
    onClose();
  };
  const signIn = async () => {
    setError(null);
    setChoice(null);
    setMissed([]);
    setLink(null);
    setCode('');
    const linkOf = async () => (await api.call('review-sources.connect', { site })).signInUrl;
    if (!chosen?.signIn) {
      const live = wait.open();
      try {
        const url = await linkOf();
        if (!live()) return;
        setLink(url);
      } catch (caught) {
        if (!live()) return;
        setError((caught as Error).message);
      }
      wait.rest();
      return;
    }
    const outcome = await wait.signIn({
      name: 'mados-review-sign-in',
      type: 'social-sign-in',
      ask: async () => {
        const url = await linkOf();
        const approval = url ? approvalOf(url) : null;
        if (!url || !approval) throw new Error(t('marketing.accounts.signInFailed', { reason: '' }));
        return approval;
      },
      onAsked: (approval) => setLink(approval.url),
    });
    if (outcome === null) return;
    if (outcome.kind === 'closed') return;
    if (outcome.kind === 'failed') return setError(outcome.error instanceof Error ? outcome.error.message : String(outcome.error));
    if (outcome.kind === 'refused') return setError(t('marketing.accounts.signInFailed', { reason: outcome.reason ?? '' }));
    await connectWith({ site, code: outcome.code, state: outcome.state });
  };
  const finish = () => connectWith({ site, code: code.trim() });
  const finishFromAddress = () => {
    const returned = signInFromAddress(link, code.trim());
    if (!returned) {
      setError(t('marketing.accounts.returnMismatch'));
      return;
    }
    wait.stop();
    setCode('');
    void connectWith({ site, ...returned });
  };
  return (
    <Dialog open={start !== null} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('reputation.sites.connect')} closeLabel={t('shell.close')} data-testid="connect-site-dialog">
        <div className="flex flex-col gap-3">
          <Label htmlFor="connect-site">{t('reputation.site')}</Label>
          <Select
            value={site}
            disabled={wait.busy}
            onValueChange={(v) => {
              wait.stop();
              setSite(v);
              setLink(null);
              setError(null);
            }}
          >
            <SelectTrigger id="connect-site" data-testid="connect-site">
              <SelectValue placeholder={t('reputation.sites.pick')} />
            </SelectTrigger>
            <SelectContent>
              {(sites.data?.sites ?? []).map((s) => (
                <SelectItem key={s.name} value={s.name} data-testid={`site-${s.name}`}>
                  {s.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Button variant="primary" disabled={!site || wait.busy} aria-busy={wait.phase === 'opening' || undefined} onClick={() => disclosure.ask(googleFeatureOf(site), () => void signIn())} data-testid="connect-site-sign-in">
            <BusyIcon busy={wait.phase === 'opening'} icon={ExternalLink} />
            {chosen ? t('marketing.accounts.signIn', { network: chosen.label }) : t('reputation.sites.pick')}
          </Button>
          {link && chosen?.signIn && !choice ? <SignInWaiting wait={wait} link={link} code={code} onCode={setCode} onFinish={finishFromAddress} finish={t('marketing.accounts.finish')} testId="connect-site" /> : null}
          {choice ? (
            <div className="flex flex-col gap-2 border-t border-border pt-3" data-testid="connect-site-locations">
              <p className="text-body text-text">{t('reputation.sites.pickLocationsHelp', { count: MAX_LOCATIONS })}</p>
              <ul className="flex max-h-64 flex-col gap-1 overflow-y-auto">
                {choice.choices.map((c) => (
                  <li key={c.ref}>
                    <Label className="flex items-center gap-2 text-body">
                      <Checkbox
                        checked={picked.includes(c.ref)}
                        disabled={wait.busy || (!picked.includes(c.ref) && picked.length >= MAX_LOCATIONS)}
                        onCheckedChange={(on) => setPicked(on === true ? [...picked, c.ref] : picked.filter((r) => r !== c.ref))}
                        data-testid="connect-site-location"
                      />
                      {c.name}
                    </Label>
                  </li>
                ))}
              </ul>
              {choice.leftOut.length > 0 ? (
                <div className="flex flex-col gap-1" data-testid="connect-site-left-out">
                  <p className="text-small text-text-muted">{t('reputation.sites.leftOut')}</p>
                  <ul className="flex flex-col gap-1">
                    {choice.leftOut.map((l) => (
                      <li key={l.name} className="text-small text-text-muted">
                        {t('reputation.sites.leftOutItem', { name: l.name, why: l.why })}
                      </li>
                    ))}
                  </ul>
                </div>
              ) : null}
              <Button variant="primary" disabled={picked.length === 0 || wait.busy} aria-busy={wait.busy || undefined} onClick={() => void connectWith({ site, pending: choice.pending, refs: [...picked] })} data-testid="connect-site-locations-finish">
                <BusyIcon busy={wait.busy} />
                {t('reputation.sites.connectLocations', { count: picked.length })}
              </Button>
            </div>
          ) : null}
          {missed.length > 0 ? <Notice tone="warning" title={t('reputation.sites.notConnected', { names: missed.join(', ') })} data-testid="connect-site-not-connected" /> : null}
          {link && !chosen?.signIn ? (
            <form
              className="flex flex-col gap-2 border-t border-border pt-3"
              onSubmit={(e) => {
                e.preventDefault();
                if (code.trim()) void finish();
              }}
            >
              <p className="text-body text-text-muted">
                {t('marketing.accounts.codeHelp')}{' '}
                <a href={link} target="_blank" rel="noreferrer" className="text-text-accent">
                  {t('marketing.accounts.openSignIn')}
                </a>
              </p>
              <Label htmlFor="connect-site-code">{t('marketing.accounts.code')}</Label>
              <div className="flex gap-2">
                <Input id="connect-site-code" value={code} onChange={(e) => setCode(e.target.value)} autoComplete="off" data-testid="connect-site-code" />
                <Button type="submit" disabled={!code.trim() || wait.busy} aria-busy={wait.busy || undefined} data-testid="connect-site-finish">
                  <BusyIcon busy={wait.busy} />
                  {t('marketing.accounts.finish')}
                </Button>
              </div>
            </form>
          ) : null}
          {error ? <Notice tone="danger" title={error} /> : null}
          {disclosure.dialog}
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function RequestSettingsCard({ sources }: { sources: ReviewSource[] }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const { people } = usePeople();
  const settings = useToolQuery('review-requests.settings.get', {});
  const [form, setForm] = useState<RequestSettings | null>(null);
  useEffect(() => {
    if (settings.data && !form) setForm(settings.data);
  }, [settings.data, form]);
  if (!form) return null;
  const set = (c: Partial<RequestSettings>) => setForm({ ...form, ...c });
  const save = () =>
    void change({
      tool: 'review-requests.settings.update',
      input: { channel: form.channel, message: form.message ?? '', subject: form.subject ?? '', cooldownDays: form.cooldownDays, shares: form.shares, notifyUserIds: form.notifyUserIds },
      manage: true,
      done: () => t('reputation.settings.saved'),
      refresh: READS,
    });
  return (
    <Card title={t('reputation.settings.title')} data-testid="request-settings">
      <div className="grid gap-3 p-3 sm:grid-cols-2">
        <div className="flex flex-col gap-1">
          <Label htmlFor="rs-channel">{t('reputation.channel')}</Label>
          <Select value={form.channel} onValueChange={(v) => set({ channel: v as Channel })}>
            <SelectTrigger id="rs-channel">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {(['sms', 'email', 'whatsapp'] as const).map((c) => (
                <SelectItem key={c} value={c}>
                  {t(`reputation.channel.${c}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        <div className="flex flex-col gap-1">
          <Label htmlFor="rs-days">{t('reputation.settings.cooldown')}</Label>
          <Input id="rs-days" type="number" min={0} value={form.cooldownDays} onChange={(e) => set({ cooldownDays: Number(e.target.value) || 0 })} />
        </div>
        {form.channel === 'email' ? (
          <div className="flex flex-col gap-1 sm:col-span-2">
            <Label htmlFor="rs-subject">{t('reputation.settings.subject')}</Label>
            <Input id="rs-subject" value={form.subject ?? ''} onChange={(e) => set({ subject: e.target.value })} />
          </div>
        ) : null}
        <div className="flex flex-col gap-1 sm:col-span-2">
          <Label htmlFor="rs-message">{t('reputation.settings.message')}</Label>
          <Textarea id="rs-message" rows={3} value={form.message ?? ''} onChange={(e) => set({ message: e.target.value })} placeholder={t('reputation.settings.messageHint')} />
        </div>
        {sources.length > 1 ? (
          <fieldset className="flex flex-col gap-2 sm:col-span-2">
            <legend className="pb-1 text-small-medium text-text-muted">{t('reputation.sites.share')}</legend>
            {sources.map((s) => (
              <label key={s.id} className="flex items-center gap-2 text-body">
                <Input className="w-20" type="number" min={0} max={100} aria-label={t('reputation.settings.shareOf', { site: s.siteLabel })} value={form.shares[s.id] ?? s.share} onChange={(e) => set({ shares: { ...form.shares, [s.id]: Number(e.target.value) || 0 } })} />
                {s.siteLabel} <span className="text-text-muted">· {s.name}</span>
              </label>
            ))}
          </fieldset>
        ) : null}
        <fieldset className="flex flex-col gap-1 sm:col-span-2">
          <legend className="pb-1 text-small-medium text-text-muted">{t('reputation.settings.notify')}</legend>
          {people
            .filter((p) => p.status === 'active')
            .map((p) => (
              <label key={p.id} className="flex min-h-control items-center gap-2 text-body">
                <Checkbox checked={form.notifyUserIds.includes(p.id)} onCheckedChange={(c) => set({ notifyUserIds: c === true ? [...form.notifyUserIds, p.id] : form.notifyUserIds.filter((x) => x !== p.id) })} />
                {p.name}
              </label>
            ))}
        </fieldset>
        <div className="flex justify-end sm:col-span-2">
          <Button variant="primary" onClick={save} data-testid="request-settings-save">
            {t('reputation.settings.save')}
          </Button>
        </div>
      </div>
    </Card>
  );
}

export function ReviewPageCard() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const page = useToolQuery('review-pages.get', {});
  const [form, setForm] = useState<{ title: string; intro: string; askRating: boolean; feedback: boolean } | null>(null);
  useEffect(() => {
    if (page.data && !form) setForm({ title: page.data.title, intro: page.data.intro, askRating: page.data.askRating, feedback: page.data.feedback });
  }, [page.data, form]);
  if (!form || !page.data) return null;
  return (
    <Card title={t('reputation.page.title')} data-testid="review-page-card">
      <div className="flex flex-col gap-3 p-3">
        {page.data.status === 'published' ? null : <p className="text-body text-text-muted">{t('reputation.page.draft')}</p>}
        <CopyLine value={page.data.url} testId="review-page-url" />
        <Label htmlFor="rp-title">{t('reputation.page.heading')}</Label>
        <Input id="rp-title" value={form.title} onChange={(e) => setForm({ ...form, title: e.target.value })} />
        <Label htmlFor="rp-intro">{t('reputation.page.intro')}</Label>
        <Textarea id="rp-intro" rows={2} value={form.intro} onChange={(e) => setForm({ ...form, intro: e.target.value })} />
        <label className="flex items-center gap-2 text-body text-text-secondary">
          <Switch checked={form.askRating} onCheckedChange={(c) => setForm({ ...form, askRating: c })} />
          {t('reputation.page.askRating')}
        </label>
        <label className="flex items-center gap-2 text-body text-text-secondary">
          <Switch checked={form.feedback} onCheckedChange={(c) => setForm({ ...form, feedback: c })} />
          {t('reputation.page.feedback')}
        </label>
        <div className="flex flex-wrap justify-end gap-2">
          <Button onClick={() => void change({ tool: 'review-pages.update', input: form, manage: true, done: () => t('reputation.page.saved'), refresh: READS })} data-testid="review-page-save">
            {t('reputation.settings.save')}
          </Button>
          {page.data.status !== 'published' ? (
            <Button variant="primary" onClick={() => void change({ tool: 'review-pages.publish', input: {}, manage: true, done: () => t('reputation.page.publishedDone'), refresh: READS })} data-testid="review-page-publish">
              {t('reputation.page.publish')}
            </Button>
          ) : (
            <Button variant="secondary" onClick={() => void change({ tool: 'review-pages.unpublish', input: {}, manage: true, done: () => t('reputation.page.unpublishedDone'), refresh: READS })} data-testid="review-page-unpublish">
              {t('reputation.page.unpublish')}
            </Button>
          )}
        </div>
      </div>
    </Card>
  );
}
