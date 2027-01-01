// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { isEmail } from '@mados/shared';
import { proveVisitor } from '@mados/shared/turnstile-widget';
import { Button, Notice, Skeleton } from '@mados/ui';
import { type ReactNode, useEffect, useMemo, useRef, useState } from 'react';
import { track } from '../../api/analytics.ts';
import { forgetPage, keepConnect, keepNext, takingOver, withKept } from '../../api/oidc.ts';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { newOperationId, ToolCallError, errorOf } from '../../api/tools.ts';
import { visitorClient } from '../../api/visitor.ts';
import { useApp } from '../../app-context.tsx';
import { deviceTimeZone } from '../../i18n/format.ts';
import { pageTitle } from '../../index.ts';
import { bankCheckOver } from '../../money/payments/bank-check.tsx';
import { tokenizeCard } from '../../shared/card-fields.ts';
import { SOURCE_LOCALE } from '../../i18n/translator.ts';
import { askingFor, languageOwner } from '../../preferences.ts';
import { useHostLegalLinks } from '../../shell/brand-look.tsx';
import { browserRegion, withCountry } from '../billing-card.tsx';
import { deviceCountry, deviceCurrency } from '../device-place.ts';
import { ProblemNotice, problemOf, type Problem } from '../sign-in/frame.tsx';
import { suggested } from '../workspace-address.tsx';
import { isNamedTimeZone } from '@mados/shared/local-time';
import {
  type Cycle,
  type Draft,
  type PendingCode,
  type Proven,
  type SavedCard,
  type SignupPlan,
  type Social,
  type Step,
  VISITOR_KEPT,
  emptyDraft,
  forgetAll,
  isFree,
  keepDraft,
  keepPendingCode,
  keepProven,
  periodPrice,
  readDraft,
  readPendingCode,
  readProven,
} from './draft.ts';
import { type CameFromSearch, cameFrom } from './came-from.ts';
import { usePartnerAttribution } from './partner.ts';
import { Shell, StepHead } from './parts.tsx';
import { CardStep, CodeStep, IdentityStep, InUseStep, NameStep, PlanStep, VisitorLine, money } from './steps.tsx';

export interface SignUpSearch extends CameFromSearch {
  plan?: string;
  cycle?: string;
  identity?: string;
  id?: string;
  token?: string;
  failed?: string;
  next?: string;
}

