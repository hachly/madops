// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { CountryPicker } from '../shared/country-picker.tsx';
import { approvalOf, signInFromAddress } from '../shared/sign-in-window.ts';
import { BusyIcon, SignInWaiting, useSignInWait } from '../shared/sign-in-wait.tsx';
import { googleFeatureOf, useGoogleDisclosure } from '../shared/google-disclosure.tsx';
import { Button, Card, Checkbox, Dialog, DialogContent, Icon, Input, Label, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { ExternalLink, Megaphone, Plus, Users } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ContactName, ReadState, useAct } from '../money/common.tsx';
import { ReadOnlyNotice, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { useAsksAds } from '../account/running-ads.tsx';
import { AgreedBox, asksAgreed, SendAgain } from './ads/audience-send.tsx';
import { AdIf, AdMayProvider, MakesAdsNote } from './ads/common.tsx';
import { AccessLine, AccessLink, META, PickOwn, type Access, type OwnChoices, type Picked } from './ads/own-access.tsx';
import { LeadSources } from './ads/settings-accounts.tsx';
import { StatusBadge } from './common.tsx';

const READS = ['ad-accounts.list', 'ad-accounts.get', 'ad-conversions.list'];
const EVENTS = ['form-lead', 'booking', 'opportunity-won', 'payment'] as const;

function Actions({ account: a, onReconnect }: { account: ToolOutput<'ad-accounts.list'>['adAccounts'][number]; onReconnect: () => void }) {
  const { t } = useApp();
  const { start, busy, dialog } = useAsksAds({ adAccountId: a.id, network: a.networkLabel, signedIn: a.status === 'connected' && a.makesAds !== 'no' }, t('marketing.accounts.disconnectTitle', { name: a.name }), t('marketing.accounts.disconnect'));
  return (
    <>
      {a.status !== 'connected' ? (
        <Button size="sm" disabled={busy} onClick={onReconnect}>
          {t('marketing.accounts.reconnect')}
        </Button>
      ) : null}
      {a.status !== 'disconnected' ? (
        <Button size="sm" variant="ghost" disabled={busy} aria-busy={busy || undefined} onClick={() => start({ tool: 'ad-accounts.disconnect', input: { id: a.id }, manage: true, done: () => t('marketing.accounts.disconnected', { name: a.name }), refresh: READS })}>
          <BusyIcon busy={busy} />
          {t('marketing.accounts.disconnect')}
        </Button>
      ) : null}
      {dialog}
    </>
  );
}

export function AdAccountsSection() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const list = useToolQuery('ad-accounts.list', {});
  const [connecting, setConnecting] = useState<string | null>(null);
  const [leadAccount, setLeadAccount] = useState<ToolOutput<'ad-accounts.list'>['adAccounts'][number] | null>(null);
  return (
    <AdMayProvider>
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
                    <AdIf tool="ad-leads.sources.list">
                      <Button size="sm" onClick={() => setLeadAccount(a)} data-testid={`ad-account-lead-sources-${a.name}`}>{t('ads.settings.leadSources')}</Button>
                    </AdIf>
                    <Actions key={a.status} account={a} onReconnect={() => setConnecting(a.network)} />
                  </div>
                </div>
              </Card>
            ))}
          </div>
        )}
      </ReadState>
      {leadAccount ? <LeadSources account={leadAccount} onClose={() => setLeadAccount(null)} /> : null}
      <ConnectAdDialog network={connecting} onClose={() => setConnecting(null)} />
    </div>
    </AdMayProvider>
  );
}

