// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Label, cn } from '@mados/ui';
import { Check, Copy, ExternalLink, Globe, Mail, MessagesSquare, Phone, UserPlus, Workflow, type LucideIcon } from 'lucide-react';
import { useEffect, useRef, useState, type FormEvent, type ReactNode } from 'react';
import { ApiProvider, useApi, useSession, useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { CALENDAR_SENDS } from '../automation/calendars/parts.tsx';
import { WalletSendNotice } from '../conversations/not-sent.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { AppLink, errorOf } from './parts.tsx';
import { useOpenSetupStep, useSetupReturn, type SetupStep } from './setup-steps.tsx';

type StepId = 'business' | 'channel' | 'calendar' | 'team';
type State = ToolOutput<'get-started.get'>;

const ORDER: readonly StepId[] = ['business', 'channel', 'calendar', 'team'];
const READ = 'get-started.get' as const;
const rowId = (step: StepId) => `setup-step-get-started-${step}`;
const absolute = (link: string) => new URL(link, window.location.origin).href;
const SETUP_RETURNS: SetupStep[] = ORDER.map((step) => ({ id: rowId(step), completionRead: READ }));

export function GetStartedIn({ subAccountId, onOffered, onWatchVideo }: { subAccountId: string; onOffered: (offered: boolean) => void; onWatchVideo?: (() => void) | undefined }) {
  const { session } = useSession();
  if (!session) return null;
  return (
    <ApiProvider session={session} subAccountId={subAccountId}>
      <GetStarted onOffered={onOffered} onWatchVideo={onWatchVideo} />
    </ApiProvider>
  );
}

export function GetStarted({ onOffered, onWatchVideo }: { onOffered: (offered: boolean) => void; onWatchVideo?: (() => void) | undefined }) {
  const state = useToolQuery(READ, {});
  const offered = state.data?.offered === true;
  const answered = state.data !== undefined || state.error !== null;
  useEffect(() => {
    if (answered) onOffered(offered);
  }, [answered, offered, onOffered]);
  if (!state.data || !offered) return null;
  return <Panel state={state.data} refresh={state.refresh} onWatchVideo={onWatchVideo} />;
}

function nextOpen(steps: State['steps'], after?: StepId): StepId | null {
  const from = after === undefined ? 0 : ORDER.indexOf(after) + 1;
  const open = (s: State['steps'][number]) => !s.done && !s.skipped;
  return steps.slice(from).find(open)?.id ?? steps.find(open)?.id ?? null;
}

function Panel({ state, refresh, onWatchVideo }: { state: State; refresh: () => Promise<void>; onWatchVideo?: (() => void) | undefined }) {
  const { t } = useApp();
  const api = useApi();
  const business = useToolQuery('clients.get', { id: state.subAccountId });
  const [active, setActive] = useState<StepId | null>(() => nextOpen(state.steps));
  const [celebrating, setCelebrating] = useState(false);
  const [busy, setBusy] = useState(false);
  useSetupReturn(SETUP_RETURNS);
  const steps = state.steps;
  const name = business.data?.name ?? '';

  const moveOn = async (step: StepId, fresh: State) => {
    api.cache.invalidate(READ);
    await refresh();
    const next = nextOpen(fresh.steps, step);
    setActive(next);
    if (next === null) setCelebrating(true);
  };
  const after = async (step: StepId) => {
    setBusy(true);
    try {
      await moveOn(step, await api.call(READ, {}));
    } finally {
      setBusy(false);
    }
  };
  const skip = async (step: StepId, skipped: boolean) => {
    setBusy(true);
    try {
      const { data } = await api.change('get-started.update', { step, skipped });
      if (skipped) await moveOn(step, data);
      else {
        api.cache.invalidate(READ);
        await refresh();
        setActive(step);
      }
    } finally {
      setBusy(false);
    }
  };
  const finish = async () => {
    setBusy(true);
    try {
      await api.change('get-started.update', { finished: true });
      api.cache.invalidate(READ);
      await refresh();
    } finally {
      setBusy(false);
    }
  };

  if (celebrating || active === null) {
    return <Celebration name={name} state={state} onDone={() => void finish()} busy={busy} />;
  }

  return (
    <section className="overflow-hidden rounded-xl border border-border bg-surface shadow-xs" aria-labelledby="get-started-title" data-testid="get-started">
      <header className="flex items-start justify-between gap-3 border-b border-border px-5 py-5 sm:px-6">
        <h2 id="get-started-title" className="text-title-lg text-text">
          {name ? t('getStarted.title', { name }) : t('getStarted.titlePlain')}
        </h2>
        {onWatchVideo ? (
          <Button size="sm" variant="ghost" className="shrink-0" onClick={onWatchVideo} data-testid="get-started-watch">
            {t('onboarding.video.watch')}
          </Button>
        ) : null}
      </header>
      <div className="flex flex-col lg:flex-row">
        <ol className="flex flex-col border-border p-2 max-lg:border-b lg:w-72 lg:shrink-0 lg:border-e" aria-label={t('getStarted.steps')}>
          {steps.map((s) => (
            <li key={s.id} id={rowId(s.id)} tabIndex={-1}>
              <button
                type="button"
                onClick={() => setActive(s.id)}
                aria-current={active === s.id ? 'step' : undefined}
                className={cn(
                  'flex w-full items-center gap-3 rounded-lg px-3 py-2.5 text-start transition-colors focus-visible:outline-2 focus-visible:outline-focus',
                  active === s.id ? 'bg-selected text-text' : 'text-text-secondary hover:bg-hover hover:text-text',
                )}
                data-step-open={s.id}
                data-done={s.done}
                data-skipped={s.skipped}
              >
                <StepMark done={s.done} />
                <span className={cn('min-w-0 flex-1 text-body-medium', s.skipped && !s.done && 'text-text-muted')}>{t(`getStarted.${s.id}.title` as MessageKey)}</span>
                {s.done ? <span className="sr-only">{t('getStarted.done')}</span> : s.skipped ? <span className="sr-only">{t('getStarted.skipped')}</span> : null}
              </button>
            </li>
          ))}
        </ol>
        <div className="min-w-0 flex-1 px-5 py-5 sm:px-6">
          <StepBody key={active} step={active} state={state} business={business.data} busy={busy} onSkip={() => void skip(active, true)} onUnskip={() => void skip(active, false)} onDone={() => void after(active)} />
        </div>
      </div>
    </section>
  );
}

function StepMark({ done }: { done: boolean }) {
  return (
    <span
      className={cn('flex size-7 shrink-0 items-center justify-center rounded-full ring-1 transition-colors', done ? 'bg-success text-primary-text ring-success' : 'bg-surface ring-border')}
      aria-hidden="true"
    >
      {done ? <Icon icon={Check} size="sm" /> : null}
    </span>
  );
}

interface BodyProps {
  step: StepId;
  state: State;
  business: ToolOutput<'clients.get'> | undefined;
  busy: boolean;
  onSkip: () => void;
  onUnskip: () => void;
  onDone: () => void;
}

function StepBody({ step, state, business, busy, onSkip, onUnskip, onDone }: BodyProps) {
  const { t } = useApp();
  const s = state.steps.find((x) => x.id === step);
  const actions = (primary: ReactNode) => (
    <div className="flex flex-wrap items-center gap-2 pt-1">
      {primary}
      {s?.done ? null : s?.skipped ? (
        <Button variant="ghost" disabled={busy} onClick={onUnskip} data-testid="get-started-unskip">
          {t('getStarted.unskip')}
        </Button>
      ) : (
        <Button variant="ghost" disabled={busy} onClick={onSkip} data-testid="get-started-skip">
          {t('getStarted.skip')}
        </Button>
      )}
    </div>
  );
  return (
    <div className="flex max-w-140 flex-col gap-4" data-testid={`get-started-step-${step}`}>
      {step === 'team' ? <p className="text-body text-text-secondary">{t('getStarted.team.body')}</p> : null}
      {step === 'business' ? <BusinessStep business={business} done={s?.done === true} actions={actions} onDone={onDone} /> : null}
      {step === 'channel' ? <ChannelStep subAccountId={state.subAccountId} done={s?.done === true} actions={actions} onDone={onDone} /> : null}
      {step === 'calendar' ? <CalendarStep subAccountId={state.subAccountId} done={s?.done === true} actions={actions} onDone={onDone} /> : null}
      {step === 'team' ? <TeamStep done={s?.done === true} actions={actions} onDone={onDone} /> : null}
    </div>
  );
}

function Field({ id, label, value, onChange, error, type = 'text', autoComplete, inputMode, placeholder }: { id: string; label: string; value: string; onChange: (v: string) => void; error: string | null; type?: string; autoComplete: string; inputMode?: 'tel' | 'url' | 'email'; placeholder?: string }) {
  return (
    <div className="flex flex-col gap-1.5">
      <Label htmlFor={id}>{label}</Label>
      <Input id={id} type={type} value={value} autoComplete={autoComplete} {...(inputMode ? { inputMode } : {})} {...(placeholder ? { placeholder } : {})} onChange={(e) => onChange(e.target.value)} aria-invalid={error ? true : undefined} aria-describedby={error ? `${id}-error` : undefined} />
      {error ? (
        <p id={`${id}-error`} className="text-small text-danger">
          {error}
        </p>
      ) : null}
    </div>
  );
}

type Actions = (primary: ReactNode) => ReactNode;

const phoneOf = (typed: string) => {
  const trimmed = typed.trim();
  return /^\+?[\d\s().-]+$/.test(trimmed) ? trimmed.replace(/[\s().-]/g, '') : trimmed;
};
const websiteOf = (typed: string) => {
  const trimmed = typed.trim();
  return trimmed === '' || /^https?:\/\//i.test(trimmed) ? trimmed : `https://${trimmed}`;
};

function BusinessStep({ business, done, actions, onDone }: { business: ToolOutput<'clients.get'> | undefined; done: boolean; actions: Actions; onDone: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const [phone, setPhone] = useState<string | null>(null);
  const [website, setWebsite] = useState<string | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [saving, setSaving] = useState(false);
  const shown = { phone: phone ?? business?.phone ?? '', website: website ?? business?.website ?? '' };
  const save = async (event: FormEvent) => {
    event.preventDefault();
    if (!business) return;
    setSaving(true);
    setError(null);
    try {
      const input = {
        id: business.id,
        ...(phoneOf(shown.phone) !== (business.phone ?? '') ? { phone: phoneOf(shown.phone) || null } : {}),
        ...(websiteOf(shown.website) !== (business.website ?? '') ? { website: websiteOf(shown.website) || null } : {}),
      };
      if (Object.keys(input).length > 1) {
        await api.change('clients.update', input);
        api.cache.invalidate('clients.get');
      }
      onDone();
    } catch (caught) {
      setError(errorOf(caught));
    } finally {
      setSaving(false);
    }
  };
  const general = error && !error.fieldMessage('phone') && !error.fieldMessage('website') ? error.message : null;
  return (
    <form className="flex flex-col gap-4" onSubmit={(e) => void save(e)} noValidate data-testid="get-started-business">
      <div className="grid gap-4 sm:grid-cols-2">
        <Field id="get-started-phone" label={t('getStarted.business.phone')} value={shown.phone} onChange={setPhone} error={error?.fieldMessage('phone') ?? null} type="tel" inputMode="tel" autoComplete="tel" placeholder={t('getStarted.business.phonePlaceholder')} />
        <Field id="get-started-website" label={t('getStarted.business.website')} value={shown.website} onChange={setWebsite} error={error?.fieldMessage('website') ?? null} inputMode="url" autoComplete="url" placeholder={t('getStarted.business.websitePlaceholder')} />
      </div>
      {general ? (
        <p role="alert" className="text-small text-danger">
          {general}
        </p>
      ) : null}
      {actions(
        <Button type="submit" variant="primary" disabled={saving || !business} data-testid="get-started-business-save">
          {done ? t('getStarted.saveAgain') : t('getStarted.saveContinue')}
        </Button>,
      )}
    </form>
  );
}

const CHANNELS: readonly { id: 'email' | 'phone' | 'messaging'; section: string; icon: LucideIcon }[] = [
  { id: 'email', section: 'email', icon: Mail },
  { id: 'phone', section: 'phone-numbers', icon: Phone },
  { id: 'messaging', section: 'channels', icon: MessagesSquare },
];

function ChannelStep({ subAccountId, done, actions, onDone }: { subAccountId: string; done: boolean; actions: Actions; onDone: () => void }) {
  const { t } = useApp();
  const openStep = useOpenSetupStep();
  return (
    <div className="flex flex-col gap-4">
      <ul className="flex flex-col gap-2">
        {CHANNELS.map((c) => (
          <li key={c.id}>
            <AppLink
              href={`/s/${subAccountId}/settings/${c.section}`}
              onClick={openStep({ id: rowId('channel'), completionRead: READ })}
              className="flex items-center gap-3 rounded-lg border border-border px-4 py-3 transition-colors hover:bg-hover focus-visible:outline-2 focus-visible:outline-focus"
              data-testid={`get-started-channel-${c.id}`}
            >
              <Icon icon={c.icon} className="text-text-secondary" />
              <span className="min-w-0 flex-1 text-body-medium text-text">{t(`getStarted.channel.${c.id}` as MessageKey)}</span>
              <span className="text-small-medium text-text-accent">{t('getStarted.connect')}</span>
            </AppLink>
          </li>
        ))}
      </ul>
      {done ? <p className="text-small text-text-secondary">{t('getStarted.channel.connected')}</p> : null}
      {actions(
        done ? (
          <Button variant="primary" onClick={onDone} data-testid="get-started-continue">
            {t('getStarted.continue')}
          </Button>
        ) : null,
      )}
    </div>
  );
}

function CalendarStep({ subAccountId, done, actions, onDone }: { subAccountId: string; done: boolean; actions: Actions; onDone: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const calendars = useToolQuery('calendars.list', {});
  const [error, setError] = useState<string | null>(null);
  const [making, setMaking] = useState(false);
  const [copied, setCopied] = useState(false);
  const first = calendars.data?.calendars[0];
  const shared = first ? absolute(first.customLink ?? first.link) : '';
  const make = async () => {
    setMaking(true);
    setError(null);
    try {
      await api.change('calendars.create', { name: t('getStarted.calendar.defaultName'), durationMinutes: 30, assignment: { mode: 'one', userIds: [api.session.userId] } });
      api.cache.invalidate('calendars.list');
      await calendars.refresh();
    } catch (caught) {
      setError(errorOf(caught).message);
    } finally {
      setMaking(false);
    }
  };
  const copy = async (link: string) => {
    try {
      await navigator.clipboard.writeText(link);
      setCopied(true);
    } catch {
      setCopied(false);
    }
  };
  if (first) {
    return (
      <div className="flex flex-col gap-4">
        <div className="flex flex-col gap-3 rounded-lg border border-border bg-surface-subtle p-4" data-testid="get-started-calendar-live">
          <span className="inline-flex items-center gap-2 text-small-medium text-text">
            <span className="size-2 rounded-full bg-success" aria-hidden="true" />
            {t('getStarted.calendar.live', { name: first.name })}
          </span>
          <a href={shared} target="_blank" rel="noreferrer noopener" className="text-body-medium break-all text-text-accent hover:underline" data-testid="get-started-calendar-link">
            {shared}
          </a>
          <div className="flex flex-wrap gap-2">
            <Button size="sm" variant="secondary" onClick={() => void copy(shared)}>
              <Icon icon={copied ? Check : Copy} size="sm" />
              {copied ? t('getStarted.copied') : t('getStarted.copyLink')}
            </Button>
            <Button asChild size="sm" variant="ghost">
              <a href={shared} target="_blank" rel="noreferrer noopener">
                <Icon icon={ExternalLink} size="sm" />
                {t('getStarted.calendar.open')}
              </a>
            </Button>
            <Button asChild size="sm" variant="ghost">
              <AppLink href={`/s/${subAccountId}/calendars/settings/${first.id}`}>{t('getStarted.calendar.edit')}</AppLink>
            </Button>
          </div>
        </div>
        <WalletSendNotice sends={CALENDAR_SENDS} />
        {actions(
          <Button variant="primary" onClick={onDone} data-testid="get-started-continue">
            {t('getStarted.continue')}
          </Button>,
        )}
      </div>
    );
  }
  return (
    <div className="flex flex-col gap-4">
      {error ? (
        <p role="alert" className="text-small text-danger">
          {error}
        </p>
      ) : null}
      {actions(
        <Button variant="primary" disabled={making || calendars.loading || done} onClick={() => void make()} data-testid="get-started-calendar-create">
          {making ? t('getStarted.working') : t('getStarted.calendar.create')}
        </Button>,
      )}
    </div>
  );
}

function TeamStep({ done, actions, onDone }: { done: boolean; actions: Actions; onDone: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const [email, setEmail] = useState('');
  const [sent, setSent] = useState<string | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [sending, setSending] = useState(false);
  const invite = async (event: FormEvent) => {
    event.preventDefault();
    setSending(true);
    setError(null);
    try {
      const { data } = await api.change('users.invite', { email: email.trim(), role: { builtIn: 'admin' }, expectedSeatPrice: null });
      api.cache.invalidate('users.invitations.list', 'users.list');
      setSent(data.email);
      setEmail('');
    } catch (caught) {
      setError(errorOf(caught));
    } finally {
      setSending(false);
    }
  };
  return (
    <form className="flex flex-col gap-4" onSubmit={(e) => void invite(e)} noValidate data-testid="get-started-team">
      <Field id="get-started-invite" label={t('getStarted.team.email')} value={email} onChange={setEmail} error={error ? (error.fieldMessage('email') ?? error.message) : null} type="email" inputMode="email" autoComplete="off" placeholder={t('getStarted.team.emailPlaceholder')} />
      {sent ? (
        <p role="status" className="text-small text-text-secondary" data-testid="get-started-invited">
          {t('getStarted.team.sent', { email: sent })}
        </p>
      ) : null}
      {actions(
        <>
          <Button type="submit" variant={done ? 'secondary' : 'primary'} disabled={sending || email.trim() === ''} data-testid="get-started-invite-send">
            {sending ? t('getStarted.working') : t('getStarted.team.send')}
          </Button>
          {done ? (
            <Button type="button" variant="primary" onClick={onDone} data-testid="get-started-continue">
              {t('getStarted.continue')}
            </Button>
          ) : null}
        </>,
      )}
    </form>
  );
}

const BURST = [
  [-118, -46],
  [-92, -96],
  [-40, -122],
  [18, -128],
  [74, -104],
  [116, -58],
  [128, 6],
  [-128, 14],
  [-96, 66],
  [100, 72],
  [-34, 104],
  [42, 110],
] as const;

const PIECE_COLOURS = ['bg-chart-1', 'bg-chart-2', 'bg-chart-3', 'bg-chart-4', 'bg-chart-5', 'bg-accent'] as const;

function Burst() {
  const box = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    if (window.matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    const pieces = Array.from(box.current?.children ?? []) as HTMLElement[];
    const running = pieces.map((piece, i) => {
      const [x, y] = BURST[i % BURST.length] ?? [0, 0];
      return piece.animate(
        [
          { transform: 'translate(0, 0) rotate(0deg) scale(0.6)', opacity: 0 },
          { opacity: 1, offset: 0.15 },
          { transform: `translate(${x}px, ${y}px) rotate(${(i % 2 ? 1 : -1) * 160}deg) scale(1)`, opacity: 0 },
        ],
        { duration: 1100 + (i % 4) * 90, delay: 120 + (i % 3) * 40, easing: 'cubic-bezier(0.2, 0.7, 0.2, 1)', fill: 'forwards' },
      );
    });
    return () => running.forEach((r) => r.cancel());
  }, []);
  return (
    <span ref={box} className="pointer-events-none absolute inset-0 flex items-center justify-center" aria-hidden="true">
      {BURST.map((_, i) => (
        <span key={i} className={cn('absolute size-2 rounded-sm opacity-0', PIECE_COLOURS[i % PIECE_COLOURS.length])} />
      ))}
    </span>
  );
}

function Seal() {
  const path = useRef<SVGPathElement>(null);
  useEffect(() => {
    if (window.matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    const run = path.current?.animate([{ strokeDashoffset: 30 }, { strokeDashoffset: 0 }], { duration: 420, delay: 160, easing: 'cubic-bezier(0.2, 0.7, 0.2, 1)', fill: 'backwards' });
    return () => run?.cancel();
  }, []);
  return (
    <span className="relative flex size-16 items-center justify-center">
      <Burst />
      <span className="flex size-16 items-center justify-center rounded-full bg-success-soft ring-1 ring-success/30">
        <svg viewBox="0 0 24 24" className="size-8 text-success" fill="none" stroke="currentColor" strokeWidth={2.25} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path ref={path} d="M5 12.5l4.5 4.5L19 7.5" strokeDasharray={30} />
        </svg>
      </span>
    </span>
  );
}

function Celebration({ name, state, onDone, busy }: { name: string; state: State; onDone: () => void; busy: boolean }) {
  const { t } = useApp();
  const calendars = useToolQuery('calendars.list', {});
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => heading.current?.focus(), []);
  const own = state.subAccountId;
  const calendarDone = state.steps.some((s) => s.id === 'calendar' && s.done);
  const calendarLink = calendars.data?.calendars[0]?.customLink ?? calendars.data?.calendars[0]?.link;
  const link = calendarLink === undefined ? undefined : absolute(calendarLink);
  const next: { id: string; icon: LucideIcon; href: string }[] = [
    { id: 'contacts', icon: UserPlus, href: `/s/${own}/contacts` },
    { id: 'site', icon: Globe, href: `/s/${own}/sites` },
    { id: 'workflow', icon: Workflow, href: `/s/${own}/automation` },
  ];
  return (
    <section className="overflow-hidden rounded-xl border border-border bg-surface shadow-xs" aria-labelledby="get-started-done-title" data-testid="get-started-done">
      <div className="flex flex-col gap-6 px-5 py-6 sm:px-8 sm:py-8">
        <div className="flex flex-col items-start gap-4 sm:flex-row sm:items-center sm:gap-6">
          <Seal />
          <h2 id="get-started-done-title" ref={heading} tabIndex={-1} className="min-w-0 text-title-lg text-text outline-none">
            {name ? t('getStarted.doneTitle', { name }) : t('getStarted.doneTitlePlain')}
          </h2>
        </div>
        {calendarDone && link ? (
          <p className="text-body text-text" data-testid="get-started-achieved">
            {t('getStarted.calendar.achieved')}{' '}
            <a href={link} target="_blank" rel="noreferrer noopener" className="break-all text-text-accent hover:underline">
              {link}
            </a>
          </p>
        ) : null}
        {calendarDone ? <WalletSendNotice sends={CALENDAR_SENDS} /> : null}
        <div className="flex flex-col gap-3">
          <h3 className="text-heading text-text">{t('getStarted.nextTitle')}</h3>
          <ul className="grid gap-3 md:grid-cols-3">
            {next.map((n) => (
              <li key={n.id}>
                <AppLink href={n.href} className="flex h-full flex-col gap-2 rounded-lg border border-border p-4 transition-colors hover:bg-hover focus-visible:outline-2 focus-visible:outline-focus" data-testid={`get-started-next-${n.id}`}>
                  <Icon icon={n.icon} className="text-text-secondary" />
                  <span className="text-body-medium text-text">{t(`getStarted.next.${n.id}` as MessageKey)}</span>
                </AppLink>
              </li>
            ))}
          </ul>
        </div>
        <div>
          <Button variant="primary" disabled={busy} onClick={onDone} data-testid="get-started-close">
            {t('getStarted.close')}
          </Button>
        </div>
      </div>
    </section>
  );
}
