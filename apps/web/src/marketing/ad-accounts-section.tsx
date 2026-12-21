// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { CountryPicker } from '../shared/country-picker.tsx';
import { approvalOf, openSignInWindow, signInFromAddress, type SignInWindow } from '../shared/sign-in-window.ts';
import { googleFeatureOf, useGoogleDisclosure } from '../shared/google-disclosure.tsx';
import { Button, Card, Checkbox, Dialog, DialogContent, Icon, Input, Label, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { ExternalLink, Megaphone, Plus, RefreshCw, Users } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ContactName, ReadState, useAct } from '../money/common.tsx';
import { ReadOnlyNotice, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import type { AdAccount } from './ad-page.tsx';
import { MakesAdsNote } from './ads/common.tsx';
import { StatusBadge } from './common.tsx';

const READS = ['ad-accounts.list', 'ad-accounts.get', 'ad-conversions.list'];
const EVENTS = ['form-lead', 'booking', 'opportunity-won', 'payment'] as const;

export function AdAccountsSection() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const list = useToolQuery('ad-accounts.list', {});
  const [connecting, setConnecting] = useState<string | null>(null);
  return (
    <div className="flex flex-col gap-4" data-testid="ad-accounts">
      <SectionHeader title={t('settings.section.ad-accounts')} />
      <div className="flex flex-wrap gap-2">
        <Button variant="primary" onClick={() => setConnecting('')} data-testid="connect-ad-account">
          <Icon icon={Plus} size="sm" />
          {t('marketing.adAccounts.connect')}
        </Button>
      </div>
      <ReadOnlyNotice />
      <ReadState query={list} empty={(d) => d.adAccounts.length === 0} icon={Megaphone} emptyTitle={t('marketing.adAccounts.empty')} testId="ad-accounts">
        {(d) => (
          <div className="flex flex-col gap-3">
            {d.adAccounts.map((a) => (
              <Card key={a.id} title={`${a.name} · ${a.networkLabel}`} actions={<StatusBadge status={a.status} />} data-testid={`ad-account-${a.name}`}>
                <div className="flex flex-col gap-3 p-3">
                  <p className="text-small text-text-muted">{t('marketing.adAccounts.facts', { currency: a.currency, zone: a.timeZone })}</p>
                  {a.statusReason ? <Notice tone="danger" title={a.statusReason} /> : null}
                  <MakesAdsNote account={a} network={a.networkLabel} />
                  <div className="flex flex-wrap items-center gap-2">
                    <Label htmlFor={`page-${a.id}`}>{t('marketing.adAccounts.defaultPage')}</Label>
                    <Select
                      value={a.defaultPageRef ?? ''}
                      onValueChange={(v) => void change({ tool: 'ad-accounts.update', input: { id: a.id, defaultPageRef: v }, manage: true, done: () => t('marketing.adAccounts.saved'), refresh: READS })}
                    >
                      <SelectTrigger id={`page-${a.id}`} className="w-56">
                        <SelectValue placeholder={t('marketing.ads.noPage')} />
                      </SelectTrigger>
                      <SelectContent>
                        {a.pages.map((p) => (
                          <SelectItem key={p.ref} value={p.ref}>
                            {p.name}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                  <Conversions account={a} />
                  <div className="flex flex-wrap gap-2">
                    {a.status !== 'connected' ? (
                      <Button size="sm" onClick={() => setConnecting(a.network)}>
                        {t('marketing.accounts.reconnect')}
                      </Button>
                    ) : null}
                    {a.status !== 'disconnected' ? (
                      <Button size="sm" variant="ghost" onClick={() => void change({ tool: 'ad-accounts.disconnect', input: { id: a.id }, manage: true, done: () => t('marketing.accounts.disconnected', { name: a.name }), refresh: READS })}>
                        {t('marketing.accounts.disconnect')}
                      </Button>
                    ) : null}
                  </div>
                </div>
              </Card>
            ))}
          </div>
        )}
      </ReadState>
      <ConnectAdDialog network={connecting} onClose={() => setConnecting(null)} />
    </div>
  );
}

function Conversions({ account }: { account: AdAccount }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const sent = useToolQuery('ad-conversions.list', { adAccountId: account.id, limit: 10 });
  const [events, setEvents] = useState<ToolInput<'ad-conversions.configure'>['events']>([]);
  return (
    <fieldset className="flex flex-col gap-2 border-t border-border pt-3">
      <legend className="pb-1 text-small-medium text-text-muted">{t('marketing.adAccounts.conversions')}</legend>
      <div className="flex flex-wrap gap-3">
        {EVENTS.map((e) => (
          <label key={e} className="flex items-center gap-2 text-body">
            <Checkbox checked={events.includes(e)} onCheckedChange={(c) => setEvents((now) => (c === true ? [...now, e] : now.filter((x) => x !== e)))} />
            {t(`marketing.adAccounts.event.${e}` as MessageKey)}
          </label>
        ))}
      </div>
      <Button size="sm" className="self-start" onClick={() => void change({ tool: 'ad-conversions.configure', input: { adAccountId: account.id, events }, manage: true, done: () => t('marketing.adAccounts.conversionsSaved'), refresh: READS })}>
        {t('reputation.settings.save')}
      </Button>
      {sent.data?.conversions.length ? (
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>{t('marketing.adAccounts.event')}</TableHead>
              <TableHead>{t('reputation.contact')}</TableHead>
              <TableHead>{t('marketing.col.status')}</TableHead>
              <TableHead>{t('marketing.col.when')}</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {sent.data.conversions.map((c) => (
              <TableRow key={c.id}>
                <TableCell>{c.name}</TableCell>
                <TableCell>
                  <ContactName id={c.contactId} />
                </TableCell>
                <TableCell>
                  {c.status}
                  {c.reason ? <span className="ps-2 text-small text-text-muted">{c.reason}</span> : null}
                </TableCell>
                <TableCell>
                  <Mono>{format.dateTime(new Date(c.happenedAt))}</Mono>
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      ) : null}
    </fieldset>
  );
}

function ConnectAdDialog({ network: start, onClose }: { network: string | null; onClose: () => void }) {
  const { t, brand } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const networks = useToolQuery('ad-accounts.networks', {});
  const [network, setNetwork] = useState('');
  const [link, setLink] = useState<string | null>(null);
  const [code, setCode] = useState('');
  const [accountId, setAccountId] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [blocked, setBlocked] = useState(false);
  const open = useRef<SignInWindow | null>(null);
  const disclosure = useGoogleDisclosure();
  const chosen = networks.data?.networks.find((n) => n.name === network);
  useEffect(() => {
    if (start !== null) {
      open.current?.cancel();
      open.current = null;
      setNetwork(start);
      setLink(null);
      setCode('');
      setAccountId('');
      setError(null);
      setBlocked(false);
    }
  }, [start]);
  useEffect(() => () => open.current?.cancel(), []);

  const connect = async (asked: string, returned: { code: string; state?: string }, only: string) => {
    const result = await change({
      tool: 'ad-accounts.connect',
      input: { network: asked, ...returned, ...(asked === 'meta-ads' && only ? { metaAdAccountId: only } : {}) },
      manage: true,
      done: () => t('marketing.adAccounts.connected'),
      refresh: READS,
      onError: (e) => {
        setError(e.message);
        return true;
      },
    });
    if (result.ok) onClose();
  };

  const signIn = async () => {
    setError(null);
    setCode('');
    setLink(null);
    setBlocked(false);
    open.current?.cancel();
    open.current = null;
    const asked = network;
    const only = accountId.trim();
    const linkOf = async () => (await api.call('ad-accounts.connect', { network: asked })).signInUrl;
    if (!chosen?.signIn) {
      try {
        const url = await linkOf();
        if (url) setLink(url);
      } catch (caught) {
        setError((caught as Error).message);
      }
      return;
    }
    const signInWindow = openSignInWindow({
      name: 'mados-ad-sign-in',
      type: 'social-sign-in',
      ask: async () => {
        const url = await linkOf();
        const approval = url ? approvalOf(url) : null;
        if (!url || !approval) throw new Error(t('marketing.accounts.signInFailed', { reason: '' }));
        setLink(url);
        return approval;
      },
      accept: (data) => data['network'] === asked,
      onBlocked: () => setBlocked(true),
    });
    open.current = signInWindow;
    const outcome = await signInWindow.result;
    if (open.current !== signInWindow) return;
    open.current = null;
    if (outcome.kind === 'closed') return;
    if (outcome.kind === 'failed') return setError(outcome.error instanceof Error ? outcome.error.message : String(outcome.error));
    if (outcome.kind === 'refused') return setError(t('marketing.accounts.signInFailed', { reason: outcome.reason ?? '' }));
    await connect(asked, { code: outcome.code, state: outcome.state }, only);
  };

  const finishFromAddress = () => {
    const returned = signInFromAddress(link, code.trim());
    if (!returned) {
      setError(t('marketing.accounts.returnMismatch'));
      return;
    }
    open.current?.cancel();
    open.current = null;
    setCode('');
    void connect(network, returned, accountId.trim());
  };
  return (
    <Dialog open={start !== null} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('marketing.adAccounts.connect')} closeLabel={t('shell.close')} data-testid="connect-ad-dialog">
        <div className="flex flex-col gap-3">
          <Select value={network} onValueChange={(v) => { setNetwork(v); setLink(null); setCode(''); setAccountId(''); setError(null); }}>
            <SelectTrigger aria-label={t('marketing.accounts.network')} data-testid="connect-ad-network">
              <SelectValue placeholder={t('marketing.accounts.pickNetwork')} />
            </SelectTrigger>
            <SelectContent>
              {(networks.data?.networks ?? []).map((n) => (
                <SelectItem key={n.name} value={n.name} data-testid={`ad-network-${n.name}`}>
                  {n.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          {network === 'meta-ads' ? (
            <label className="flex flex-col gap-1 text-small">
              {t('marketing.adAccounts.onlyId')}
              <Input inputMode="numeric" value={accountId} onChange={(e) => setAccountId(e.target.value)} maxLength={32} />
              <span className="text-text-muted">{t('marketing.adAccounts.onlyIdHint')}</span>
            </label>
          ) : null}
          <Button variant="primary" disabled={!network} onClick={() => disclosure.ask(googleFeatureOf(network), () => void signIn())} data-testid="connect-ad-sign-in">
            <Icon icon={ExternalLink} size="sm" />
            {chosen ? t('marketing.accounts.signIn', { network: chosen.label }) : t('marketing.accounts.pickNetwork')}
          </Button>
          {link && !chosen?.signIn ? (
            <form
              className="flex flex-col gap-2 border-t border-border pt-3"
              onSubmit={(e) => {
                e.preventDefault();
                if (code.trim()) void connect(network, { code: code.trim() }, accountId.trim());
              }}
            >
              <p className="text-body text-text-muted">
                {t('marketing.accounts.codeHelp')}{' '}
                <a href={link} target="_blank" rel="noreferrer" className="text-text-accent">
                  {t('marketing.accounts.openSignIn')}
                </a>
              </p>
              <div className="flex gap-2">
                <Input aria-label={t('marketing.accounts.code')} value={code} onChange={(e) => setCode(e.target.value)} autoComplete="off" data-testid="connect-ad-code" />
                <Button type="submit" disabled={!code.trim()} data-testid="connect-ad-finish">
                  {t('marketing.accounts.finish')}
                </Button>
              </div>
            </form>
          ) : null}
          {link && chosen?.signIn ? (
            <div className="flex flex-col gap-2 border-t border-border pt-3" data-testid="connect-ad-waiting">
              {blocked ? (
                <p className="text-body text-text-muted">
                  {t('marketing.accounts.signInBlocked')}{' '}
                  <a href={link} target="_blank" rel="noreferrer" className="text-text-accent">
                    {t('marketing.accounts.openSignIn')}
                  </a>
                </p>
              ) : (
                <p className="text-body text-text-muted">{t('marketing.accounts.waitingSignIn')}</p>
              )}
              <details open={blocked}>
                <summary>{t('marketing.accounts.returnHelp')}</summary>
                <form className="mt-2 flex flex-col gap-2" onSubmit={(e) => { e.preventDefault(); finishFromAddress(); }}>
                  <Label htmlFor="ad-return-address">{t('marketing.accounts.returnAddress', { product: brand.name })}</Label>
                  <Input id="ad-return-address" type="url" autoComplete="off" value={code} onChange={(e) => setCode(e.target.value)} data-testid="connect-ad-return-address" />
                  <Button type="submit" disabled={!code.trim()} data-testid="connect-ad-return-finish">{t('marketing.accounts.finish')}</Button>
                </form>
              </details>
            </div>
          ) : null}
          {error ? <Notice tone="danger" title={error} /> : null}
          {disclosure.dialog}
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function AdAudiences() {
  const { t, format } = useApp();
  const act = useAct();
  const accounts = useToolQuery('ad-accounts.list', {});
  const list = useToolQuery('ad-audiences.list', {});
  const lists = useToolQuery('records.smart-lists.list', { kind: 'contact' });
  const [making, setMaking] = useState(false);
  const [form, setForm] = useState({ adAccountId: '', name: '', smartListId: '', lookalike: false, country: 'US', percent: 1 });
  const [error, setError] = useState<string | null>(null);
  const make = async () => {
    const out = await act({
      tool: 'ad-audiences.create',
      input: { adAccountId: form.adAccountId, name: form.name.trim(), smartListId: form.smartListId, ...(form.lookalike ? { lookalike: { country: form.country, percent: form.percent } } : {}) },
      done: () => t('marketing.audiences.made'),
      refresh: ['ad-audiences.list'],
      onError: (e) => {
        setError(e.message);
        return true;
      },
    });
    if (out) setMaking(false);
  };
  const accountName = (id: string) => accounts.data?.adAccounts.find((a) => a.id === id)?.name ?? '';
  return (
    <div className="flex flex-col gap-3" data-testid="ad-audiences">
      <div className="flex justify-end">
        <Button variant="primary" onClick={() => setMaking(true)} disabled={!accounts.data?.adAccounts.length} data-testid="audience-new">
          <Icon icon={Plus} size="sm" />
          {t('marketing.audiences.new')}
        </Button>
      </div>
      <ReadState query={list} empty={(d) => d.audiences.length === 0} icon={Users} emptyTitle={t('marketing.audiences.empty')} testId="audiences">
        {(d) => (
          <Table data-testid="audiences-table">
            <TableHeader>
              <TableRow>
                <TableHead>{t('marketing.links.name')}</TableHead>
                <TableHead>{t('marketing.ads.account')}</TableHead>
                <TableHead>{t('marketing.col.status')}</TableHead>
                <TableHead className="text-end">{t('marketing.audiences.size')}</TableHead>
                <TableHead>{t('reputation.sites.synced')}</TableHead>
                <TableHead className="w-12">
                  <span className="sr-only">{t('marketing.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {d.audiences.map((x) => (
                <TableRow key={x.id}>
                  <TableCell>{x.name}</TableCell>
                  <TableCell>{accountName(x.adAccountId)}</TableCell>
                  <TableCell>
                    {t(`marketing.audiences.status.${x.status}` as MessageKey)}
                    {x.statusReason ? <span className="ps-2 text-small text-text-muted">{x.statusReason}</span> : null}
                  </TableCell>
                  <TableCell className="text-end">
                    <Mono>{format.number(x.size)}</Mono>
                  </TableCell>
                  <TableCell>{x.syncedAt ? format.dateTime(new Date(x.syncedAt)) : '—'}</TableCell>
                  <TableCell className="text-end">
                    <Button size="icon-sm" variant="ghost" aria-label={t('marketing.audiences.sync')} onClick={() => void act({ tool: 'ad-audiences.sync', input: { id: x.id }, done: () => t('marketing.audiences.synced'), refresh: ['ad-audiences.list'], undoable: false })}>
                      <Icon icon={RefreshCw} size="sm" />
                    </Button>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </ReadState>
      <Dialog open={making} onOpenChange={setMaking}>
        <DialogContent title={t('marketing.audiences.new')} closeLabel={t('shell.close')}>
          <form
            className="flex flex-col gap-3"
            onSubmit={(e) => {
              e.preventDefault();
              void make();
            }}
          >
            <Select value={form.adAccountId} onValueChange={(v) => setForm({ ...form, adAccountId: v })}>
              <SelectTrigger aria-label={t('marketing.ads.account')}>
                <SelectValue placeholder={t('marketing.ads.pickAccount')} />
              </SelectTrigger>
              <SelectContent>
                {(accounts.data?.adAccounts ?? []).map((a) => (
                  <SelectItem key={a.id} value={a.id}>
                    {a.name} · {a.networkLabel}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Input aria-label={t('marketing.links.name')} placeholder={t('marketing.links.name')} value={form.name} onChange={(e) => setForm({ ...form, name: e.target.value })} />
            <Select value={form.smartListId} onValueChange={(v) => setForm({ ...form, smartListId: v })}>
              <SelectTrigger aria-label={t('marketing.email.smartLists')}>
                <SelectValue placeholder={t('marketing.audiences.pickList')} />
              </SelectTrigger>
              <SelectContent>
                {(lists.data?.smartLists ?? []).map((l) => (
                  <SelectItem key={l.id} value={l.id}>
                    {l.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <label className="flex items-center gap-2 text-body text-text-secondary">
              <Switch checked={form.lookalike} onCheckedChange={(c) => setForm({ ...form, lookalike: c })} />
              {t('marketing.audiences.lookalike')}
            </label>
            {form.lookalike ? (
              <div className="flex gap-2">
                <CountryPicker id="audience-lookalike-country" className="w-full min-w-0 flex-1" label={t('marketing.audiences.country')} value={form.country} onChange={(country) => setForm({ ...form, country })} />
                <Input className="w-24" type="number" min={1} max={10} aria-label={t('marketing.audiences.percent')} value={form.percent} onChange={(e) => setForm({ ...form, percent: Number(e.target.value) || 1 })} />
              </div>
            ) : null}
            <p className="text-small text-text-muted">{t('marketing.audiences.privacy')}</p>
            {error ? <Notice tone="danger" title={error} /> : null}
            <div className="flex justify-end">
              <Button variant="primary" type="submit" disabled={!form.adAccountId || !form.name.trim() || !form.smartListId}>
                {t('marketing.audiences.make')}
              </Button>
            </div>
          </form>
        </DialogContent>
      </Dialog>
    </div>
  );
}
