// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { currencyDisplay } from '@mados/shared/money';
import { Button } from '@mados/ui';
import { AlertCircle, ArrowUp, Check, ChevronDown, ChevronUp, Circle, Sparkles, Square } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useApi } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { Canvas } from './canvas-frame.ts';

interface Scope { projectId: string; pageId: string }
interface Amount { amountMicros: number; currency: string }
interface Work extends Scope {
  id: string;
  revision: number;
  baseVersion: number;
  created: number;
  updated: number;
  status: string;
  cost: Amount;
  budget: Amount;
  continuation?: Amount;
  browserUnavailable?: boolean;
  limit: number;
  target: string;
  issues: string[];
  auto: boolean;
  question?: {question: string; options?: string[]};
  message?: string;
}
interface Step { seq: number; label: string; type: string; status: string; revision: number; target?: string }
interface Stream { work: Work | null; events: Step[] }
interface Inspection { work: Work; canvas: Canvas; screens?: { width: number; jpeg: string }[] }
type Action = 'stop' | 'steer' | 'continue' | 'fix' | 'discard' | 'accept';

export function useSiteWork(scope: Scope, linked: string | undefined, enabled: boolean, report: (reason: unknown) => void) {
  const api = useApi();
  const [work, update] = useState<Work>();
  const [steps, replay] = useState<Step[]>([]);
  const [preview, show] = useState<Inspection>();
  const [draft, original] = useState(false);
  const [offline, disconnected] = useState(false);
  const active = work?.id;
  const generation = useRef(0);
  const [epoch, next] = useState(0);
  const link = useRef(linked);
  useEffect(() => {
    if (!enabled) return;
    let closed = false;
    let timer = 0;
    let after = 0;
    let shown = -1;
    let status = '';
    const token = generation.current;
    const stale = () => closed || token !== generation.current;
    const follow = async () => {
      let delay = 5000;
      try {
        const {work: current, events} = await api.callNamed<Stream>('sites.work.events', {...scope, workId: active ?? link.current, after});
        if (stale()) return;
        disconnected(false);
        if (!current || current.status === 'accepted' || current.status === 'discarded') {
          if (current) link.current = undefined;
          update(undefined); replay([]); show(undefined);
          return;
        }
        delay = current.status === 'running' ? 950 : 3000;
        update(current);
        if (events.length) {
          if (!after) replay(events); else replay(prev => [...prev, ...events]);
          after = events.at(-1)?.seq ?? after;
        }
        if (current.revision > 0 && (shown !== current.revision || (current.status === 'ready' && status !== 'ready'))) {
          const result = await api.callNamed<Inspection>('sites.work.inspect', {projectId: scope.projectId, workId: current.id});
          if (stale()) return;
          shown = result.work.revision;
          status = result.work.status;
          show(result);
        }
      } catch (e) {
        if (!stale() && (active || link.current)) {
          disconnected(true);
          if (!active) { link.current = undefined; report(e); }
        }
      } finally {
        if (!stale()) timer = window.setTimeout(() => void follow(), delay);
      }
    };
    void follow();
    return () => { closed = true; window.clearTimeout(timer); };
  }, [api, scope, active, enabled, epoch, report]);

  const change = (w?: Work) => {
    generation.current++;
    link.current = undefined;
    next(n => n + 1);
    if (!w || ['accepted','discarded'].includes(w.status)) {
      update(undefined); show(undefined); replay([]); original(false);
    } else update(w);
  };
  const control = async (action: Action, message?: string) => {
    if (!work) return;
    const result = await api.callNamed<{work: Work}>('sites.work.control', {projectId: scope.projectId, workId: work.id, expectedRevision: work.revision, action, message});
    change(result.work);
  };
  const start = async (goal: string, expectedVersion: number, target?: string) => {
    if (work) return control(work.status === 'running' ? 'steer' : 'continue', goal);
    const result = await api.callNamed<{work: Work}>('sites.work.open', {...scope, expectedVersion, goal, target});
    original(false);
    change(result.work);
  };
  return { work, steps, preview, start, control, draft, original, offline };
}

export function RunMeter({created, updated, running, cost}: {
  created: number;
  updated: number;
  running: boolean;
  cost: Amount | undefined;
}) {
  const { prefs, t } = useApp();
  const [clock, now] = useState(() => Math.max(updated, Date.now()));
  useEffect(() => {
    if (!running) return;
    const start = performance.now();
    const base = Math.max(updated, Date.now());
    const timer = window.setInterval(() => now(base + performance.now() - start), 1000);
    return () => window.clearInterval(timer);
  }, [running, updated]);
  const seconds = Math.max(0, Math.floor(((running ? Math.max(updated, clock) : updated) - created) / 1000));
  const time = Math.floor(seconds / 60) + ':' + String(seconds % 60).padStart(2, '0');
  const amount = cost && new Intl.NumberFormat(prefs.locale, {
    style: 'currency', currency: cost.currency, currencyDisplay: currencyDisplay(prefs.locale, cost.currency), maximumFractionDigits: 6,
  }).format(cost.amountMicros / 1_000_000);
  return <small data-testid="run-meter" title={t('sites.canvas.meter')}>{time}{amount && ' · ' + amount}</small>;
}