const PROOF_KEPT_MS = 240_000;
const RESEND_AFTER_S = 30;
const SOCIAL: readonly Social[] = ['google', 'microsoft', 'apple'];
function withLook(url: string): string {
  if (!/^https?:\/\//i.test(url)) return url;
  const at = new URL(url);
  const page = document.querySelector('main') ?? document.documentElement;
  at.searchParams.set('theme', document.documentElement.classList.contains('dark') ? 'dark' : 'light');
  at.searchParams.set('terms', 'never');
  const accent = getComputedStyle(page).getPropertyValue('--accent').trim();
  if (/^#[0-9a-f]{6}$/i.test(accent)) at.searchParams.set('accent', accent);
  return at.toString();
}

type Prompt = NonNullable<ToolOutput<'accounts.signup.check'>['turnstile']>;

function useVisitorCheck(prompt: Prompt | null) {
  const slot = useRef<HTMLDivElement>(null);
  const kept = useRef<{ token: string; at: number } | null>(null);
  const running = useRef<Promise<string | undefined> | null>(null);
  const asking = useRef(false);
  const [state, setState] = useState<'idle' | 'checking' | 'asking' | 'failed'>('idle');
  const prove = (): Promise<string | undefined> => {
    if (!prompt || !slot.current) return Promise.resolve(undefined);
    if (running.current) return running.current;
    setState('checking');
    const run = proveVisitor(slot.current, prompt, undefined, 'interaction-only', () => {
      asking.current = true;
      setState('asking');
    }).then(
      (token) => {
        kept.current = { token, at: Date.now() };
        asking.current = false;
        setState('idle');
        return token;
      },
      () => {
        setState('failed');
        return undefined;
      },
    );
    running.current = run.finally(() => {
      running.current = null;
    });
    return running.current;
  };
  const fresh = () => kept.current !== null && Date.now() - kept.current.at < PROOF_KEPT_MS;
  return {
    slot,
    state,
    needed: prompt !== null,
    warm: () => {
      if (prompt && !fresh() && running.current === null) void prove();
    },
    retry: () => void prove(),
    take: async (): Promise<string | undefined | null> => {
      if (!prompt) return null;
      if (asking.current) slot.current?.scrollIntoView({ block: 'center', behavior: 'smooth' });
      const token = fresh() ? kept.current?.token : await prove();
      kept.current = null;
      return token;
    },
  };
}

export function GradualSignUp({ search }: { search: SignUpSearch }) {
  const { t, format, brand, prefs } = useApp();
  const client = useMemo(() => visitorClient(null, VISITOR_KEPT), []);
  const legal = useHostLegalLinks();
  const [open, setOpen] = useState<'checking' | 'open' | 'closed'>('checking');
  const [partnerCodes, setPartnerCodes] = useState(false);
  const [referralCode, setReferralCode] = useState('');
  const [discountCode, setDiscountCode] = useState('');
  const attribution = usePartnerAttribution(partnerCodes);
  const [from] = useState(() => cameFrom(search, search.identity !== undefined));
  const [plans, setPlans] = useState<SignupPlan[]>([]);
  const [fieldsUrl, setFieldsUrl] = useState<string | null | undefined>(undefined);
  const [wallets, setWallets] = useState<{ script: string; key: string } | null>(null);
  const [prompt, setPrompt] = useState<Prompt | null>(null);
  const [providers, setProviders] = useState<Social[]>([]);
  const [draft, setDraftState] = useState<Draft>(() => readDraft() ?? emptyDraft());
  const [resumable, setResumable] = useState(() => readDraft() !== null && readProven() === null && search.identity === undefined && readDraft()?.email !== null);
  const [proven, setProven] = useState<Proven | null>(() => readProven());
  const [pending, setPending] = useState<PendingCode | null>(() => readPendingCode());
  const [step, setStep] = useState<Step | 'loading'>('loading');
  const [offer, setOffer] = useState<ToolOutput<'accounts.signup.identity.check'>['offer']>(null);
  const [inUse, setInUse] = useState<{ email: string; signInAt: string | null } | null>(null);
  const [email, setEmail] = useState(() => readDraft()?.email ?? '');
  const [emailTouched, setEmailTouched] = useState(false);
  const [code, setCode] = useState('');
  const [codeError, setCodeError] = useState<string | null>(null);
  const [now, setNow] = useState(Date.now());
  const [busy, setBusy] = useState<null | 'send' | 'code' | 'card' | 'create' | 'social'>(null);
  const [problem, setProblem] = useState<Problem | null>(null);
  const [cardProblem, setCardProblem] = useState<string | null>(null);
  const [check, setCheck] = useState<string | null>(null);
  const [touched, setTouched] = useState<{ name?: boolean; business?: boolean }>({});
  const [addressEdited, setAddressEdited] = useState<string | null>(draft.address);
  const [editingAddress, setEditingAddress] = useState(false);
  const [domain, setDomain] = useState<string | null>(null);
  const [addressCheck, setAddressCheck] = useState<{ label: string; free: string | null; message: string | null } | null>(null);
  const [cardProvider, setCardProvider] = useState<string | null>(null);
  const [choosingCurrency, setChoosingCurrency] = useState(false);
  const [priceChanged, setPriceChanged] = useState(false);
  const frame = useRef<HTMLIFrameElement>(null);
  const checkFrame = useRef<HTMLIFrameElement>(null);
  const attempt = useRef<{ input: string; id: string } | null>(null);
  const visitor = useVisitorCheck(prompt);

  const setDraft = (change: (was: Draft) => Draft) =>
    setDraftState((was) => {
      const next = change(was);
      keepDraft(next);
      return next;
    });
  const remember = (next: Proven | null) => {
    keepProven(next);
    setProven(next);
  };
  const awaitCode = (next: PendingCode | null) => {
    keepPendingCode(next);
    setPending(next);
  };

  const urlPlan = search.plan?.toLowerCase();
  const plan = plans.find((p) => p.id === draft.planId) ?? null;
  const billingOff = open === 'open' && plans.length === 0;
  const cycle: Cycle = plan !== null && !isFree(plan) && plan.annualMonths !== null && draft.cycle === 'yearly' ? 'yearly' : 'monthly';
  const paid = plan !== null && !isFree(plan);
  const card = draft.card !== null && proven !== null && draft.email === proven.email ? draft.card : null;
  const address = addressEdited ?? suggested(draft.business);
  const currency = draft.currency ?? deviceCurrency();
  const zone = deviceTimeZone();

  const readPlans = async () => {
    const answer = await client.call('accounts.signup.check', { token: 'host', currency });
    const listed = ((answer.plans ?? []) as unknown as SignupPlan[]).filter((p) => isFree(p) || p.trialDays > 0);
    setPlans(listed);
    setPartnerCodes('partnerCodes' in answer && answer.partnerCodes === true);
    setPrompt(answer.turnstile ?? null);
    setFieldsUrl(answer.cardFields ? withCountry(answer.cardFields, deviceCountry() ?? browserRegion(navigator.language)) : null);
    setWallets(answer.wallets ?? null);
    setCardProvider(answer.cardProvider ?? null);
    return listed;
  };

  const nextAfterIdentity = (listed: SignupPlan[], d: Draft, who: Proven): Step => {
    if (listed.length === 0) return 'name';
    const chosen = listed.find((p) => p.id === d.planId);
    if (!chosen || isFree(chosen)) return 'plan';
    if (!(d.card !== null && d.email === who.email)) return 'card';
    return 'name';
  };

  const entered = async (who: Proven, listed: SignupPlan[]) => {
    const checked = await client.call('accounts.signup.identity.check', { identity: who.proof });
    if (checked.inUse) {
      remember(null);
      setInUse({ email: checked.email, signInAt: checked.signInAt });
      setStep('in-use');
      track('sign-up.failed', { plan: draft.planId ?? 'none', step: 'in-use' });
      return;
    }
    if (checked.offer === null && takingOver()) {
      forgetPage();
      toIdentity();
      setProblem({ message: t('signUpFlow.otherAddress'), fields: {}, until: null });
      return;
    }
    setOffer(checked.offer);
    remember(who);
    awaitCode(null);
    setResumable(false);
    const next: Draft = { ...draft, email: who.email, via: who.via, name: draft.name || who.name || '', business: draft.business || (checked.offer?.subAccount ?? ''), card: draft.email === who.email ? draft.card : null };
    keepDraft(next);
    setDraftState(next);
    setStep(nextAfterIdentity(listed, next, who));
  };

  const loaded = useRef<Promise<SignupPlan[]> | null>(null);
  useEffect(() => {
    let live = true;
    keepConnect(search.identity === undefined);
    keepNext(search.identity === undefined);
    loaded.current ??= readPlans();
    loaded.current.then(
      (listed) => {
        if (!live) return;
        setOpen('open');
        const asked = listed.find((p) => p.id === urlPlan);
        setDraft((was) => {
          const kept = listed.find((p) => p.id === was.planId);
          return {
            ...was,
            planId: asked?.id ?? kept?.id ?? null,
            fromSite: asked !== undefined ? !isFree(asked) : was.fromSite && kept !== undefined && !isFree(kept),
            cycle: asked ? (search.cycle === 'yearly' ? 'yearly' : 'monthly') : was.cycle,
          };
        });
        void client.call('accounts.workspace-address.check', {}).then(
          (answer) => live && setDomain(answer.domain),
          () => undefined,
        );
        void client.call('auth.signup-identity.providers', {}).then(
          (answer) => live && setProviders(answer.providers),
          () => undefined,
        );
      },
      (error: unknown) => live && setOpen(error instanceof ToolCallError && error.code === 'unauthenticated' ? 'closed' : 'open'),
    );
    return () => {
      live = false;
    };
  }, [client]);

  useEffect(() => {
    if (open !== 'open' || step !== 'loading') return;
    const listed = plans;
    if (search.identity !== undefined) {
      const provider = SOCIAL.find((p) => p === search.identity);
      const raw = new URLSearchParams(window.location.search);
      const id = raw.get('id');
      const token = raw.get('token');
      const keep = new URLSearchParams();
      if (urlPlan) keep.set('plan', urlPlan);
      if (search.cycle) keep.set('cycle', search.cycle);
      window.history.replaceState(null, '', `${window.location.pathname}${keep.size > 0 ? `?${keep.toString()}` : ''}`);
      if (provider === undefined || search.failed !== undefined || id === null || token === null) {
        setProblem({ message: t('signUpPage.socialFailed'), fields: {}, until: null });
        setStep('identity');
        return;
      }
      setBusy('social');
      void client
        .call('auth.signup-identity.read', { provider, code: `${id}:${token}` })
        .then(async (found) => {
          if (found.proof === null) {
            setProblem({ message: t('signUpFlow.unverified', { email: found.email }), fields: {}, until: null });
            setStep('identity');
            return;
          }
          await entered({ email: found.email, via: provider, proof: found.proof, name: found.name }, listed);
        })
        .catch((error: unknown) => {
          setProblem(problemOf(error, t('signUpPage.socialFailed')));
          setStep('identity');
        })
        .finally(() => setBusy(null));
      return;
    }
    if (proven !== null) {
      void entered(proven, listed).catch(() => {
        remember(null);
        setResumable(draft.email !== null);
        setStep('identity');
      });
      return;
    }
    if (pending !== null && pending.email === draft.email) {
      setStep('code');
      return;
    }
    setStep('identity');
  }, [open, step]);

  useEffect(() => {
    if (open === 'open') track('sign-up.viewed', { plan: draft.planId ?? 'none', cycle: draft.cycle });
  }, [open]);

  useEffect(() => {
    if (open === 'open' && step !== 'loading') track('sign-up.step', { step, plan: draft.planId ?? 'none' });
    if (step === 'identity' || step === 'card' || step === 'name' || step === 'code') visitor.warm();
  }, [open, step]);

  useEffect(() => {
    document.title = pageTitle(t('signUpPage.title'), brand.name);
  }, [t, brand.name]);

  useEffect(() => {
    if (step !== 'code') return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [step]);

  useEffect(() => {
    if (step !== 'name' || domain === null || !address) return;
    let live = true;
    const timer = window.setTimeout(() => {
      void (async () => {
        for (const candidate of [address, ...Array.from({ length: 8 }, (_, i) => `${address}-${i + 2}`)]) {
          try {
            const answer = await client.call('accounts.workspace-address.check', { workspaceAddress: candidate });
            if (!live) return;
            if (answer.available !== false) {
              setAddressCheck({ label: address, free: candidate, message: null });
              return;
            }
          } catch (error) {
            if (!live) return;
            const said = error instanceof ToolCallError ? error.fieldMessage('workspaceAddress') : null;
            setAddressCheck({ label: address, free: said === null ? address : null, message: said });
            return;
          }
        }
        if (live) setAddressCheck({ label: address, free: null, message: t('workspaceAddress.taken') });
      })();
    }, 350);
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, [step, domain, address]);

  const continueWith = async (provider: Social) => {
    track('sign-up.social-chosen', { provider });
    setBusy('social');
    setProblem(null);
    try {
      const started = await client.call('auth.signup-identity.start', { provider, ...from });
      window.location.assign(started.url);
    } catch (error) {
      setProblem(problemOf(error, t('signUpPage.socialFailed')));
      setBusy(null);
    }
  };

  const emailMissing = email.trim() === '' ? t('signUpPage.emailMissing') : isEmail(email) ? null : t('signUpPage.emailInvalid');

  const visitorRefused = (error: unknown): boolean => {
    if (!(error instanceof ToolCallError) || error.fieldMessage('turnstile') === null) return false;
    setProblem({ message: t('signUp.visitorCheckFailed'), fields: {}, until: null });
    visitor.retry();
    return true;
  };

  const sendCode = async (to: string) => {
    setBusy('send');
    setProblem(null);
    setCodeError(null);
    try {
      const token = await visitor.take();
      if (token === undefined) return;
      const sent = await client.call('accounts.signup.email-code.send', { email: to, language: prefs.locale }, newOperationId(), token ?? undefined);
      awaitCode({ email: sent.email, challenge: sent.challenge, sentAt: Date.now() });
      setNow(Date.now());
      setDraft((was) => ({ ...was, email: sent.email, via: 'email', card: was.email === sent.email ? was.card : null }));
      setCode('');
      setStep('code');
    } catch (error) {
      if (!visitorRefused(error)) setProblem(problemOf(error, t('signIn.failedDescription')));
    } finally {
      setBusy(null);
      visitor.warm();
    }
  };

  const submitEmail = () => {
    setEmailTouched(true);
    if (emailMissing !== null) {
      document.getElementById('sign-up-email')?.focus();
      return;
    }
    void sendCode(email.trim());
  };

  const verify = async (typed: string) => {
    if (!pending || busy === 'code') return;
    setBusy('code');
    setCodeError(null);
    try {
      const done = await client.call('accounts.signup.email-code.verify', { challenge: pending.challenge, code: typed });
      await entered({ email: done.email, via: 'email', proof: done.proof, name: null }, plans);
    } catch (error) {
      const said = error instanceof ToolCallError ? (error.fieldMessage('code') ?? error.fieldMessage('challenge')) : null;
      setCodeError(said ?? problemOf(error, t('signIn.failedDescription')).message);
      setCode('');
    } finally {
      setBusy(null);
    }
  };

  const toIdentity = () => {
    awaitCode(null);
    remember(null);
    setCode('');
    setCodeError(null);
    setProblem(null);
    setStep('identity');
  };

  const restart = () => {
    forgetAll();
    const asked = plans.find((p) => p.id === urlPlan);
    setDraftState({ ...emptyDraft(), planId: asked?.id ?? null, fromSite: asked !== undefined && !isFree(asked) });
    setEmail('');
    setResumable(false);
    setAddressEdited(null);
    toIdentity();
  };

  const resume = () => {
    if (draft.via !== null && draft.via !== 'email') void continueWith(draft.via);
    else if (draft.email) void sendCode(draft.email);
  };

  const saveCard = async (token: string) => {
    if (!proven || !plan) return;
    setBusy('card');
    setCardProblem(null);
    setProblem(null);
    try {
      const run = async () => {
        const visitorToken = await visitor.take();
        if (visitorToken === undefined) return null;
        return client.call('accounts.signup.card', { identity: proven.proof, paymentMethodToken: token }, newOperationId(), visitorToken ?? undefined);
      };
      let saved = await run();
      if (saved?.status === 'check' && saved.check) {
        const over = bankCheckOver(checkFrame);
        setCheck(saved.check.url);
        const result = await over;
        setCheck(null);
        if (!result.ok) {
          setCardProblem(result.message ?? t('account.billing.card.checkFailed'));
          track('sign-up.failed', { plan: plan.id, step: 'check' });
          return;
        }
        saved = await run();
      }
      if (saved?.status !== 'saved' || !saved.card || !saved.cardTicket) return;
      const kept: SavedCard = { ...saved.card, ticket: saved.cardTicket };
      setDraft((was) => ({ ...was, card: kept, email: proven.email }));
      track('sign-up.card-entered', { plan: plan.id });
      setStep('name');
    } catch (error) {
      if (visitorRefused(error)) return;
      if (error instanceof ToolCallError && error.fieldMessage('identity') !== null) return lostIdentity();
      setCardProblem(error instanceof ToolCallError ? (error.fieldMessage('paymentMethodToken') ?? error.message) : t('account.billing.card.silent'));
      track('sign-up.failed', { plan: plan.id, step: 'card' });
    } finally {
      setBusy(null);
      visitor.warm();
    }
  };

  const submitCard = async () => {
    setCardProblem(null);
    let token: string;
    try {
      setBusy('card');
      token = await tokenizeCard(frame.current, t('account.billing.card.silent'));
    } catch (caught) {
      setCardProblem(errorOf(caught).message);
      setBusy(null);
      return;
    }
    await saveCard(token);
  };

  const lostIdentity = () => {
    remember(null);
    setResumable(true);
    setProblem({ message: t('signUpFlow.signInAgain'), fields: {}, until: null });
    setStep('identity');
  };

  const nameMissing = proven?.name ? null : draft.name.trim() === '' ? t('signUpPage.nameMissing') : null;
  const businessMissing = draft.business.trim() === '' ? t('signUpPage.businessMissing') : null;
  const askName = !proven?.name;
  const addressTaken = domain !== null && address !== '' && addressCheck?.label === address && addressCheck.free === null && addressCheck.message !== null;
  const chosenAddress = addressCheck?.label === address && addressCheck.free !== null ? addressCheck.free : address;

  const create = async () => {
    if (!proven) return lostIdentity();
    setTouched({ name: true, business: true });
    if (nameMissing !== null || businessMissing !== null) {
      document.getElementById(nameMissing !== null && askName ? 'sign-up-name' : 'sign-up-business')?.focus();
      return;
    }
    if (addressTaken || (domain !== null && address === '')) {
      setEditingAddress(true);
      return;
    }
    const country = deviceCountry();
    const chosen = plan !== null && !billingOff ? plan : null;
    if (chosen !== null && !isFree(chosen) && card === null) {
      setStep('card');
      return;
    }
    const input = {
      name: (proven.name ?? draft.name).trim() || draft.name.trim(),
      accountName: draft.business.trim(),
      email: proven.email,
      identity: proven.proof,
      acceptTerms: true,
      ...(offer === null ? {} : { kind: 'single-business' as const }),
      ...from,
      ...(partnerCodes ? attribution : {}),
      ...(partnerCodes && referralCode.trim() ? { referralCode: referralCode.trim() } : {}),
      ...(partnerCodes && discountCode.trim() ? { discountCode: discountCode.trim() } : {}),
      ...(domain !== null && chosenAddress ? { workspaceAddress: chosenAddress } : {}),
      ...(chosen === null ? {} : { planId: chosen.id, interval: cycle === 'yearly' ? ('year' as const) : ('month' as const), acceptedPriceMicros: periodPrice(chosen, cycle) }),
      ...(chosen !== null && !isFree(chosen) && card ? { cardTicket: card.ticket } : {}),
      currency,
      ...(isNamedTimeZone(zone) ? { timeZone: zone } : {}),
      ...(country ? { country } : {}),
      language: languageOwner() === '' ? SOURCE_LOCALE : prefs.locale,
    };
    setBusy('create');
    setProblem(null);
    try {
      const token = await visitor.take();
      if (token === undefined) return;
      const snapshot = JSON.stringify(input);
      if (attempt.current?.input !== snapshot) attempt.current = { input: snapshot, id: newOperationId() };
      const made = await client.call('accounts.signup.create', input, attempt.current.id, token ?? undefined);
      if (made.status === 'created' && made.next) {
        track('sign-up.account-created', { plan: chosen?.id ?? 'none', cycle, trial: chosen !== null && !isFree(chosen) });
        forgetAll();
        if (partnerCodes) {
          try {
            window.sessionStorage.removeItem('partner.visits.v1');
            for (const kind of ['referral', 'recruit']) {
              document.cookie = '__Host-madops-' + kind + '=; Path=/; Max-Age=0; Secure; SameSite=Lax';
            }
          } catch {}
        }
        window.location.assign(askingFor(withKept(made.next), prefs.locale));
        return;
      }
      setInUse({ email: made.email, signInAt: null });
      setStep('in-use');
    } catch (error) {
      if (error instanceof ToolCallError && error.code !== 'network') attempt.current = null;
      if (visitorRefused(error)) return;
      if (error instanceof ToolCallError && error.fieldMessage('identity') !== null) return lostIdentity();
      if (error instanceof ToolCallError && error.fieldMessage('acceptedPriceMicros') !== null) {
        await readPlans().catch(() => undefined);
        setPriceChanged(true);
        track('sign-up.failed', { plan: chosen?.id ?? 'none', step: 'price' });
      } else if (error instanceof ToolCallError && error.fieldMessage('cardTicket') !== null) {
        setDraft((was) => ({ ...was, card: null }));
        setCardProblem(error.fieldMessage('cardTicket'));
        setStep('card');
      } else if (error instanceof ToolCallError && error.fieldMessage('workspaceAddress') !== null) {
        setEditingAddress(true);
        setAddressCheck({ label: address, free: null, message: error.fieldMessage('workspaceAddress') });
      } else {
        setProblem(problemOf(error, t('signIn.failedDescription')));
        track('sign-up.failed', { plan: chosen?.id ?? 'none', step: 'form' });
      }
    } finally {
      setBusy(null);
      visitor.warm();
    }
  };

  const legalLink = (href: string | null | undefined, words: string, testId: string): ReactNode =>
    href ? (
      <a key={testId} href={href} target="_blank" rel="noreferrer noopener" className="text-text-secondary underline decoration-border-strong underline-offset-2 hover:text-text hover:decoration-text" data-testid={testId}>
        {words}
      </a>
    ) : (
      <span key={testId}>{words}</span>
    );
  const withLinks = (text: string): ReactNode[] =>
    text.split(/(\{terms\}|\{privacy\})/).map((part) => (part === '{terms}' ? legalLink(legal?.termsUrl, t('signUpPage.terms'), 'sign-up-terms') : part === '{privacy}' ? legalLink(legal?.privacyUrl, t('signUpPage.privacy'), 'sign-up-privacy') : part));

  const general = problem !== null ? <ProblemNotice problem={problem} seconds={0} /> : null;
  const footer = (
    <>
      {visitor.state === 'failed' || visitor.state === 'asking' ? (
        <div className="pt-3">
          <VisitorLine state={visitor.state} onRetry={visitor.retry} />
        </div>
      ) : null}
      {general ? <div className="pt-3">{general}</div> : null}
    </>
  );
  const slot = <div ref={visitor.slot} className="pt-3 empty:hidden" data-testid="sign-up-visitor-check" />;

  if (open === 'closed') {
    return (
      <Shell signIn={false}>
        <section className="step-in flex flex-col" data-testid="sign-up-closed">
          <StepHead title={t('signUp.closed')} lead={t('signUp.notHere')} testId="sign-up-closed-title" />
          <Button asChild variant="primary" size="lg" className="w-full text-message">
            <a href="/sign-in">{t('signUp.signIn')}</a>
          </Button>
        </section>
      </Shell>
    );
  }

  const steps: Step[] = ['identity', ...(billingOff || draft.fromSite ? [] : (['plan'] as Step[])), ...(paid || (plan === null && !billingOff) ? (['card'] as Step[]) : []), 'name'];

  if (open === 'checking' || step === 'loading') {
    return (
      <Shell>
        <div className="flex flex-col gap-4" aria-busy="true" data-testid="sign-up-loading">
          <Skeleton className="h-7 w-2/3" />
          <Skeleton className="h-5 w-full" />
          <Skeleton className="mt-6 h-10 w-full" />
          <Skeleton className="h-10 w-full" />
        </div>
        {slot}
      </Shell>
    );
  }

  const priceNotice =
    priceChanged && plan && !isFree(plan) ? (
      <Notice tone="warning" title={t('signUpPage.priceChanged')} description={t('signUpPage.priceChangedBody', { plan: plan.name, price: money(format, periodPrice(plan, cycle), plan.price.currency) })} data-testid="sign-up-price-changed" />
    ) : null;

  let body: ReactNode;
  if (step === 'identity') {
    const providerNames: Record<Social, string> = { google: t('signIn.google'), microsoft: t('signIn.microsoft'), apple: t('signIn.apple') };
    const viaWords = draft.via === null || draft.via === 'email' ? t('signUpFlow.resumeEmail') : t('signUpPage.continueWith', { provider: providerNames[draft.via] });
    body = (
      <IdentityStep
        providers={providers}
        email={email}
        onEmail={(value) => {
          setEmail(value);
          setProblem(null);
        }}
        emailError={emailTouched ? emailMissing : null}
        busy={busy !== null}
        onSocial={(p) => void continueWith(p)}
        onSubmit={submitEmail}
        resume={resumable && draft.email ? { email: draft.email, via: viaWords, onContinue: resume, onRestart: restart } : null}
        legal={withLinks(t('signUpFlow.legal'))}
        footer={footer}
      />
    );
  } else if (step === 'code' && pending) {
    body = (
      <CodeStep
        email={pending.email}
        code={code}
        onCode={(value) => {
          setCode(value);
          if (codeError) setCodeError(null);
        }}
        onComplete={(typed) => void verify(typed)}
        error={codeError}
        busy={busy === 'code'}
        resendIn={Math.max(0, RESEND_AFTER_S - Math.floor((now - pending.sentAt) / 1000))}
        onResend={() => void sendCode(pending.email)}
        onChangeEmail={toIdentity}
        footer={footer}
      />
    );
  } else if (step === 'in-use' && inUse) {
    body = <InUseStep signInAt={inUse.signInAt} onOther={toIdentity} />;
  } else if (step === 'plan') {
    body = (
      <PlanStep
        plans={plans}
        planId={draft.planId ?? plans.find((p) => p.id === 'agency')?.id ?? plans.at(-1)?.id ?? null}
        cycle={draft.cycle}
        onPlan={(id) => {
          setDraft((was) => ({ ...was, planId: id }));
          setPriceChanged(false);
        }}
        onCycle={(c) => setDraft((was) => ({ ...was, cycle: c }))}
        onContinue={() => {
          const id = draft.planId ?? plans.find((p) => p.id === 'agency')?.id ?? plans.at(-1)?.id ?? null;
          const chosen = plans.find((p) => p.id === id);
          if (!chosen) return;
          setDraft((was) => ({ ...was, planId: chosen.id, fromSite: false }));
          setStep(isFree(chosen) ? 'name' : 'card');
        }}
        onBack={toIdentity}
      />
    );
  } else if (step === 'card' && plan && paid) {
    body = (
      <CardStep
        plan={plan}
        cycle={cycle}
        fieldsUrl={fieldsUrl ? withLook(fieldsUrl) : fieldsUrl}
        frame={frame}
        checkFrame={checkFrame}
        check={check}
        saved={card}
        wallets={wallets}
        busy={busy === 'card'}
        problem={cardProblem}
        stripe={cardProvider === 'stripe'}
        onSubmit={() => void submitCard()}
        onWallet={saveCard}
        onWalletProblem={setCardProblem}
        onUseSaved={() => setStep('name')}
        onReplace={() => setDraft((was) => ({ ...was, card: null }))}
        onBack={steps.includes('plan') ? () => setStep('plan') : null}
        footer={footer}
      />
    );
  } else {
    const label = address;
    body = (
      <NameStep
        askName={askName}
        partnerCodes={partnerCodes ? {
          referralCode,
          onReferral: value => { setReferralCode(value); setProblem(null); },
          referralError: problem?.fields['referralCode'] ?? null,
          discountCode,
          onDiscount: value => { setDiscountCode(value); setProblem(null); },
          discountError: problem?.fields['discountCode'] ?? null,
        } : null}
        name={draft.name}
        onName={(value) => setDraft((was) => ({ ...was, name: value }))}
        nameError={touched.name ? nameMissing : (problem?.fields['name'] ?? null)}
        business={draft.business}
        onBusiness={(value) => {
          setDraft((was) => ({ ...was, business: value }));
          setProblem(null);
        }}
        businessError={touched.business ? businessMissing : (problem?.fields['accountName'] ?? null)}
        address={{
          label,
          shown: chosenAddress,
          domain,
          editing: editingAddress,
          status: addressCheck?.label !== label ? null : addressCheck.message !== null ? addressCheck.message : addressCheck.free === label ? t('workspaceAddress.available') : addressCheck.free !== null ? t('signUpFlow.addressNext', { address: addressCheck.free }) : null,
          taken: addressTaken,
          error: null,
          onEdit: () => setEditingAddress(true),
          onChange: (value) => {
            const next = value.toLowerCase();
            setAddressEdited(next);
            setDraft((was) => ({ ...was, address: next }));
          },
        }}
        currency={{
          code: currency,
          choosing: choosingCurrency,
          onChoose: () => setChoosingCurrency(true),
          onChange: (code) => setDraft((was) => ({ ...was, currency: code })),
        }}
        busy={busy === 'create'}
        priceNotice={priceNotice}
        problem={null}
        submitLabel={busy === 'create' ? t('signUpPage.working') : priceChanged && plan && !isFree(plan) ? t('signUpFlow.createAt', { price: money(format, periodPrice(plan, cycle), plan.price.currency) }) : t('signUpFlow.create')}
        onSubmit={() => void create()}
        onBack={billingOff ? null : () => setStep(paid ? 'card' : steps.includes('plan') ? 'plan' : 'identity')}
        footer={footer}
      />
    );
  }

  return (
    <Shell>
      {body}
      {slot}
    </Shell>
  );
}
