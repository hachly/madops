// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Menu, MenuContent, MenuItem, MenuTrigger } from '@mados/ui';
import { Check, ChevronDown, Mic, MicOff, PhoneOff, Volume2 } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useApp } from '../../app-context.tsx';
import type { Formatters } from '../../i18n/format.ts';
import type { MessageKey, Translate } from '../../i18n/translator.ts';
import type { Money } from '../../money/common.tsx';
import type { LogEntry, TimelineLine, ToolCallShown } from '../types.ts';
import { Bubbles, Duration, type Said } from './bubbles.tsx';
import { useSeconds, usual } from './test-results.tsx';
import { microphones, savedMicrophone, type AgentState, type TestRoom } from './test-room.ts';

const BARS = [0.45, 0.75, 1, 0.75, 0.45];

export type Lookup = 'times' | 'book' | 'move' | 'knowledge' | 'contact' | 'handoff' | 'recording' | 'noCalls' | 'transfer' | 'end' | 'other';

export function lookupOf(tool: string): Lookup | null {
  if (/^find_times$|slots/.test(tool)) return 'times';
  if (/^book$|bookings\.create/.test(tool)) return 'book';
  if (/^move$|bookings\.reschedule/.test(tool)) return 'move';
  if (/knowledge/.test(tool)) return 'knowledge';
  if (/^save_details$|^contacts\./.test(tool)) return 'contact';
  if (/^take_message$|handoff/.test(tool)) return 'handoff';
  if (tool === 'stop_recording') return 'recording';
  if (tool === 'do_not_call') return 'noCalls';
  if (tool === 'transfer_call') return 'transfer';
  if (tool === 'end_call') return 'end';
  return /^[a-z-]+(\.[a-z-]+)+$|^ask_planner$/.test(tool) ? 'other' : null;
}

function aboutOf(lookup: Lookup, call: ToolCallShown | undefined, format: Formatters): string {
  const input = (call?.input ?? {}) as Record<string, unknown>;
  const text = (value: unknown) => (typeof value === 'string' ? value : '');
  if (lookup === 'times') {
    const slots = ((call?.result as { slots?: { start: string }[] } | null)?.slots ?? []).map((slot) => format.day(new Date(slot.start)));
    return [...new Set(slots)].slice(0, slots[0] === format.day(new Date(`${text(input['from'])}T12:00:00Z`)) ? 1 : 2).join(', ');
  }
  if (lookup === 'book' || lookup === 'move') return text(input['start']) && format.when(new Date(text(input['start'])));
  if (lookup === 'knowledge') return text(input['query']);
  return lookup === 'handoff' ? text(input['reason']) : '';
}

const DID_NOT: Partial<Record<Lookup, MessageKey>> = { times: 'ai.agent.test.call.didNotTimes', book: 'ai.agent.test.call.didNotBook', move: 'ai.agent.test.call.didNotMove', handoff: 'ai.agent.test.call.didNotHandoff', end: 'ai.agent.test.call.didNotEnd' };

const PLAIN: Partial<Record<string, MessageKey>> = {
  'opening:said': 'ai.agent.test.call.did.open',
  'silence:prompted': 'ai.agent.test.call.did.checkIn',
  'silence:goodbye': 'ai.agent.test.call.did.giveUp',
  'answering-machine-detection:machine': 'ai.agent.test.call.did.voicemail',
};

export function noteOf(tool: string, outcome: string | null, t: Translate, about = ''): Said | null {
  if (tool === 'opening' && outcome !== 'said') return { from: 'note', text: t('ai.agent.test.call.didNotOpen'), failed: true };
  const plain = PLAIN[`${tool}:${outcome ?? ''}`];
  if (plain) return { from: 'note', text: t(plain) };
  const lookup = lookupOf(tool);
  if (!lookup || lookup === 'other') return null;
  const full = (text: string) => (about ? t('ai.agent.test.call.about', { did: text, about }) : text);
  if (outcome === 'done' || outcome === 'would-run') return { from: 'note', text: full(t(`ai.agent.test.call.did.${lookup}` as MessageKey)) };
  const not = DID_NOT[lookup];
  return not ? { from: 'note', text: full(t(not)), failed: true } : null;
}

