// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input } from '@mados/ui';
import { Phone } from 'lucide-react';
import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { errorOf, useAct, type Money } from '../../money/common.tsx';
import type { LiveAgent, LogEntry } from '../types.ts';
import { Bubbles, Duration, type Said } from './bubbles.tsx';
import { changesOf, chosenOf, minutePrice, modelOf, namesOf, partsOf, setupOf, withParts, type Catalogue, type Chosen, type Parts, type Setup } from './catalogue.ts';
import { useBuilder } from './drafts.ts';
import { VOICE_READS } from './section.tsx';
import { LiveTest, lookupOf, noteOf, saidAndDone, type LiveCall } from './test-live.tsx';
import { TestResults, useSetupWords, useTestRuns, type TestRun } from './test-results.tsx';
import { micProblem, microphoneAllowed, openMicrophone, openRoom, type Running, type TestRoom } from './test-room.ts';
import { Timeline, ToolCalls } from './versions-log.tsx';
import { useVoiceCatalogue, VoicePickers } from './voice-mode.tsx';

type Direction = 'inbound' | 'outbound';

type Phase = 'idle' | 'starting' | 'live' | 'ended' | 'failed' | 'ringing';

type Heard = Said & { id: string };

export function Segmented<V extends string>({ label, value, options, onChange, disabled = false, testId }: { label: string; value: V; options: readonly { value: V; label: ReactNode }[]; onChange: (next: V) => void; disabled?: boolean; testId: string }) {
  return (
    <div className="flex gap-0.5 rounded-md bg-surface-subtle p-0.5" role="radiogroup" aria-label={label}>
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          role="radio"
          aria-checked={value === o.value}
          disabled={disabled}
          onClick={() => onChange(o.value)}
          className={`h-control-sm flex-1 rounded-sm px-2.5 text-small-medium disabled:opacity-60 ${value === o.value ? 'bg-surface text-text shadow-selected-tab' : 'text-text-secondary hover:text-text'}`}
          data-testid={`${testId}-${o.value}`}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}

function ran(setup: Setup, running: Running | null, catalogue: Catalogue): Setup {
  if (!running) return setup;
  const nameOf = namesOf(catalogue);
  const talks = running.talks ? nameOf(running.talks) : setup.talks;
  const thinks = running.thinks ? nameOf(running.thinks) : talks === setup.talks ? setup.thinks : null;
  return { ...setup, talks, thinks, thinking: running.thinking ?? setup.thinking };
}

const repliesOf = (entry: LogEntry) => (entry.timeline ?? []).flatMap((line) => (line.kind === 'turn' && line.latencyMs !== undefined ? [line.latencyMs] : []));

const metMachine = (entry: LogEntry) => (entry.timeline ?? []).some((line) => line.tool === 'answering-machine-detection');

const pickedUp = (entry: LogEntry) => entry.transcript.length > 0 || metMachine(entry) || (entry.timeline ?? []).some((line) => line.kind === 'turn' || line.tool === 'opening');

export function VoiceTest({ agent, contact, testingAs, onRunning }: { agent: LiveAgent; contact: () => Promise<string>; testingAs: ReactNode; onRunning: (running: boolean) => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const act = useAct();
  const { saveScreen } = useBuilder();
  const words = useSetupWords();
  const [runs, changeRuns] = useTestRuns(agent.id);
  const [where, setWhere] = useState<'browser' | 'phone'>('browser');
  const [picked, setDirection] = useState<Direction | undefined>(agent.voice?.testDirection);
  const direction = picked ?? (agent.voice?.on ? 'inbound' : 'outbound');
  const [phone, setPhone] = useState('');
  const [tried, setTried] = useState<Chosen | null>(null);
  const catalogue = useVoiceCatalogue(agent.id, tried);
  const [choosing, setChoosing] = useState(false);
  const [entryId, setEntryId] = useState<string | null>(null);
  const [phase, setPhase] = useState<Phase>('idle');
  const [problem, setProblem] = useState<string | null>(null);
  const [call, setCall] = useState<LiveCall | null>(null);
  const [heard, setHeard] = useState<Heard[]>([]);
  const [running, setRunning] = useState<Running | null>(null);
  const [price, setPrice] = useState<Money | null>(null);
  const [seconds, setSeconds] = useState<number | null>(null);
  const [details, setDetails] = useState(false);
  const [saving, setSaving] = useState(false);
  const attempt = useRef(0);
  const room = useRef<TestRoom | null>(null);

  const language = agent.voice?.languages[0] ?? '';
  const saved = useMemo(() => (catalogue ? chosenOf(agent.voice, catalogue) : null), [agent.voice, catalogue]);
  const now = tried ?? saved;
  const setup = catalogue && now ? setupOf(catalogue, now) : null;
  const parts = useMemo(() => (catalogue && now ? partsOf(catalogue, now) : null), [catalogue, now]);
  const savedParts = useMemo(() => (catalogue && saved ? partsOf(catalogue, saved) : null), [catalogue, saved]);
  const shown = setup && catalogue ? ran(setup, running, catalogue) : null;

  const log = useToolQuery('live-ai-agents.log.get', entryId ? { id: entryId } : null);
  const entry: LogEntry | null = log.data ?? null;
  const { refresh } = log;
  const settled = entry?.endedAt != null;
  const calls = useToolQuery('calls.list', phase === 'ringing' && entry?.contactId ? { contactId: entry.contactId, limit: 5 } : null);
  const { refresh: refreshCalls } = calls;
  const onPhone = calls.data?.calls.find((c) => c.id === entry?.callId);
  const answeredAt = onPhone?.answeredAt ?? null;
  const reached = answeredAt !== null || (entry !== null && pickedUp(entry));
  const unreached = !reached && (onPhone ? onPhone.endedAt !== null : settled && (entry.callId === null || calls.data !== undefined || calls.error !== null));
  useEffect(() => {
    if (entryId === null || (phase !== 'live' && phase !== 'ringing' && (phase !== 'ended' || settled))) return;
    const every = window.setInterval(() => {
      void refresh();
      void refreshCalls();
    }, 2_000);
    return () => window.clearInterval(every);
  }, [entryId, phase, settled, refresh, refreshCalls]);

  useEffect(
    () => () => {
      attempt.current++;
      room.current?.hangUp();
      room.current = null;
    },
    [],
  );

  const inCall = phase === 'live' || phase === 'ringing';
  useEffect(() => {
    onRunning(inCall);
    return () => onRunning(false);
  }, [inCall, onRunning]);

  useEffect(() => {
    if (phase !== 'ended' || !entry?.endedAt || !entry.ran || !catalogue) return;
    const { pricePerMinute, ...voice } = entry.ran;
    const chosen = chosenOf({ languages: [language], ...voice }, catalogue);
    const run: TestRun = { id: entry.id, parts: partsOf(catalogue, chosen), setup: { ...setupOf(catalogue, chosen), price: pricePerMinute }, replies: repliesOf(entry), voicemail: metMachine(entry) };
    changeRuns((all) => [run, ...all.filter((r) => r.id !== run.id)]);
  }, [phase, entry, catalogue, language, changeRuns]);
  useEffect(() => {
    if (phase !== 'ringing' || !entry) return;
    if (reached && entry.endedAt) {
      setPhase('ended');
      setSeconds(Math.max(1, Math.round((Date.parse(entry.endedAt) - Date.parse(answeredAt ?? entry.startedAt)) / 1000)));
    } else if (unreached) {
      setPhase('failed');
      setProblem(t('ai.agent.test.call.notReached', { reason: entry.summary ?? t('ai.agent.test.call.noAnswer') }));
    }
  }, [phase, entry, answeredAt, reached, unreached, t]);

  const failed = (words: string) => {
    setPhase('failed');
    setProblem(words);
  };

  const start = async () => {
    const mine = ++attempt.current;
    const stale = () => attempt.current !== mine;
    const changes = parts && savedParts ? changesOf(savedParts, parts) : {};
    const voice = Object.keys(changes).length > 0 ? { voice: changes } : {};
    const savedFirst = async () => {
      const refused = await saveScreen('draft');
      if (refused !== null && !stale()) failed(t('ai.agent.test.call.couldNot', { reason: refused }));
      return refused === null && !stale();
    };
    setProblem(null);
    setDetails(false);
    setChoosing(false);
    setEntryId(null);
    setHeard([]);
    setRunning(null);
    setPrice(null);
    setSeconds(null);
    setPhase('starting');
    if (where === 'phone') {
      try {
        if (!(await savedFirst())) return;
        const { data: { contact: me } } = await api.change('contacts.upsert', { phone: phone.trim() });
        const { data } = await api.change('live-ai-agents.test', { id: agent.id, contactId: me.id, mode: 'voice', direction, onPhone: true, ...voice });
        if (stale()) return;
        setEntryId(data.logEntryId);
        setPhase('ringing');
      } catch (caught) {
        if (!stale()) failed(t('ai.agent.test.call.couldNot', { reason: errorOf(caught).message }));
      }
      return;
    }
    const opening = openMicrophone();
    opening.catch(() => undefined);
    const drop = () => void opening.then((track) => track.stop(), () => undefined);
    try {
      if (!(await savedFirst())) return drop();
      if (!(await microphoneAllowed())) await opening;
      const contactId = await contact();
      if (stale()) return drop();
      const { data } = await api.change('live-ai-agents.test', { id: agent.id, contactId, mode: 'voice', direction, ...voice });
      if (stale()) return drop();
      const microphone = await opening;
      setEntryId(data.logEntryId);
      if (!data.room?.url) {
        drop();
        return failed(t('ai.agent.test.call.noRooms'));
      }
      const perMinute = data.pricePerMinute ?? setup?.price ?? null;
      setPrice(perMinute);
      const since = Date.now();
      let live: Omit<LiveCall, 'room'> = { since, state: 'connecting', lookup: null, replies: [], soundBlocked: false, reconnecting: false };
      let over = false;
      const patch = (change: Partial<typeof live>) => {
        live = { ...live, ...change };
        if (room.current) setCall({ ...live, room: room.current });
      };
      const finish = () => {
        over = true;
        room.current = null;
        setCall(null);
        setSeconds(Math.max(1, Math.round((Date.now() - since) / 1000)));
        setPhase('ended');
        void refresh();
      };
      const opened = await openRoom(data.room.url, data.room.token, microphone, {
        ended: finish,
        state: (state) => patch(state === 'speaking' ? { state, lookup: null } : { state }),
        words: ({ id, from, text }) => setHeard((all) => (all.some((l) => l.id === id) ? all.map((l) => (l.id === id ? { id, from, text } : l)) : [...all, { id, from, text }])),
        running: setRunning,
        tool: (name, outcome) => {
          const lookup = lookupOf(name);
          if (!lookup) return;
          patch({ lookup: outcome === null ? lookup : null });
          const note = outcome === null ? null : noteOf(name, outcome, t);
          if (note) setHeard((all) => [...all, { ...note, id: `note-${all.length}` }]);
        },
        replied: (ms) => patch({ replies: [...live.replies, ms] }),
        soundBlocked: (soundBlocked) => patch({ soundBlocked }),
        reconnecting: (reconnecting) => patch({ reconnecting }),
      });
      if (stale()) return opened.hangUp();
      if (over) return;
      const hangUp = () => {
        opened.hangUp();
        finish();
      };
      room.current = { ...opened, hangUp };
      patch({});
      setPhase('live');
    } catch (caught) {
      drop();
      if (stale()) return;
      const microphone = await opening.then(() => null, micProblem);
      failed(microphone ? t(`ai.agent.test.call.microphone.${microphone}`) : t('ai.agent.test.call.couldNot', { reason: errorOf(caught).message }));
    }
  };

  const use = async (chosen: Parts, name: string) => {
    setSaving(true);
    const done = await act({ tool: 'live-ai-agents.voice.set', input: { id: agent.id, ...changesOf(savedParts ?? {}, chosen) }, done: () => t('ai.builder.savedVoiceChoice', { name }), refresh: VOICE_READS });
    if (done) setTried(null);
    setSaving(false);
  };

  const written: Said[] = entry?.transcript.length ? saidAndDone(entry, t, format) : [];
  const oneSided = written.some((l) => l.from === 'contact') && !heard.some((l) => l.from === 'contact');
  const lines = written.length === 0 || (heard.length > 0 && !settled && !oneSided) ? heard : written;
  const answered = phase === 'ringing' && reached;
  const perMinute = setup?.price ? t('ai.builder.perMinute', { price: minutePrice(format, setup.price) }) : null;
  const status = phase === 'failed' ? (problem ?? t('ai.agent.test.call.failed')) : t(`ai.agent.test.call.phase.${answered ? 'live' : phase === 'ended' && entry && metMachine(entry) ? 'voicemail' : phase}` as MessageKey);
  const disabled = phase === 'starting' || phase === 'ringing' || (where === 'phone' && phone.trim() === '');
  const results = <TestResults runs={runs} saved={savedParts} busy={saving} onUse={(run) => void use(run.parts, modelOf(run.setup))} />;

  if (call) {
    return <LiveTest call={call} lines={lines} running={shown ? words.setup(shown) : ''} price={price} onHangUp={() => room.current?.hangUp()} />;
  }

  if (choosing && catalogue && now) {
    return (
      <div className="flex min-h-0 flex-1 flex-col" data-testid="voice-test">
        <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto">
          <VoicePickers catalogue={catalogue} now={now} language={language} others={agent.voice?.otherLanguages ?? []} stacked onSet={(set) => setTried(withParts(catalogue, language, now, set))} />
          {perMinute ? <p className="text-small text-text-secondary" data-testid="voice-test-price">{perMinute}</p> : null}
          {runs.length > 0 ? <div className="mt-2 border-t border-border pt-4">{results}</div> : null}
        </div>
        <div className="flex items-center gap-2 pt-3">
          <Button variant="ghost" onClick={() => setChoosing(false)} data-testid="voice-test-back">{t('ai.agent.test.call.back')}</Button>
          <Button variant="primary" className="ms-auto" onClick={() => void start()} disabled={disabled} data-testid="voice-test-start">
            <Icon icon={Phone} size="sm" />
            {t('ai.agent.test.call.start')}
          </Button>
        </div>
      </div>
    );
  }

  if (phase === 'ended' || phase === 'ringing') {
    return (
      <div className="flex min-h-0 flex-1 flex-col" data-testid="voice-test">
        <div className="flex min-h-8 items-center gap-2.5 pb-3">
          <span className="min-w-0 flex-1 truncate text-body text-text" role="status" data-testid="voice-test-status">{status}</span>
          {phase === 'ended' && seconds !== null ? <Duration seconds={seconds} /> : null}
          {settled && entry.cost.amountMicros > 0 ? <span className="font-mono text-mono text-text-secondary" data-testid="voice-test-charged">{format.micros(entry.cost.amountMicros, entry.cost.currency)}</span> : null}
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto" data-testid="voice-test-transcript">
          {phase === 'ended' && runs.length > 0 ? <div className="mb-5">{results}</div> : null}
          {lines.length ? <Bubbles lines={lines} /> : phase === 'ended' ? <p className="py-10 text-center text-body text-text-muted">{entry?.summary ?? t(where === 'phone' && !agent.voice?.transcripts ? 'ai.agent.test.notKept' : 'ai.agent.test.nothingSaid')}</p> : null}
          {details && entry ? (
            <div className="mt-4 flex flex-col gap-4 border-t border-border pt-3" data-testid="voice-test-details">
              <ToolCalls calls={entry.toolCalls} />
              <Timeline lines={entry.timeline ?? []} calls={entry.toolCalls} />
            </div>
          ) : null}
          {phase === 'ended' && entry ? (
            <Button size="sm" variant="ghost" className="mt-3" onClick={() => setDetails(!details)} aria-expanded={details} data-testid="voice-test-details-toggle">
              {t(details ? 'ai.agent.test.call.hideDetails' : 'ai.agent.test.call.details')}
            </Button>
          ) : null}
        </div>
        {phase === 'ended' ? (
          <div className="flex items-center gap-2 pt-3">
            <Button className="flex-1" onClick={() => setChoosing(true)} disabled={!catalogue} data-testid="voice-test-another">
              {t('ai.agent.test.call.another')}
            </Button>
            <Button variant="primary" className="flex-1" onClick={() => void start()} disabled={disabled} data-testid="voice-test-start">
              <Icon icon={Phone} size="sm" />
              {t('ai.agent.test.call.again')}
            </Button>
          </div>
        ) : null}
      </div>
    );
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2" data-testid="voice-test">
      <Segmented
        label={t('ai.agent.test.call.where')}
        value={where}
        onChange={setWhere}
        disabled={phase === 'starting'}
        testId="voice-test"
        options={[
          { value: 'browser', label: t('ai.agent.test.call.browser') },
          { value: 'phone', label: t('ai.agent.test.call.phone') },
        ]}
      />
      <Segmented
        label={t('ai.agent.test.call.direction')}
        value={direction}
        onChange={setDirection}
        disabled={phase === 'starting'}
        testId="voice-test-direction"
        options={[
          { value: 'inbound', label: t('ai.agent.test.call.inbound') },
          { value: 'outbound', label: t('ai.agent.test.call.outbound') },
        ]}
      />
      {where === 'phone' ? <Input aria-label={t('ai.agent.callMe.phone')} type="tel" inputMode="tel" autoComplete="tel" value={phone} onChange={(e) => setPhone(e.target.value)} placeholder={t('ai.agent.test.call.phonePlaceholder')} data-testid="voice-test-number" /> : null}
      <div className="flex flex-1 flex-col items-center justify-center gap-4 py-8">
        <button
          type="button"
          className="flex size-22 items-center justify-center rounded-full bg-accent text-accent-text transition-transform hover:scale-105 disabled:opacity-50 disabled:hover:scale-100"
          onClick={() => void start()}
          disabled={disabled}
          aria-label={where === 'phone' ? t('ai.agent.callMe.call') : t('ai.agent.test.call.start')}
          data-testid="voice-test-start"
        >
          <Icon icon={Phone} className="size-8" />
        </button>
        <p className={`max-w-64 text-center text-small text-balance ${phase === 'failed' ? 'text-danger' : 'text-text-secondary'}`} role="status" data-testid="voice-test-status">
          {status}
        </p>
      </div>
      {setup ? (
        <div className="flex items-end gap-3 pb-1" data-testid="voice-test-setup">
          <p className="flex min-w-0 flex-1 flex-col text-small text-text-secondary">
            <span className="text-text">{words.setup(setup)}</span>
            <span>{[setup.sound, perMinute].filter(Boolean).join(' · ')}</span>
          </p>
          <button type="button" className="shrink-0 text-small text-text-accent hover:underline disabled:opacity-50" disabled={phase === 'starting'} onClick={() => setChoosing(true)} data-testid="voice-test-change">
            {t('ai.agent.test.call.change')}
          </button>
        </div>
      ) : null}
      {testingAs}
    </div>
  );
}