export function WorkStrip({state, compact, busy, onAction, onSwap}: {
  state: ReturnType<typeof useSiteWork>;
  compact: boolean;
  busy: boolean;
  onAction: (action: Action, message?: string) => void;
  onSwap: () => void;
}) {
  const { t, format } = useApp();
  const [input, type] = useState('');
  const [expanded, expand] = useState(true);
  const {work, steps, draft, preview, offline} = state;
  const running = work?.status === 'running';
  if (!work) return null;
  const ready = work.status === 'ready';
  const failed = work.status === 'blocked';
  const paused = work.status === 'paused_budget';
  const cost = (v: Amount) => format.micros(v.amountMicros, v.currency);
  const title = offline ? t('sites.canvas.offline') : ready ? t('sites.canvas.readyReview') : failed ? t('sites.canvas.problem') : paused ? t('sites.canvas.budget') : work.status === 'stopped' ? t('sites.canvas.stopped') : work.question ? t('sites.canvas.input') : work.auto ? t('sites.canvas.working') : t('sites.canvas.private');
  const list = steps.filter((s, i) => s.type !== 'response' || i === steps.length - 1).filter((s,i,a) => s.type !== 'waiting' || i === a.length - 1);
  const details = expanded && !compact;
  const submit = (text: string) => { onAction(running ? 'steer' : failed ? 'fix' : 'continue', text || undefined); type(''); };
  return <section className={'site-work' + (compact ? ' compact' : '')} data-testid="site-work" data-status={work.status}>
    <nav>
      <button className="site-progress" aria-expanded={details} onClick={() => { if (compact) onSwap(); expand(!details); }}>
        {failed ? <AlertCircle size={16}/> : <Sparkles size={16}/>}
        <strong aria-live="polite">{title}</strong>
        {details ? <ChevronDown size={14}/> : <ChevronUp size={14}/>}
      </button>
      <RunMeter created={work.created} updated={work.updated} running={running} cost={work.cost}/>
      {running && <button onClick={() => onAction('stop')} disabled={busy}><Square size={11} fill="currentColor"/>{t('sites.canvas.stop')}</button>}
    </nav>
    {details && <>
      <div className="site-steps" aria-label={t('sites.canvas.steps')}>
        {list.slice(-4).map(step => <div key={step.seq}>
          {step.status === 'blocked' || step.type === 'issues' ? <AlertCircle size={13}/> : running && step === list.at(-1) ? <Circle size={12}/> : <Check size={13}/>}
          <span>{step.label}</span>
        </div>)}
      </div>
      {(ready || failed || paused) && work.message && <p>{work.message}</p>}
      {work.issues.slice(0,2).map(issue => <p key={issue}>{issue}</p>)}
      {paused && <p>{t('sites.canvas.moreRounds',{cost: cost(work.continuation ?? work.budget)})}</p>}
      {work.question && <div><p>{work.question.question}</p>{work.question.options?.map(option => <button key={option} disabled={busy} onClick={() => submit(option)}>{option}</button>)}</div>}
      {ready && preview?.screens && <details><summary>{t('sites.canvas.checks')}</summary>
        <div className="site-views">{preview.screens.map(view => <img key={view.width} src={'data:image/jpeg;base64,' + view.jpeg} alt={t(view.width === 390 ? 'sites.canvas.phone' : 'sites.canvas.desktop')}/>)}</div>
      </details>}
      {(running || work.question || (work.auto && !paused && !work.browserUnavailable)) && <form onSubmit={e => { e.preventDefault(); if(input.trim()) submit(input); }}>
        <input value={input} maxLength={4000} placeholder={t(work.question ? 'sites.canvas.reply' : 'sites.canvas.direction')} onChange={e => type(e.target.value)}/>
        <button type="submit" disabled={busy || !input.trim()} aria-label={t('sites.canvas.send')}><ArrowUp size={16}/></button>
      </form>}
      <div className="site-row">
        <button onClick={onSwap}>{t(draft ? 'sites.canvas.changes' : 'sites.canvas.editDraft')}</button>
        {!running && <button disabled={busy} onClick={() => onAction('discard')}>{t('sites.canvas.discard')}</button>}
        {ready ? <Button variant="primary" disabled={busy || !work.revision || work.revision !== preview?.work.revision} onClick={() => onAction('accept')}>{t('sites.canvas.accept')}</Button> :
          !running && !work.question && work.auto && <Button variant="primary" disabled={busy} onClick={() => submit(work.browserUnavailable ? '' : input)}>{t(work.browserUnavailable ? 'sites.canvas.retryChecks' : failed ? (work.issues.length ? 'sites.canvas.fix' : 'sites.canvas.tryAgain') : 'sites.canvas.continue')}</Button>}
      </div>
    </>}
  </section>;
}
