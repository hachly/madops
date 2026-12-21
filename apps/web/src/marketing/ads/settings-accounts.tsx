// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { approvalOf, openSignInWindow, signInFromAddress, type SignInWindow } from '../../shared/sign-in-window.ts';
import { googleFeatureOf, useGoogleDisclosure } from '../../shared/google-disclosure.tsx';
import { Button, Dialog, DialogContent, EmptyState, Icon, Input, Label, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { CircleUserRound, ExternalLink, Plus, RefreshCw, Unplug } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { useSettingsChange } from '../../settings/access.tsx';
import { AdIf, MakesAdsNote, useAdCan, type AdAccountRow } from './common.tsx';
import { LeadMapping, useQuestionWords } from './editor/editor-lead-form.tsx';
import { AccountStatus, PartCard, SETTINGS_READS, TableBox } from './settings-common.tsx';

export function AccountsPart({ network, label, accounts }: { network: string; label: string; accounts: readonly AdAccountRow[] }) {
  const { t } = useApp();
  const can = useAdCan();
  const { change } = useSettingsChange();
  const [connecting, setConnecting] = useState<string | null>(null);
  const [leadAccount, setLeadAccount] = useState<AdAccountRow | null>(null);
  const refresh = [...SETTINGS_READS];
  return (
    <PartCard
      icon={CircleUserRound}
      title={t('ads.settings.accounts.title')}
      testId="ads-settings-accounts"
      actions={
        <AdIf tool="ad-accounts.connect">
          <Button variant="primary" onClick={() => setConnecting(network)} data-testid="ads-settings-connect">
            <Icon icon={Plus} size="sm" />
            {t('ads.settings.connect')}
          </Button>
        </AdIf>
      }
    >
      {accounts.length === 0 ? (
        <EmptyState icon={CircleUserRound} title={t('ads.settings.accounts.empty', { network: label })} className="py-12" data-testid="ads-settings-accounts-empty" />
      ) : (
        <>
          <TableBox>
            <Table aria-label={t('ads.settings.accounts.title')}>
              <TableHeader>
                <TableRow>
                  <TableHead>{t('ads.settings.col.account')}</TableHead>
                  <TableHead>{t('ads.settings.col.status')}</TableHead>
                  <TableHead>{t('ads.settings.col.currency')}</TableHead>
                  <TableHead>{t('ads.settings.col.sync')}</TableHead>
                  <TableHead className="w-48">
                    <span className="sr-only">{t('ads.settings.col.actions')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {accounts.map((a) => (
                  <TableRow key={a.id} className="h-auto" data-testid={`ads-settings-account-${a.name}`}>
                    <TableCell className="py-2">
                      <div className="flex min-w-0 flex-col">
                        <span className="truncate text-body-medium text-text">{a.name}</span>
                        <Mono className="truncate text-text-muted">{t('ads.settings.accounts.id', { id: a.id })}</Mono>
                      </div>
                    </TableCell>
                    <TableCell className="py-2">
                      <div className="flex min-w-0 flex-col items-start gap-0.5">
                        <AccountStatus status={a.status} />
                        <MakesAdsNote account={a} network={label} inline />
                        {a.statusReason ? (
                          <span className="max-w-64 truncate text-small text-text-muted" title={a.statusReason}>
                            {a.statusReason}
                          </span>
                        ) : null}
                      </div>
                    </TableCell>
                    <TableCell>
                      <Mono>{a.currency}</Mono>
                    </TableCell>
                    <TableCell>
                        <Switch
                          checked={a.syncCampaigns}
                          disabled={a.status === 'disconnected' || !can('ad-accounts.update')}
                          onCheckedChange={(on) =>
                            void change({ tool: 'ad-accounts.update', input: { id: a.id, syncCampaigns: on }, manage: true, done: () => t(on ? 'ads.settings.accounts.syncOn' : 'ads.settings.accounts.syncOff', { name: a.name }), refresh })
                          }
                          aria-label={t('ads.settings.col.sync')}
                          data-testid={`ads-settings-sync-${a.name}`}
                        />
                    </TableCell>
                    <TableCell className="text-end">
                      <div className="flex items-center justify-end gap-1">
                        <AdIf tool="ad-leads.sources.list">
                          <Button size="sm" onClick={() => setLeadAccount(a)}>{t('ads.settings.leadSources')}</Button>
                        </AdIf>
                        {a.status !== 'connected' ? (
                          <AdIf tool="ad-accounts.connect">
                            <Button size="sm" onClick={() => setConnecting(a.network)} data-testid={`ads-settings-reconnect-${a.name}`}>
                              <Icon icon={RefreshCw} size="sm" />
                              {t('ads.settings.accounts.reconnect')}
                            </Button>
                          </AdIf>
                        ) : null}
                        {a.status !== 'disconnected' ? (
                          <AdIf tool="ad-accounts.disconnect">
                          <Button
                            size="sm"
                            variant="ghost"
                            onClick={() => void change({ tool: 'ad-accounts.disconnect', input: { id: a.id }, manage: true, done: () => t('ads.settings.accounts.disconnected', { name: a.name }), refresh })}
                            data-testid={`ads-settings-disconnect-${a.name}`}
                          >
                            <Icon icon={Unplug} size="sm" />
                            {t('ads.settings.accounts.disconnect')}
                          </Button>
                          </AdIf>
                        ) : null}
                      </div>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </TableBox>
        </>
      )}
      {leadAccount && <LeadSources account={leadAccount} onClose={() => setLeadAccount(null)} />}
      <ConnectDialog network={connecting} onClose={() => setConnecting(null)} />
    </PartCard>
  );
}

function LeadSources({ account, onClose }: { account: AdAccountRow; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const [webhook, setWebhook] = useState<{ url: string; key: string } | null>(null);
  const [hookError, setHookError] = useState('');
  const sources = useToolQuery('ad-leads.sources.list', { adAccountId: account.id });
  const [selected, setSelected] = useState('');
  const [showLeads, setShowLeads] = useState(false);
  const questionWords = useQuestionWords();
  const source = sources.data?.sources.find((s) => s.id === selected) ?? sources.data?.sources[0];
  const recent = useToolQuery('ad-leads.received.list', source && showLeads ? { formId: source.id } : null);
  return (
    <Dialog open onOpenChange={(open) => { if (!open) onClose(); }}>
      <DialogContent title={t('ads.settings.leadSources')} description={account.name} closeLabel={t('shell.close')} data-testid="ad-lead-sources">
        {account.network === 'google-ads' && account.status === 'connected' && (webhook ? <>
          <Label>{t('ads.settings.webhookUrl')}<Input readOnly value={webhook.url} /></Label>
          <Label>{t('ads.settings.webhookKey')}<Input readOnly value={webhook.key} /></Label>
        </> : <AdIf tool="ad-leads.webhook.prepare">
          <Button onClick={() => void api.call('ad-leads.webhook.prepare', { adAccountId: account.id }).then(setWebhook).catch((e: Error) => setHookError(e.message))}>{t('ads.settings.showWebhook')}</Button>
          {hookError && <p role="alert">{hookError}</p>}
        </AdIf>)}
        {source ? <>
          <Select value={source.id} onValueChange={setSelected}>
            <SelectTrigger aria-label={t('ads.settings.leadSources')}><SelectValue /></SelectTrigger>
            <SelectContent>{sources.data?.sources.map((s) => <SelectItem key={s.id} value={s.id}>{s.name}</SelectItem>)}</SelectContent>
          </Select>
          <p className="text-body text-text-muted">{t('ads.settings.leadTotals', { added: format.number(source.added), rejected: format.number(source.rejected) })}</p>
          {source.added > 0 && <details open={showLeads} onToggle={(e) => setShowLeads(e.currentTarget.open)}>
            <summary className="cursor-pointer text-body-medium">{t('ads.settings.recentLeads')}</summary>
            {recent.data?.leads.map((lead) => <div key={lead.id} className="my-2 rounded-md border border-border p-3">
              <p className="text-small text-text-muted">{format.dateTime(new Date(lead.answeredAt))}</p>
              <dl className="mt-2 grid grid-cols-3 gap-x-3 gap-y-1 text-body">
                {Object.entries(lead.answers).map(([q, value]) => <div key={q} className="contents">
                  <dt className="text-text-muted">{questionWords(q)}</dt>
                  <dd className="col-span-2 break-words">{/^recording_[0-9]+$/.test(q) && value.startsWith('https://') ? <a href={value} target="_blank" rel="noreferrer" className="text-text-accent underline">{t('ads.settings.openRecording')}</a> : value}</dd>
                </div>)}
              </dl>
            </div>)}
          </details>}
          <LeadMapping key={source.id} source={{ formId: source.id }} questions={source.questions} />
        </> : <p>{sources.loading ? t('ads.editor.searching') : t('ads.settings.noLeadSources')}</p>}
      </DialogContent>
    </Dialog>
  );
}

export function ConnectDialog({ network: start, onClose }: { network: string | null; onClose: () => void }) {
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
      done: () => t('ads.settings.connected'),
      refresh: [...SETTINGS_READS],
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
      <DialogContent title={t('ads.settings.connect')} closeLabel={t('shell.close')} data-testid="ads-connect-dialog">
        {networks.data !== undefined && networks.data.networks.length === 0 ? (
          <EmptyState icon={CircleUserRound} title={t('ads.noNetwork.title')} description={t('ads.noNetwork.line')} className="py-8" data-testid="ads-no-network" />
        ) : (
        <div className="flex flex-col gap-3">
          <Select value={network} onValueChange={(v) => { setNetwork(v); setLink(null); setCode(''); setAccountId(''); setError(null); }}>
            <SelectTrigger aria-label={t('ads.settings.network')} data-testid="ads-connect-network">
              <SelectValue placeholder={t('ads.settings.pickNetwork')} />
            </SelectTrigger>
            <SelectContent>
              {(networks.data?.networks ?? []).map((n) => (
                <SelectItem key={n.name} value={n.name} data-testid={`ads-connect-network-${n.name}`}>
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
          <Button variant="primary" disabled={!network} onClick={() => disclosure.ask(googleFeatureOf(network), () => void signIn())} data-testid="ads-connect-sign-in">
            <Icon icon={ExternalLink} size="sm" />
            {chosen ? t('ads.settings.signIn', { network: chosen.label }) : t('ads.settings.signInPlain')}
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
                {t('ads.settings.codeHelp')}{' '}
                <a href={link} target="_blank" rel="noreferrer" className="text-text-accent">
                  {t('ads.settings.openSignIn')}
                </a>
              </p>
              <div className="flex gap-2">
                <Input aria-label={t('ads.settings.code')} value={code} onChange={(e) => setCode(e.target.value)} autoComplete="off" data-testid="ads-connect-code" />
                <Button type="submit" disabled={!code.trim()} data-testid="ads-connect-finish">
                  {t('ads.settings.finish')}
                </Button>
              </div>
            </form>
          ) : null}
          {link && chosen?.signIn ? (
            <div className="flex flex-col gap-2 border-t border-border pt-3" data-testid="ads-connect-waiting">
              {blocked ? (
                <p className="text-body text-text-muted">
                  {t('marketing.accounts.signInBlocked')}{' '}
                  <a href={link} target="_blank" rel="noreferrer" className="text-text-accent">
                    {t('ads.settings.openSignIn')}
                  </a>
                </p>
              ) : (
                <p className="text-body text-text-muted">{t('marketing.accounts.waitingSignIn')}</p>
              )}
              <details open={blocked}>
                <summary>{t('marketing.accounts.returnHelp')}</summary>
                <form className="mt-2 flex flex-col gap-2" onSubmit={(e) => { e.preventDefault(); finishFromAddress(); }}>
                  <Label htmlFor="ads-return-address">{t('marketing.accounts.returnAddress', { product: brand.name })}</Label>
                  <Input id="ads-return-address" type="url" autoComplete="off" value={code} onChange={(e) => setCode(e.target.value)} data-testid="ads-connect-return-address" />
                  <Button type="submit" disabled={!code.trim()} data-testid="ads-connect-return-finish">{t('ads.settings.finish')}</Button>
                </form>
              </details>
            </div>
          ) : null}
          {error ? <Notice tone="danger" title={error} /> : null}
          {disclosure.dialog}
        </div>
        )}
      </DialogContent>
    </Dialog>
  );
}