export function ownToolWords(call: ToolCallShown, t: Translate): string | null {
  const name = (call.input as { name?: unknown } | null)?.name;
  if (!call.tool.startsWith('tool_') || typeof name !== 'string') return null;
  const worked = (call.result as { worked?: unknown } | null)?.worked;
  const key = call.outcome === 'would-run' ? 'would' : call.outcome === 'refused' || worked === 'no' ? 'didNot' : worked === 'not sure' ? 'waiting' : 'used';
  return t(`ai.agent.tools.log.${key}`, { name });
}

export function notesOf(entry: Pick<LogEntry, 'timeline' | 'toolCalls'>, t: Translate, format: Formatters): Map<TimelineLine, Said> {
  const calls = [...entry.toolCalls];
  const notes = new Map<TimelineLine, Said>();
  for (const line of entry.timeline ?? []) {
    if (line.kind !== 'tool' || !line.tool) continue;
    const own = line.tool.startsWith('tool_') ? calls.findIndex((call) => call.tool === line.tool) : -1;
    if (own >= 0) {
      const [call] = calls.splice(own, 1);
      const text = call && ownToolWords(call, t);
      if (text) notes.set(line, { from: 'note', text, failed: call.outcome === 'refused' });
      continue;
    }
    const lookup = lookupOf(line.tool);
    const at = calls.findIndex((call) => lookupOf(call.tool) === lookup);
    const call = lookup === null || lookup === 'other' || at < 0 ? undefined : calls.splice(at, 1)[0];
    const note = noteOf(line.tool, line.outcome ?? null, t, lookup ? aboutOf(lookup, call, format) : '');
    if (note) notes.set(line, note);
  }
  return notes;
}

export function saidAndDone(entry: LogEntry, t: Translate, format: Formatters): Said[] {
  const did = [...notesOf(entry, t, format)].filter(([line]) => line.outcome !== 'said').map(([line, note]) => ({ ...note, at: line.at }));
  const wrong = (entry.timeline ?? []).flatMap((line) => (line.kind === 'error' || line.kind === 'warning' ? [{ from: 'note' as const, text: line.error ?? line.warning ?? '', failed: true, at: line.at }] : []));
  return [...entry.transcript, ...did, ...wrong].sort((a, b) => Date.parse(a.at) - Date.parse(b.at)).map((line) => ({ ...line, at: undefined }));
}

function Bars({ levels }: { levels: TestRoom['levels'] }) {
  const here = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    let frame = 0;
    const draw = () => {
      const { agent, you } = levels();
      const level = Math.min(1, Math.max(agent, you) * 1.8);
      const bars = here.current;
      if (bars) {
        bars.dataset['who'] = agent >= you ? 'agent' : 'you';
        [...bars.children].forEach((bar, i) => ((bar as HTMLElement).style.transform = `scaleY(${0.16 + 0.84 * level * (BARS[i] ?? 1)})`));
      }
      frame = window.requestAnimationFrame(draw);
    };
    frame = window.requestAnimationFrame(draw);
    return () => window.cancelAnimationFrame(frame);
  }, [levels]);
  return (
    <span ref={here} className="group flex h-6 items-center gap-0.5" aria-hidden data-testid="voice-test-level">
      {BARS.map((_, i) => (
        <span key={i} className="h-full w-1 rounded-full bg-text transition-colors group-data-[who=agent]:bg-accent" />
      ))}
    </span>
  );
}

function useNow(on: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!on) return;
    const tick = window.setInterval(() => setNow(Date.now()), 1_000);
    return () => window.clearInterval(tick);
  }, [on]);
  return now;
}

function Figure({ label, value, testId }: { label: string; value: string; testId: string }) {
  return (
    <div className="flex min-w-0 flex-col gap-0.5">
      <dt className="truncate text-caption text-text-muted">{label}</dt>
      <dd className="font-mono text-mono text-text" data-testid={testId}>{value}</dd>
    </div>
  );
}