function Conversions({ account }: { account: ToolOutput<'ad-accounts.list'>['adAccounts'][number] }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const sent = useToolQuery('ad-conversions.list', { adAccountId: account.id, limit: 10 });
  const [chosen, setEvents] = useState<typeof account.conversionEvents | null>(null);
  const events = chosen ?? account.conversionEvents;
  return (
    <fieldset className="flex flex-col gap-2 border-t border-border pt-3">
      <legend className="pb-1 text-small-medium text-text-muted">{t('marketing.adAccounts.conversions')}</legend>
      <div className="flex flex-wrap gap-3">
        {EVENTS.map((e) => (
          <label key={e} className="flex items-center gap-2 text-body">
            <Checkbox checked={events.includes(e)} onCheckedChange={(c) => setEvents(c === true ? [...events, e] : events.filter((x) => x !== e))} />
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
  const { t } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const networks = useToolQuery('ad-accounts.networks', {});
  const [network, setNetwork] = useState('');
  const [link, setLink] = useState<string | null>(null);
  const [code, setCode] = useState('');
  const [accountId, setAccountId] = useState('');
  const [access, setAccess] = useState<Access>('own');
  const [choices, setChoices] = useState<OwnChoices | null>(null);
  const [error, setError] = useState<string | null>(null);
  const wait = useSignInWait();
  const disclosure = useGoogleDisclosure();
  const chosen = networks.data?.networks.find((n) => n.name === network);
  const ways = (chosen?.access?.length ?? 0) > 0;
  const own = ways && access === 'own';
  useEffect(() => {
    wait.stop();
    if (start !== null) {
      setNetwork(start);
      setLink(null);
      setCode('');
      setAccountId('');
      setAccess('own');
      setChoices(null);
      setError(null);
    }
  }, [start]);

  const finishOwn = async (asked: string, returned: { code: string; state?: string }) => {
    const live = wait.connect();
    try {
      const { choices: offered } = await api.call('ad-accounts.connect', { network: asked, ...returned });
      if (!live()) return;
      setChoices(offered);
    } catch (caught) {
      if (!live()) return;
      setError((caught as Error).message);
    }
    setLink(null);
    wait.rest();
  };

  const pick = async (picked: Picked) => {
    const live = wait.connect();
    setError(null);
    const result = await change({
      tool: 'ad-accounts.connect',
      input: { network, ...picked },
      manage: true,
      done: () => t('marketing.adAccounts.connected'),
      refresh: READS,
      onError: (e) => {
        if (live()) setError(e.message);
        return live();
      },
    });
    if (!live()) return result.ok;
    wait.rest();
    if (result.ok) onClose();
    return result.ok;
  };

  const connect = async (asked: string, returned: { code: string; state?: string }, only: string) => {
    const live = wait.connect();
    setError(null);
    const result = await change({
      tool: 'ad-accounts.connect',
      input: { network: asked, ...returned, ...(asked === 'meta-ads' && only ? { metaAdAccountId: only } : {}) },
      manage: true,
      done: () => t('marketing.adAccounts.connected'),
      refresh: READS,
      onError: (e) => {
        if (live()) setError(e.message);
        return live();
      },
    });
    if (!live()) return;
    if (result.ok) onClose();
    else wait.rest();
  };

  const signIn = async () => {
    setError(null);
    setCode('');
    setLink(null);
    const asked = network;
    const only = accountId.trim();
    const linkOf = async () => (await api.call('ad-accounts.connect', { network: asked, ...(own ? { access: 'own' as const } : {}) })).signInUrl;
    if (!chosen?.signIn) {
      const live = wait.open();
      try {
        const url = await linkOf();
        if (!live()) return;
        if (url) setLink(url);
      } catch (caught) {
        if (!live()) return;
        setError((caught as Error).message);
      }
      wait.rest();
      return;
    }
    const outcome = await wait.signIn({
      name: 'mados-ad-sign-in',
      type: 'social-sign-in',
      ask: async () => {
        const url = await linkOf();
        const approval = url ? approvalOf(url) : null;
        if (!url || !approval) throw new Error(t('marketing.accounts.signInFailed', { reason: '' }));
        return approval;
      },
      onAsked: (approval) => setLink(approval.url),
      accept: (data) => data['network'] === asked,
    });
    if (outcome === null) return;
    if (outcome.kind === 'closed') return;
    if (outcome.kind === 'failed') return setError(outcome.error instanceof Error ? outcome.error.message : String(outcome.error));
    if (outcome.kind === 'refused') return setError(t('marketing.accounts.signInFailed', { reason: outcome.reason ?? '' }));
    const returned = { code: outcome.code, state: outcome.state };
    await (own ? finishOwn(asked, returned) : connect(asked, returned, only));
  };

  const finishFromAddress = () => {
    const returned = signInFromAddress(link, code.trim());
    if (!returned) {
      setError(t('marketing.accounts.returnMismatch'));
      return;
    }
    wait.stop();
    setCode('');
    void (own ? finishOwn(network, returned) : connect(network, returned, accountId.trim()));
  };
  return (
    <Dialog open={start !== null} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('marketing.adAccounts.connect')} closeLabel={t('shell.close')} data-testid="connect-ad-dialog">
        <div className="flex flex-col gap-3">
          {choices ? <PickOwn choices={choices} onPick={pick} onAgain={() => { setChoices(null); setError(null); }} /> : <>
          <Select value={network} disabled={wait.busy} onValueChange={(v) => { wait.stop(); setNetwork(v); setLink(null); setCode(''); setAccountId(''); setError(null); }}>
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
          {ways ? <AccessLine value={access} /> : null}
          {network === 'meta-ads' && !own ? (
            <label className="flex flex-col gap-1 text-small">
              {t('marketing.adAccounts.onlyId')}
              <Input inputMode="numeric" value={accountId} onChange={(e) => setAccountId(e.target.value)} maxLength={32} />
              <span className="text-text-muted">{t('marketing.adAccounts.onlyIdHint')}</span>
            </label>
          ) : null}
          <Button variant="primary" disabled={!network || wait.busy} aria-busy={wait.phase === 'opening' || undefined} onClick={() => disclosure.ask(googleFeatureOf(network), () => void signIn())} data-testid="connect-ad-sign-in">
            <BusyIcon busy={wait.phase === 'opening'} icon={ExternalLink} />
            {chosen ? t('marketing.accounts.signIn', { network: ways ? META : chosen.label }) : t('marketing.accounts.pickNetwork')}
          </Button>
          {ways ? <AccessLink value={access} disabled={wait.busy} onChange={(a) => { wait.stop(); setAccess(a); setLink(null); setCode(''); setError(null); }} /> : null}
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
                <Button type="submit" disabled={!code.trim() || wait.busy} aria-busy={wait.busy || undefined} data-testid="connect-ad-finish">
                  <BusyIcon busy={wait.busy} />
                  {t('marketing.accounts.finish')}
                </Button>
              </div>
            </form>
          ) : null}
          {link && chosen?.signIn ? (
            <SignInWaiting wait={wait} link={link} code={code} onCode={setCode} onFinish={finishFromAddress} finish={t('marketing.accounts.finish')} testId="connect-ad" />
          ) : null}
          </>}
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
  const networkOf = (id: string) => accounts.data?.adAccounts.find((a) => a.id === id)?.network;
  const [form, setForm] = useState({ adAccountId: '', name: '', smartListId: '', lookalike: false, agreed: false, country: 'US', percent: 1 });
  const [error, setError] = useState<string | null>(null);
  const make = async () => {
    const out = await act({
      tool: 'ad-audiences.create',
      input: { adAccountId: form.adAccountId, name: form.name.trim(), smartListId: form.smartListId, ...(form.lookalike ? { lookalike: { country: form.country, percent: form.percent } } : {}), ...(asksAgreed(networkOf(form.adAccountId)) ? { adsConsent: form.agreed } : {}) },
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
        <Button
          variant="primary"
          onClick={() => {
            setForm({ ...form, agreed: false });
            setMaking(true);
          }}
          disabled={!accounts.data?.adAccounts.length}
          data-testid="audience-new"
        >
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
                    <SendAgain audience={x} network={networkOf(x.adAccountId)} refresh={['ad-audiences.list']} testId={`audience-sync-${x.name}`} />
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
            <Select value={form.smartListId} onValueChange={(v) => setForm({ ...form, smartListId: v, agreed: false })}>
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
            {asksAgreed(networkOf(form.adAccountId)) ? <AgreedBox agreed={form.agreed} onChange={(agreed) => setForm({ ...form, agreed })} /> : null}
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
