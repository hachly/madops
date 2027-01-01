// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useWorkspaceAddress } from '../account/workspace-address.tsx';
import { Badge, BrandMark, Button, Card, Checkbox, ChoiceCards, Input, Label, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Textarea } from '@mados/ui';
import { Link, useNavigate } from '@tanstack/react-router';
import { CreditCard, Gift } from 'lucide-react';
import { useEffect, useState, type FormEvent } from 'react';
import { ApiProvider, useApi, useSession, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { pageTitle } from '../index.ts';
import { ProblemNotice, problemOf, type Problem } from '../account/sign-in/frame.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { ToolCallError } from '../api/tools.ts';
import { useIntent } from '../shared/act.tsx';
import { parseMicros } from '../i18n/format.ts';
import { useMoneyProblem } from '../shared/money-input.tsx';

interface Created {
  id: string;
  name: string;
  brand: { id: string; name: string; host: string };
  owner: { email: string; invitationExpiresAt: string };
}

interface Invited {
  id: string;
  email: string;
  expiresAt: string;
  link: string | null;
}

export function OperatorPage() {
  const { session, setSession } = useSession();
  const navigate = useNavigate();
  useEffect(() => {
    if (session?.operator !== true) void navigate({ to: '/sign-in', search: { next: `${window.location.pathname}${window.location.search}` }, replace: true });
  }, [session, navigate]);
  if (session?.operator !== true) return null;
  return (
    <ApiProvider session={session} subAccountId={null}>
      <OperatorHome
        name={session.userName}
        onSignOut={() => {
          setSession(null);
          void navigate({ to: '/sign-in', replace: true });
        }}
      />
    </ApiProvider>
  );
}

function OperatorHome({ name, onSignOut }: { name: string; onSignOut: () => void }) {
  const { t, brand } = useApp();
  const title = t('operator.title');
  useEffect(() => {
    document.title = pageTitle(title, brand.name);
  }, [title, brand.name]);
  const list = useToolQuery('operators.list', {});
  return (
    <main className="flex min-h-dvh items-start justify-center bg-bg px-4 py-10 sm:px-6" data-testid="operator">
      <div className="flex w-full max-w-160 flex-col gap-4">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <BrandMark name={brand.name} logoUrl={brand.logoUrl} darkLogoUrl={brand.darkLogoUrl} />
            <span className="text-product-name text-text">{brand.name}</span>
          </div>
          <Button type="button" variant="ghost" onClick={onSignOut} data-testid="operator-sign-out">
            {t('operator.signOut')}
          </Button>
        </div>
        <div className="flex flex-col gap-1">
          <h1 className="text-title-lg text-text">{title}</h1>
          <p className="text-body text-text-secondary">{t('operator.signedInAs', { name })}</p>
        </div>
        <Button asChild className="self-start"><Link to="/operator/partners" data-testid="operator-partners">{t('agency.nav.partners')}</Link></Button>
        <AppReview />
        <SiteReview />
        <CreateAccount />
        <GiveCredit />
        <OurAccounts />
        <WelcomeEmail />
        <InviteOperator onInvited={() => void list.refresh()} />
        <Card title={t('operator.team')} data-testid="operator-team">
          <div className="flex flex-col gap-2 p-3">
            {list.loading ? <Skeleton className="w-1/2" /> : null}
            {list.error ? <Notice tone="danger" title={t('operator.failed')} description={list.error.message} /> : null}
            <ul className="flex flex-col gap-1">
              {(list.data?.operators ?? []).map((o) => (
                <li key={o.id} className="text-body text-text">
                  {o.email}
                  {o.id === list.data?.me ? <span className="text-text-muted"> · {t('operator.you')}</span> : null}
                </li>
              ))}
            </ul>
            {(list.data?.invitations.length ?? 0) > 0 ? (
              <>
                <h3 className="text-small-medium text-text-secondary">{t('operator.waiting')}</h3>
                <ul className="flex flex-col gap-1">
                  {(list.data?.invitations ?? []).map((i) => (
                    <li key={i.id} className="text-body text-text-secondary">
                      {i.email}
                    </li>
                  ))}
                </ul>
              </>
            ) : null}
          </div>
        </Card>
      </div>
    </main>
  );
}

const TRIAL_MONTHS = [1, 2, 3] as const;

function CreateAccount() {
  const { t } = useApp();
  const api = useApi();
  const [name, setName] = useState('');
  const address = useWorkspaceAddress(api.tools, name);
  const [ownerEmail, setOwnerEmail] = useState('');
  const [single, setSingle] = useState(false);
  const [access, setAccess] = useState<'free' | 'paid' | null>(null);
  const [days, setDays] = useState('30');
  const trialDays = /^\d{1,4}$/.test(days.trim()) && Number(days) <= 3650 ? Number(days) : null;
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<Problem | null>(null);
  const [made, setMade] = useState<Created | null>(null);
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setBusy(true);
    setProblem(null);
    try {
      const paid = access === 'paid' && trialDays !== null ? { trialDays } : {};
      const { data } = await api.change('accounts.create', { name: name.trim(), ownerEmail: ownerEmail.trim(), kind: single ? 'single-business' : 'agency', ...paid, ...address.input });
      setMade(data);
      setName('');
      address.reset();
      setOwnerEmail('');
      setAccess(null);
      setDays('30');
    } catch (error) {
      setProblem(problemOf(error, t('operator.failed')));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title={t('operator.createTitle')} data-testid="operator-create">
      <form className="flex flex-col gap-3 p-3" onSubmit={(e) => void submit(e)} noValidate>
        <p className="text-body text-text-secondary">{t('operator.createHelp')}</p>
        <div className="flex flex-col gap-1">
          <Label htmlFor="operator-account-name">{t('operator.accountName')}</Label>
          <Input id="operator-account-name" name="name" required value={name} onChange={(e) => setName(e.target.value)} aria-invalid={problem?.fields['name'] ? true : undefined} />
        </div>
        {address.field}
        <div className="flex flex-col gap-1">
          <Label htmlFor="operator-owner-email">{t('operator.ownerEmail')}</Label>
          <Input id="operator-owner-email" name="ownerEmail" type="email" required value={ownerEmail} onChange={(e) => setOwnerEmail(e.target.value)} aria-invalid={problem?.fields['ownerEmail'] ? true : undefined} />
        </div>
        <div className="flex items-center gap-2">
          <Checkbox id="operator-single" checked={single} onCheckedChange={(checked) => setSingle(checked === true)} />
          <Label htmlFor="operator-single">{t('operator.singleBusiness')}</Label>
        </div>
        <div className="flex flex-col gap-2">
          <span className="text-small-medium text-text-secondary" aria-hidden="true">{t('operator.access')}</span>
          <ChoiceCards
            label={t('operator.access')}
            value={access}
            onValueChange={(v) => setAccess(v === 'paid' ? 'paid' : 'free')}
            itemTestId={(v) => `operator-access-${v}`}
            options={[
              { value: 'free', icon: Gift, title: t('operator.access.free'), description: t('operator.access.freeHint') },
              { value: 'paid', icon: CreditCard, title: t('operator.access.paid'), description: t('operator.access.paidHint') },
            ]}
          />
        </div>
        {access === 'paid' ? (
          <div className="flex flex-col gap-1">
            <Label htmlFor="operator-trial-days">{t('operator.trialDays')}</Label>
            <div className="flex flex-wrap items-center gap-2">
              {TRIAL_MONTHS.map((months) => (
                <Button
                  key={months}
                  type="button"
                  size="sm"
                  aria-pressed={trialDays === months * 30}
                  className="aria-pressed:border-accent aria-pressed:bg-accent-soft"
                  onClick={() => setDays(String(months * 30))}
                  data-testid={`operator-trial-${months}`}
                >
                  {t('operator.trialMonths', { count: months })}
                </Button>
              ))}
              <Input id="operator-trial-days" className="w-20" inputMode="numeric" value={days} onChange={(e) => setDays(e.target.value)} aria-invalid={trialDays === null ? true : undefined} data-testid="operator-trial-days" />
              <span className="text-body text-text-secondary">{t('operator.days')}</span>
            </div>
            <p className="text-small text-text-muted">{t('operator.trialHelp')}</p>
          </div>
        ) : null}
        <ProblemNotice problem={problem} seconds={0} />
        {made !== null ? (
          <Notice
            tone="success"
            title={t('operator.created', { name: made.name })}
            description={t('operator.createdDescription', { host: made.brand.host, email: made.owner.email })}
            data-testid="operator-created"
          />
        ) : null}
        <Button type="submit" variant="primary" disabled={busy || address.blocked || name.trim() === '' || ownerEmail.trim() === '' || access === null || (access === 'paid' && trialDays === null)} data-testid="operator-create-submit">
          {busy ? t('operator.working') : t('operator.create')}
        </Button>
      </form>
    </Card>
  );
}

interface Granted {
  accountId: string;
  granted: { amountMicros: number; currency: string };
  promotional: { unspent: { amountMicros: number; currency: string } };
}

function dollars(typed: string): number | null {
  const micros = parseMicros(typed, 'USD');
  return micros !== null && micros < 1_000_000_000_000 && micros % 10_000 === 0 ? micros : null;
}

function GiveCredit() {
  const { t, format } = useApp();
  const api = useApi();
  const accounts = useToolQuery('accounts.list', {});
  const [accountId, setAccountId] = useState('');
  const [amount, setAmount] = useState('');
  const [reason, setReason] = useState('');
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<Problem | null>(null);
  const [granted, setGranted] = useState<{ name: string; data: Granted } | null>(null);
  const intent = useIntent();
  const micros = dollars(amount);
  const moneyProblem = useMoneyProblem();
  const open = (accounts.data?.accounts ?? []).filter((a) => a.closedAt === null);
  const chosen = open.find((a) => a.id === accountId) ?? null;
  const usd = (m: { amountMicros: number; currency: string }) => format.micros(m.amountMicros, m.currency);
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (chosen === null || micros === null) return;
    setBusy(true);
    setProblem(null);
    try {
      const input = { accountId: chosen.id, amount: { amountMicros: micros, currency: 'USD' }, reason: reason.trim() };
      const { data } = await api.change('wallet.promotional.grant', input, { operationId: intent.operationFor(input) });
      intent.after();
      setGranted({ name: chosen.name, data });
      setAmount('');
      setReason('');
    } catch (error) {
      if (error instanceof ToolCallError) intent.after(error);
      setProblem(problemOf(error, t('operator.failed')));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title={t('operator.creditTitle')} data-testid="operator-credit">
      <form className="flex flex-col gap-3 p-3" onSubmit={(e) => void submit(e)} noValidate>
        <p className="text-body text-text-secondary">{t('operator.creditHelp')}</p>
        {accounts.error ? <Notice tone="danger" title={t('operator.failed')} description={accounts.error.message} /> : null}
        <div className="flex flex-col gap-1">
          <Label htmlFor="operator-credit-account">{t('operator.creditAccount')}</Label>
          <Select value={accountId} onValueChange={setAccountId}>
            <SelectTrigger id="operator-credit-account" data-testid="operator-credit-account">
              <SelectValue placeholder={t('operator.creditChoose')} />
            </SelectTrigger>
            <SelectContent>
              {open.map((a) => (
                <SelectItem key={a.id} value={a.id}>
                  {a.host ? `${a.name} · ${a.host}` : a.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        <div className="flex flex-col gap-1">
          <Label htmlFor="operator-credit-amount">{t('operator.creditAmount')}</Label>
          <Input id="operator-credit-amount" name="amount" inputMode="decimal" value={amount} onChange={(e) => setAmount(e.target.value)} aria-invalid={amount !== '' && micros === null ? true : undefined} />
          {moneyProblem(amount) !== null ? (
            <span role="alert" className="text-small text-danger">
              {moneyProblem(amount)}
            </span>
          ) : null}
        </div>
        <div className="flex flex-col gap-1">
          <Label htmlFor="operator-credit-reason">{t('operator.creditReason')}</Label>
          <Textarea id="operator-credit-reason" name="reason" value={reason} onChange={(e) => setReason(e.target.value)} className="min-h-16" />
        </div>
        <ProblemNotice problem={problem} seconds={0} />
        {granted !== null ? (
          <Notice
            tone="success"
            title={t('operator.credited', { amount: usd(granted.data.granted), name: granted.name })}
            description={t('operator.creditedDescription', { unspent: usd(granted.data.promotional.unspent) })}
            data-testid="operator-credited"
          />
        ) : null}
        <Button type="submit" variant="primary" disabled={busy || chosen === null || micros === null || micros <= 0 || reason.trim() === ''} data-testid="operator-credit-submit">
          {busy ? t('operator.working') : t('operator.credit')}
        </Button>
      </form>
    </Card>
  );
}

function OurAccounts() {
  const { t } = useApp();
  const api = useApi();
  const accounts = useToolQuery('accounts.list', {});
  const [accountId, setAccountId] = useState('');
  const chosen = useToolQuery('cloud.accounts.get', accountId === '' ? null : { accountId, limit: 1 });
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<Problem | null>(null);
  const mark = async (internal: boolean) => {
    setBusy(true);
    setProblem(null);
    try {
      await api.change('cloud.accounts.internal.set', { accountId, internal });
      await chosen.refresh();
    } catch (error) {
      setProblem(problemOf(error, t('operator.failed')));
    } finally {
      setBusy(false);
    }
  };
  const failed = accounts.error ?? chosen.error;
  const account = chosen.data?.account;
  return (
    <Card title={t('operator.oursTitle')} data-testid="operator-ours">
      <div className="flex flex-col gap-3 p-3">
        <p className="text-body text-text-secondary">{t('operator.oursHelp')}</p>
        {failed ? <Notice tone="danger" title={t('operator.failed')} description={failed.message} /> : null}
        <div className="flex flex-col gap-1">
          <Label htmlFor="operator-ours-account">{t('operator.creditAccount')}</Label>
          <Select value={accountId} onValueChange={setAccountId}>
            <SelectTrigger id="operator-ours-account" data-testid="operator-ours-account">
              <SelectValue placeholder={t('operator.creditChoose')} />
            </SelectTrigger>
            <SelectContent>
              {(accounts.data?.accounts ?? []).map((a) => (
                <SelectItem key={a.id} value={a.id}>
                  {a.host ? `${a.name} · ${a.host}` : a.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        <div className="flex items-center gap-2">
          <Checkbox
            id="operator-ours"
            checked={chosen.data?.account.internal === true}
            disabled={busy || chosen.data === undefined || chosen.data === null}
            onCheckedChange={(checked) => void mark(checked === true)}
          />
          <Label htmlFor="operator-ours">{t('operator.ours')}</Label>
        </div>
        {account?.source ? <p className="text-body text-text">{t('operator.source')}: {account.source}</p> : null}
        {account?.foundUs ? (
          <p className="text-body wrap-anywhere text-text" data-testid="operator-found-us">
            {t('operator.foundUs')}: {t(`foundUs.${account.foundUs}`)}
            {account.foundUsDetail ? ` · ${account.foundUsDetail}` : null}
          </p>
        ) : null}
        <ProblemNotice problem={problem} seconds={0} />
      </div>
    </Card>
  );
}

function InviteOperator({ onInvited }: { onInvited: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const [email, setEmail] = useState('');
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<Problem | null>(null);
  const [invited, setInvited] = useState<Invited | null>(null);
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setBusy(true);
    setProblem(null);
    try {
      const { data } = await api.change('operators.invite', { email: email.trim() });
      setInvited(data);
      setEmail('');
      onInvited();
    } catch (error) {
      setProblem(problemOf(error, t('operator.failed')));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title={t('operator.inviteTitle')} data-testid="operator-invite">
      <form className="flex flex-col gap-3 p-3" onSubmit={(e) => void submit(e)} noValidate>
        <p className="text-body text-text-secondary">{t('operator.inviteHelp')}</p>
        <div className="flex flex-col gap-1">
          <Label htmlFor="operator-invite-email">{t('operator.inviteEmail')}</Label>
          <Input id="operator-invite-email" name="email" type="email" required value={email} onChange={(e) => setEmail(e.target.value)} aria-invalid={problem?.fields['email'] ? true : undefined} />
        </div>
        <ProblemNotice problem={problem} seconds={0} />
        {invited?.link ? (
          <div className="flex flex-col gap-1" data-testid="operator-invited">
            <span className="text-small-medium text-text-secondary">{t('operator.inviteLink', { email: invited.email })}</span>
            <code className="break-all rounded-md border border-border bg-surface-subtle px-2 py-1 text-body text-text" data-testid="operator-invite-link">
              {invited.link}
            </code>
            <p className="text-small text-text-muted">{t('operator.inviteLinkHelp')}</p>
          </div>
        ) : null}
        <Button type="submit" variant="primary" disabled={busy || email.trim() === ''} data-testid="operator-invite-submit">
          {busy ? t('operator.working') : t('operator.invite')}
        </Button>
      </form>
    </Card>
  );
}

function WelcomeEmail() {
  const { t } = useApp();
  const api = useApi();
  const settings = useToolQuery('operators.settings.get', {});
  const [link, setLink] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<Problem | null>(null);
  const [saved, setSaved] = useState<'on' | 'off' | null>(null);
  const shown = link ?? settings.data?.communityLink ?? '';
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setBusy(true);
    setProblem(null);
    setSaved(null);
    try {
      const { data } = await api.change('operators.settings.set', { communityLink: shown.trim() === '' ? null : shown.trim() });
      setLink(null);
      setSaved(data.communityLink === null ? 'off' : 'on');
      await settings.refresh();
    } catch (error) {
      setProblem(problemOf(error, t('operator.failed')));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title={t('operator.welcome.title')} data-testid="operator-welcome">
      <form className="flex flex-col gap-3 p-3" onSubmit={(e) => void submit(e)} noValidate>
        <p className="text-body text-text-secondary">{t('operator.welcome.help')}</p>
        <div className="flex flex-col gap-1">
          <Label htmlFor="operator-community-link">{t('operator.welcome.link')}</Label>
          <Input
            id="operator-community-link"
            type="url"
            inputMode="url"
            value={shown}
            disabled={settings.loading}
            onChange={(e) => {
              setLink(e.target.value);
              setSaved(null);
            }}
            aria-invalid={problem?.fields['communityLink'] ? true : undefined}
            aria-describedby="operator-community-link-hint"
            data-testid="operator-community-link"
          />
          <p id="operator-community-link-hint" className="text-small text-text-muted">
            {problem?.fields['communityLink'] ?? t('operator.welcome.linkHint')}
          </p>
        </div>
        {settings.error ? <Notice tone="danger" title={t('operator.failed')} description={settings.error.message} /> : null}
        <ProblemNotice problem={problem && !problem.fields['communityLink'] ? problem : null} seconds={0} />
        {saved ? (
          <p role="status" className="text-small text-text-secondary" data-testid="operator-welcome-saved">
            {t(saved === 'on' ? 'operator.welcome.saved' : 'operator.welcome.off')}
          </p>
        ) : null}
        <Button type="submit" variant="primary" className="self-start" disabled={busy || settings.loading || link === null} data-testid="operator-welcome-save">
          {busy ? t('operator.working') : t('operator.welcome.save')}
        </Button>
      </form>
    </Card>
  );
}

function SiteReview() {
  const { t } = useApp();
  const api = useApi();
  const choices = useToolQuery('notifications.preferences.get', {});
  const email = choices.data?.choices.find((c) => c.kind === 'site.review')?.email;
  const [id, setId] = useState(() => new URLSearchParams(window.location.search).get('site') ?? '');
  const review = useToolQuery('sites.projects.review', /^[a-f\d]{8}(?:-[a-f\d]{4}){3}-[a-f\d]{12}$/i.test(id) ? { id } : null);
  const [reason, setReason] = useState('');
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<Problem | null>(null);
  const apply = async (next?: boolean) => {
    setBusy(true);
    setProblem(null);
    try {
      if (next !== undefined) {
        await api.change('notifications.preferences.set', { choices: [{ kind: 'site.review', email: next }] });
        await choices.refresh();
      } else if (review.data) {
        await api.change('sites.projects.suspend', { id, suspended: !review.data.suspended, reason: reason.trim() });
        setReason('');
        await review.refresh();
      }
    } catch (error) {
      setProblem(problemOf(error, t('operator.failed')));
    } finally {
      setBusy(false);
    }
  };
  return <Card title={t('operator.sites.title')} data-testid="operator-sites">
    <div className="flex flex-col gap-3 p-3">
      <div className="flex items-center gap-2">
        <Checkbox id="site-alerts" checked={email ?? true} disabled={busy || email === undefined} onCheckedChange={(value) => void apply(value === true)} />
        <Label htmlFor="site-alerts">{t('operator.sites.email')}</Label>
      </div>
      <Label htmlFor="site-review-id">{t('operator.sites.id')}</Label>
      <Input id="site-review-id" value={id} disabled={busy} onChange={(event) => { setId(event.target.value.trim()); setReason(''); }} />
      {choices.error || review.error ? <Notice tone="danger" title={t('operator.failed')} description={(choices.error ?? review.error)?.message} /> : null}
      {review.data && !review.loading && !review.error && id ? <>
        <a href={review.data.url} target="_blank" rel="noopener noreferrer" className="break-all underline">{review.data.url}</a>
        <p className="text-small text-text-secondary">{t(review.data.suspended ? 'operator.sites.held' : 'operator.sites.explain')}</p>
        <Label htmlFor="site-review-reason">{t('operator.sites.reason')}</Label>
        <Input id="site-review-reason" value={reason} maxLength={500} onChange={(event) => setReason(event.target.value)} />
        <Button disabled={busy || !reason.trim()} onClick={() => void apply()}>{t(review.data.suspended ? 'operator.sites.restore' : 'operator.sites.suspend')}</Button>
      </> : null}
      <ProblemNotice problem={problem} seconds={0} />
    </div>
  </Card>;
}

type WaitingApp = ToolOutput<'marketplace.listings.queue'>['listings'][number];

function AppReview() {
  const { t } = useApp();
  const api = useApi();
  const [limit, setLimit] = useState(20);
  const queue = useToolQuery('marketplace.listings.queue', { limit });
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<Problem | null>(null);
  const decide = async (app: WaitingApp, decision: 'approve' | 'reject', note: string) => {
    setBusy(true);
    setProblem(null);
    try {
      await api.change('marketplace.listings.review', { developerAppId: app.developerAppId, n: app.version.n, decision, ...(decision === 'reject' ? { note } : {}) });
    } catch (error) {
      setProblem(problemOf(error, t('operator.failed')));
    } finally {
      await queue.refresh();
      setBusy(false);
    }
  };
  return (
    <Card title={t('operator.apps.title')} data-testid="operator-apps">
      <div className="flex flex-col gap-3 p-3">
        {queue.loading ? <Skeleton className="w-1/2" /> : null}
        {queue.error ? <Notice tone="danger" title={t('operator.failed')} description={queue.error.message} /> : null}
        <ProblemNotice problem={problem} seconds={0} />
        {queue.data?.listings.length === 0 ? <p className="text-body text-text-secondary">{t('operator.apps.empty')}</p> : null}
        <ul className="flex flex-col divide-y divide-border">
          {(queue.data?.listings ?? []).map((app) => (
            <WaitingAppRow key={`${app.developerAppId}:${app.version.n}`} app={app} busy={busy} onDecide={(decision, note) => void decide(app, decision, note)} />
          ))}
        </ul>
        {queue.data?.cursor && limit < 200 ? (
          <Button type="button" variant="ghost" className="self-start" disabled={queue.loading} onClick={() => setLimit(200)} data-testid="operator-apps-more">
            {t('agency.rebilling.showMore')}
          </Button>
        ) : null}
      </div>
    </Card>
  );
}

function WaitingAppRow({ app, busy, onDecide }: { app: WaitingApp; busy: boolean; onDecide: (decision: 'approve' | 'reject', note: string) => void }) {
  const { t } = useApp();
  const [note, setNote] = useState('');
  const { version } = app;
  const noteId = `operator-app-note-${app.developerAppId}`;
  const links = [...new Set([...(version.supportContact.url ? [version.supportContact.url] : []), ...version.screenshots])];
  return (
    <li className="flex min-w-0 flex-col gap-2 py-3 first:pt-0 last:pb-0" data-testid="operator-app">
      <div className="flex flex-wrap items-center gap-2">
        <h3 className="min-w-0 wrap-anywhere text-body-medium text-text">{version.name}</h3>
        {app.live ? <Badge tone={app.takenDown ? 'neutral' : 'success'}>{t(app.takenDown ? 'devApps.listing.unlisted' : 'devApps.listing.listed')}</Badge> : null}
      </div>
      <p className="wrap-anywhere text-small text-text-secondary">{app.accountName}</p>
      {version.tagline ? <p className="wrap-anywhere text-body text-text">{version.tagline}</p> : null}
      <p className="max-h-60 overflow-y-auto whitespace-pre-wrap wrap-anywhere text-body text-text" tabIndex={0}>{version.description}</p>
      {version.supportContact.email ? <p className="wrap-anywhere text-small text-text-secondary">{version.supportContact.email}</p> : null}
      {links.map((url) => (
        <a key={url} href={url} target="_blank" rel="noopener noreferrer" className="wrap-anywhere text-small underline">{url}</a>
      ))}
      {app.scopesAdded.length > 0 ? (
        <div className="flex flex-col gap-1">
          <span className="text-small-medium text-text-secondary">{t('operator.apps.scopes')}</span>
          <ul className="flex flex-wrap gap-1">
            {app.scopesAdded.map((scope) => (
              <li key={scope}><Badge>{scope}</Badge></li>
            ))}
          </ul>
        </div>
      ) : null}
      <Label htmlFor={noteId}>{t('operator.apps.note')}</Label>
      <Input id={noteId} value={note} maxLength={2000} disabled={busy} onChange={(event) => setNote(event.target.value)} />
      <div className="flex gap-2">
        <Button type="button" variant="primary" disabled={busy} onClick={() => onDecide('approve', '')}>{t('partner.approve')}</Button>
        <Button type="button" disabled={busy || !note.trim()} onClick={() => onDecide('reject', note.trim())}>{t('partner.reject')}</Button>
      </div>
    </li>
  );
}