function MicrophoneMenu({ room }: { room: TestRoom }) {
  const { t } = useApp();
  const [all, setAll] = useState<{ id: string; name: string }[]>([]);
  const [current, setCurrent] = useState(savedMicrophone);
  useEffect(() => {
    const read = () => void microphones().then(setAll);
    read();
    navigator.mediaDevices.addEventListener('devicechange', read);
    return () => navigator.mediaDevices.removeEventListener('devicechange', read);
  }, []);
  if (all.length < 2) return null;
  const chosen = all.some((m) => m.id === current) ? current : all[0]?.id;
  return (
    <Menu>
      <MenuTrigger asChild>
        <Button size="icon" variant="ghost" aria-label={t('ai.agent.test.call.microphones')} data-testid="voice-test-microphones">
          <Icon icon={ChevronDown} size="sm" />
        </Button>
      </MenuTrigger>
      <MenuContent align="start">
        {all.map((m) => (
          <MenuItem key={m.id} onSelect={() => void room.microphone(m.id).then(() => setCurrent(m.id), () => undefined)}>
            <Icon icon={Check} size="sm" className={m.id === chosen ? '' : 'invisible'} />
            <span className="max-w-64 truncate">{m.name}</span>
          </MenuItem>
        ))}
      </MenuContent>
    </Menu>
  );
}

export interface LiveCall {
  room: TestRoom;
  since: number;
  state: AgentState | 'connecting';
  lookup: Lookup | null;
  replies: number[];
  soundBlocked: boolean;
  reconnecting: boolean;
}

export function LiveTest({ call, lines, running, price, onHangUp }: { call: LiveCall; lines: readonly Said[]; running: string; price: Money | null; onHangUp: () => void }) {
  const { t, format } = useApp();
  const seconds = useSeconds();
  const now = useNow(true);
  const [muted, setMuted] = useState(false);
  const scroller = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const box = scroller.current;
    if (box) box.scrollTop = box.scrollHeight;
  }, [lines]);
  const elapsed = Math.max(0, Math.floor((now - call.since) / 1000));
  const cost = price ? { ...price, amountMicros: price.amountMicros * Math.max(1, Math.ceil(elapsed / 60)) } : null;
  const doing = call.reconnecting ? 'ai.agent.test.call.reconnecting' : call.lookup && call.state !== 'speaking' ? `ai.agent.test.call.doing.${call.lookup}` : `ai.agent.test.call.state.${call.state}`;
  return (
    <div className="flex min-h-0 flex-1 flex-col" data-testid="voice-test">
      <div className="flex min-h-8 items-center gap-2.5 pb-3">
        <Bars levels={call.room.levels} />
        <span className="min-w-0 flex-1 truncate text-body text-text" role="status" data-testid="voice-test-state">{t(doing as MessageKey)}</span>
        <Duration seconds={elapsed} live />
      </div>
      {call.soundBlocked ? (
        <Button variant="primary" className="mb-3" onClick={() => void call.room.sound()} data-testid="voice-test-sound">
          <Icon icon={Volume2} size="sm" />
          {t('ai.agent.test.call.sound')}
        </Button>
      ) : null}
      <div ref={scroller} className="min-h-0 flex-1 overflow-y-auto" data-testid="voice-test-transcript">
        {lines.length ? <Bubbles lines={lines} /> : call.state === 'listening' ? <p className="py-10 text-center text-body text-text-muted">{t('ai.agent.test.call.listening')}</p> : null}
      </div>
      <div className="mt-3 flex flex-col gap-3 border-t border-border pt-3">
        <dl className="grid grid-cols-3 gap-3">
          <Figure label={t('ai.agent.test.call.lastReply')} value={seconds(call.replies.at(-1) ?? null)} testId="voice-test-last" />
          <Figure label={t('ai.agent.test.call.usualReply')} value={seconds(usual(call.replies))} testId="voice-test-usual" />
          <Figure label={t('ai.agent.test.call.cost')} value={cost ? format.micros(cost.amountMicros, cost.currency) : '—'} testId="voice-test-cost" />
        </dl>
        <p className="text-small text-text-secondary" data-testid="voice-test-running">{running}</p>
        <div className="flex items-center gap-1">
          <Button
            aria-pressed={muted}
            onClick={() => {
              setMuted(!muted);
              void call.room.mute(!muted);
            }}
            data-testid="voice-test-mute"
          >
            <Icon icon={muted ? MicOff : Mic} size="sm" className={muted ? 'text-danger' : ''} />
            {t(muted ? 'ai.agent.test.call.unmute' : 'ai.agent.test.call.mute')}
          </Button>
          <MicrophoneMenu room={call.room} />
          <Button variant="danger" className="ms-auto" onClick={onHangUp} data-testid="voice-test-hang-up">
            <Icon icon={PhoneOff} size="sm" />
            {t('ai.agent.test.call.end')}
          </Button>
        </div>
      </div>
    </div>
  );
}
