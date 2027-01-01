// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Icon, Input, Mono, Notice, Popover, PopoverContent, PopoverTrigger, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Switch, Textarea, Tooltip, cn } from '@mados/ui';
import { Link, useMatches } from '@tanstack/react-router';
import { Delete, Grip, Mic, MicOff, Pause, Phone, PhoneForwarded, PhoneIncoming, PhoneOff, Play, UserPlus, X, CircleStop, History } from 'lucide-react';
import { onDial, type DialAsk } from './dial.ts';
import { useVoice, type Voice } from './voice.ts';
import { useEffect, useRef, useState, type CSSProperties, type KeyboardEvent } from 'react';
import { createPortal } from 'react-dom';
import { useApi, useToolQuery, type Api } from '../../api/api-context.tsx';
import { ReadCache } from '../../api/read-cache.ts';
import { useBootSession } from '../../api/boot.ts';
import { displayPhone, examplePhone, isE164 } from '@mados/shared/phone';
import { ToolCallError, errorOf } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { PersonPicker, usePeople } from '../../shared/people.tsx';
import { useKeyboard } from '../../shell/keyboard.ts';
import { useTopBarSlot } from '../../shell/slots.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { ContactName } from '../../conversations/contact-name.tsx';
import { CALL_READS, clock, isLive, leftBy, mutedFor, numberLabel, shownParty, shownStatus, type Call } from './types.ts';

const LIVE_POLL_MS = 1_500;
const CALL_CHANGE = 'phone-call';
const KEYS = ['1', '2', '3', '4', '5', '6', '7', '8', '9', '*', '0', '#'] as const;
const TAP = 'pointer-coarse:size-control';

function useTicker(on: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!on) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1_000);
    return () => window.clearInterval(timer);
  }, [on]);
  return now;
}

const AUTOMATIC = 'automatic';
const TAKEN_MS = 6_000;

function Party({ call, className }: { call: Call; className?: string }) {
  const { t } = useApp();
  if (call.contactId) return <ContactName contactId={call.contactId} className={className ?? ''} />;
  return call.contactName ? <span className={className}>{call.contactName}</span> : <Mono className={className}>{shownParty(call, t)}</Mono>;
}

function PartyNumber({ call }: { call: Call }) {
  const { t } = useApp();
  return call.contactId || call.contactName ? <Mono className="text-mono-meta text-text-muted">{shownParty(call, t)}</Mono> : null;
}

async function freshCall(api: Api, id: string): Promise<Call | null> {
  return (await api.call('calls.list', { id }).catch(() => null))?.calls[0] ?? null;
}

function errorText(error: unknown): string {
  return errorOf(error).message;
}

function Keypad({ onKey, label }: { onKey: (key: string) => void; label: string }) {
  return (
    <div role="group" aria-label={label} className="grid grid-cols-3 gap-1" data-testid="keypad">
      {KEYS.map((key) => (
        <Button key={key} variant="ghost" className="h-control-lg font-mono text-title-sm" onClick={() => onKey(key)} data-testid={`key-${key}`}>
          {key}
        </Button>
      ))}
    </div>
  );
}

function Dialer({ initial, onCall, voice, onNavigate }: { initial: DialAsk | null; onCall: (call: Call) => void; voice: Voice; onNavigate: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const session = useBootSession().data;
  const example = examplePhone(session?.country ?? null);
  const numbers = useToolQuery('phone-numbers.list', {});
  const lines = (numbers.data?.numbers ?? []).filter((n) => n.abilities.includes('voice'));
  const [from, setFrom] = useState<string>('');
  const [to, setTo] = useState(initial?.number ?? '');
  const [contactId, setContactId] = useState<string | null>(initial?.contactId ?? null);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [unfinished, setUnfinished] = useState<Call | null>(null);
  const chosen = lines.find((n) => n.id === from) ?? lines.find((n) => n.default && n.canCall) ?? lines.find((n) => n.canCall) ?? lines[0] ?? null;
  const callControl = chosen?.voiceMode === 'telnyx-call-control';
  const [fine] = useState(() => window.matchMedia('(pointer: fine)').matches);
  const keyboard = useKeyboard();

  useEffect(() => {
    setTo(initial?.number ?? '');
    setContactId(initial?.contactId ?? null);
  }, [initial]);

  const lastOwnCall = async () => {
    for (let cursor: string | null | undefined = undefined; cursor !== null; ) {
      const page: { calls: Call[]; cursor: string | null } = await api.call('calls.list', { direction: 'outbound', limit: 100, ...(cursor ? { cursor } : {}) });
      const mine = page.calls.find((c) => c.userId === session?.user?.id && !c.logged && !c.emergency && c.status !== 'blocked');
      if (mine) return mine;
      cursor = page.cursor;
    }
    return null;
  };
  const finish = async (outcomeId: string | null) => {
    if (!unfinished || !outcomeId) return;
    try {
      await api.call('calls.update', { id: unfinished.id, outcomeId });
      api.cache.invalidate(...CALL_READS);
      setUnfinished(null);
      setProblem(null);
    } catch (error) {
      setProblem(errorText(error));
    }
  };

  const dial = async () => {
    if (callControl || numbers.loading || busy) return;
    setBusy(true);
    setProblem(null);
    setUnfinished(null);
    try {
      const call = await api.call('calls.start', {
        ...(contactId ? { contactId, ...(initial?.fromChatId ? { fromChatId: initial.fromChatId } : {}) } : { to: to.trim() }),
        ...(from ? { channelAccountId: from } : {}),
      });
      api.cache.invalidate(...CALL_READS);
      if (call.status === 'blocked' || call.status === 'failed') {
        setProblem(call.statusDetail ?? t('phone.call.notPlaced'));
      } else {
        voice.join(call.id);
        onCall(call);
      }
    } catch (error) {
      setProblem(errorText(error));
      if (error instanceof ToolCallError && error.fieldMessage('outcomeId')) setUnfinished(await lastOwnCall().catch(() => null));
    } finally {
      setBusy(false);
    }
  };

  const onEnter = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'Enter' && (contactId || to.trim())) {
      event.preventDefault();
      void dial();
    }
  };

  return (
    <div className="flex flex-col gap-3" data-testid="dialer">
      {!callControl ? <VoiceLine voice={voice} /> : null}
      <label className="flex flex-col gap-1 text-small text-text-secondary">
        {t('phone.dial.from')}
        {numbers.loading ? <Skeleton className="h-control w-full" /> : null}
        {numbers.error ? <span className="text-small text-danger">{numbers.error.message}</span> : null}
        <Select value={from || (lines.length > 1 ? AUTOMATIC : (chosen?.id ?? ''))} onValueChange={(id) => setFrom(id === AUTOMATIC ? '' : id)} disabled={lines.length === 0}>
          <SelectTrigger aria-label={t('phone.dial.from')} className={numbers.loading ? 'hidden' : ''} data-testid="dial-from">
            <SelectValue placeholder={t('phone.dial.noNumber')} />
          </SelectTrigger>
          <SelectContent>
            {lines.length > 1 ? <SelectItem value={AUTOMATIC}>{t('conversations.new.fromAutomatic')}</SelectItem> : null}
            {lines.map((n) => (
              <SelectItem key={n.id} value={n.id}>
                {numberLabel(n.name, displayPhone(n.number), (name) => t('phone.dial.fromNumber', { name, number: displayPhone(n.number) }))}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </label>
      {callControl ? (
        <div className="space-y-1 text-small text-text-secondary">
          <p>{t('phone.dial.callControl')}</p>
          <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId: api.subAccountId, section: 'phone-numbers' }} onClick={onNavigate} className="text-text-accent underline">
            {t('settings.section.phone-numbers')}
          </Link>
        </div>
      ) : null}
      {chosen && !chosen.canCall ? <p className="text-small text-warning">{t('phone.dial.cannotCall')}</p> : null}
      {contactId ? (
        <div className="flex items-center justify-between gap-2 rounded-md border border-border px-3 py-2" data-testid="dial-contact">
          <ContactName contactId={contactId} className="truncate text-body-medium text-text" />
          <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('phone.dial.clearContact')} onClick={() => setContactId(null)}>
            <Icon icon={X} size="sm" />
          </Button>
        </div>
      ) : (
        <div className="flex items-center gap-1">
          <Input
            type="tel"
            inputMode="tel"
            autoFocus={fine}
            aria-label={t('phone.dial.number')}
            placeholder={example}
            className="font-mono"
            value={to}
            onChange={(e) => setTo(e.target.value)}
            onKeyDown={onEnter}
            data-testid="dial-number"
          />
          <Button size="icon" variant="ghost" aria-label={t('phone.dial.backspace')} disabled={!to} onClick={() => setTo((v) => v.slice(0, -1))}>
            <Icon icon={Delete} />
          </Button>
        </div>
      )}
      {contactId || keyboard.open ? null : <Keypad label={t('phone.dial.keypad')} onKey={(key) => setTo((v) => v + key)} />}
      {problem ? <Notice tone="danger" title={t('phone.call.notPlaced')} description={problem} data-testid="dial-problem" /> : null}
      {unfinished ? <OutcomePick call={unfinished} onPick={(outcomeId) => void finish(outcomeId)} /> : null}
      <Button variant="primary" disabled={busy || numbers.loading || callControl || (!contactId && !to.trim())} onClick={() => void dial()} data-testid="dial-call">
        <Icon icon={Phone} size="sm" />
        {t('phone.dial.call')}
      </Button>
    </div>
  );
}

function TransferPopover({ call, onDone }: { call: Call; onDone: (call: Call) => void }) {
  const { t } = useApp();
  const api = useApi();
  const [open, setOpen] = useState(false);
  const [userId, setUserId] = useState<string | null>(null);
  const [number, setNumber] = useState('');
  const [warm, setWarm] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const go = async () => {
    setProblem(null);
    try {
      const next = await api.call('calls.transfer', { id: call.id, to: userId ? { userId } : { number: number.trim() }, warm });
      onDone(next);
      setOpen(false);
    } catch (error) {
      setProblem(errorText(error));
    }
  };
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button variant="ghost" className="flex-col gap-1 py-2 h-auto" data-testid="call-transfer">
          <Icon icon={PhoneForwarded} />
          <span className="text-caption">{t('phone.live.transfer')}</span>
        </Button>
      </PopoverTrigger>
      <PopoverContent className="flex flex-col gap-3" aria-label={t('phone.live.transfer')}>
        <PersonPicker label={t('phone.transfer.toUser')} value={userId} onChange={setUserId} clearable />
        <Input type="tel" aria-label={t('phone.transfer.toNumber')} placeholder={t('phone.transfer.toNumber')} value={number} disabled={userId !== null} onChange={(e) => setNumber(e.target.value)} />
        <label className="flex items-center gap-2 text-small text-text-secondary">
          <Switch checked={warm} onCheckedChange={setWarm} />
          {t('phone.transfer.warm')}
        </label>
        {problem ? <p className="text-small text-danger">{problem}</p> : null}
        <Button variant="primary" size="sm" className="pointer-coarse:h-control" disabled={!userId && !number.trim()} onClick={() => void go()} data-testid="transfer-go">
          {t('phone.transfer.go')}
        </Button>
      </PopoverContent>
    </Popover>
  );
}

function AddPersonPopover({ call, onDone }: { call: Call; onDone: (call: Call) => void }) {
  const { t } = useApp();
  const api = useApi();
  const [open, setOpen] = useState(false);
  const [userId, setUserId] = useState<string | null>(null);
  const [number, setNumber] = useState('');
  const [problem, setProblem] = useState<string | null>(null);
  const go = async () => {
    setProblem(null);
    try {
      onDone(await api.call('calls.add-participant', { id: call.id, ...(userId ? { userId } : { number: number.trim() }) }));
      setOpen(false);
    } catch (error) {
      setProblem(errorText(error));
    }
  };
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button variant="ghost" className="flex-col gap-1 py-2 h-auto" data-testid="call-add">
          <Icon icon={UserPlus} />
          <span className="text-caption">{t('phone.live.add')}</span>
        </Button>
      </PopoverTrigger>
      <PopoverContent className="flex flex-col gap-3" aria-label={t('phone.live.add')}>
        <PersonPicker label={t('phone.transfer.toUser')} value={userId} onChange={setUserId} clearable />
        <Input type="tel" aria-label={t('phone.transfer.toNumber')} placeholder={t('phone.transfer.toNumber')} value={number} disabled={userId !== null} onChange={(e) => setNumber(e.target.value)} />
        {problem ? <p className="text-small text-danger">{problem}</p> : null}
        <Button variant="primary" size="sm" className="pointer-coarse:h-control" disabled={!userId && !number.trim()} onClick={() => void go()}>
          {t('phone.live.add')}
        </Button>
      </PopoverContent>
    </Popover>
  );
}

function OutcomePick({ call, onPick }: { call: Call; onPick: (outcomeId: string | null) => void }) {
  const { t } = useApp();
  const list = useToolQuery('call-outcomes.list', {});
  const outcomes = list.data?.outcomes ?? [];
  if (list.data && outcomes.length === 0) return null;
  return (
    <label className="flex flex-col gap-1 text-small text-text-secondary">
      {t('phone.live.outcome')}
      <Select value={call.outcomeId ?? ''} onValueChange={(v) => onPick(v || null)} disabled={!list.data}>
        <SelectTrigger aria-label={t('phone.live.outcome')} data-testid="call-outcome">
          <SelectValue placeholder={t('phone.live.pickOutcome')} />
        </SelectTrigger>
        <SelectContent>
          {outcomes.map((o) => (
            <SelectItem key={o.id} value={o.id}>
              {o.name}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </label>
  );
}

const STATUS_KEY = (status: string) => `phone.status.${status}` as MessageKey;

function LiveCall({ call, onChange, onClose, voice }: { call: Call; onChange: (call: Call) => void; onClose: () => void; voice: Voice }) {
  const { t } = useApp();
  const api = useApi();
  const me = useBootSession().data?.user?.id;
  const live = isLive(call, me);
  const muted = mutedFor(call, me);
  const now = useTicker(live && call.answeredAt !== null);
  const [keys, setKeys] = useState(false);
  const [notes, setNotes] = useState(call.notes ?? '');
  const [problem, setProblem] = useState<string | null>(null);

  const run = async (tool: string, input: object) => {
    setProblem(null);
    try {
      onChange(await api.callNamed<Call>(tool, { id: call.id, ...input }));
      api.cache.invalidate(...CALL_READS);
    } catch (error) {
      setProblem(errorText(error));
    }
  };

  const talked = call.answeredAt ? (call.endedAt ? Date.parse(call.endedAt) : now) - Date.parse(call.answeredAt) : 0;
  const control = (label: MessageKey, icon: typeof Mic, on: boolean, act: () => void, testId: string, disabled = false) => (
    <Button variant={on ? 'secondary' : 'ghost'} aria-pressed={on} className="flex-col gap-1 py-2 h-auto" disabled={disabled || !live} onClick={act} data-testid={testId}>
      <Icon icon={icon} />
      <span className="text-caption">{t(label)}</span>
    </Button>
  );

  return (
    <div className="flex flex-col gap-3" data-testid="live-call" data-status={call.status}>
      <div className="flex items-center gap-3">
        <span className="flex size-avatar-44 shrink-0 items-center justify-center rounded-full bg-accent-soft text-text-accent">
          <Icon icon={call.direction === 'inbound' ? PhoneIncoming : Phone} />
        </span>
        <div className="flex min-w-0 flex-col">
          <Party call={call} className="truncate text-title-sm text-text" />
          <span className="flex items-center gap-2 text-small text-text-muted">
            <Badge tone={live ? (call.status === 'in-progress' ? 'success' : 'warning') : 'neutral'} data-testid="call-status">
              {call.onHold && live ? t('phone.live.onHold') : t(STATUS_KEY(call.endedAt === null && leftBy(call, me) ? 'completed' : shownStatus(call)))}
            </Badge>
            {call.answeredAt ? <Mono className="text-mono-meta" data-testid="call-timer">{clock(talked / 1000)}</Mono> : null}
          </span>
          {call.direction === 'outbound' ? <span className="text-caption text-text-muted" data-testid="call-from">{t('phone.live.from', { number: displayPhone(call.callerId) })}</span> : null}
        </div>
      </div>
      {call.recording.state === 'recording' && live ? (
        <p className="flex items-center gap-2 text-small text-danger" data-testid="call-recording">
          <Icon icon={CircleStop} size="sm" />
          {t('phone.live.recording')}
        </p>
      ) : null}
      {call.recording.unavailable && live ? <p className="text-small text-text-muted">{t('conversations.call.recordingFailed')}</p> : null}
      {call.statusDetail && !live ? <p className="text-small text-text-muted">{call.statusDetail}</p> : null}
      {live ? (
        <>
          <div className="grid grid-cols-3 gap-1">
            {control(muted ? 'phone.live.unmute' : 'phone.live.mute', muted ? MicOff : Mic, muted, () => void run('calls.update', { muted: !muted }), 'call-mute', call.status !== 'in-progress')}
            {control(call.onHold ? 'phone.live.resume' : 'phone.live.hold', call.onHold ? Play : Pause, call.onHold, () => void run('calls.update', { onHold: !call.onHold }), 'call-hold', call.status !== 'in-progress')}
            {control('phone.live.keypad', Grip, keys, () => setKeys((v) => !v), 'call-keys', call.status !== 'in-progress')}
            <TransferPopover call={call} onDone={onChange} />
            <AddPersonPopover call={call} onDone={onChange} />
            {control('phone.live.stopRecording', CircleStop, false, () => void run('calls.recording.stop', {}), 'call-stop-recording', call.recording.state !== 'recording' && call.recording.state !== 'failed' && call.transcription.state !== 'pending')}
          </div>
          {keys ? <Keypad label={t('phone.dial.keypad')} onKey={(digits) => (voice.digits(digits) ? undefined : void run('calls.update', { digits }))} /> : null}
          <Button variant="danger" className="bg-danger text-accent-text hover:bg-danger/90" onClick={() => void run('calls.hangup', {}).then(() => voice.hangUp())} data-testid="call-hangup">
            <Icon icon={PhoneOff} size="sm" />
            {t('phone.live.hangUp')}
          </Button>
        </>
      ) : (
        <div className="flex flex-col gap-2" data-testid="call-wrap-up">
          <OutcomePick call={call} onPick={(outcomeId) => void run('calls.update', { outcomeId })} />
          <label className="flex flex-col gap-1 text-small text-text-secondary">
            {t('phone.live.notes')}
            <Textarea value={notes} onChange={(e) => setNotes(e.target.value)} className="min-h-16" data-testid="call-notes" />
          </label>
          <div className="flex justify-end gap-2">
            <Button size="sm" variant="ghost" className="pointer-coarse:h-control" onClick={onClose} data-testid="call-done">
              {t('phone.live.done')}
            </Button>
            <Button size="sm" variant="primary" className="pointer-coarse:h-control" disabled={notes === (call.notes ?? '')} onClick={() => void run('calls.update', { notes })} data-testid="call-save-notes">
              {t('phone.live.saveNotes')}
            </Button>
          </div>
        </div>
      )}
      {problem ? <Notice tone="danger" title={t('phone.live.refused')} description={problem} data-testid="call-problem" /> : null}
    </div>
  );
}

function Incoming({ call, onAnswer, onDecline }: { call: Call; onAnswer: () => void; onDecline: () => void }) {
  const { t } = useApp();
  const title = t(call.direction === 'outbound' ? 'phone.incoming.dialling' : call.spam ? 'phone.incoming.spam' : 'phone.incoming.title');
  return (
    <div role="alertdialog" aria-label={title} className="flex flex-col gap-3" data-testid="incoming-call">
      <div className="flex items-center gap-3">
        <span className="flex size-avatar-44 items-center justify-center rounded-full bg-success-soft text-success">
          <Icon icon={call.direction === 'outbound' ? Phone : PhoneIncoming} />
        </span>
        <div className="flex min-w-0 flex-col">
          <span className="text-caption text-text-muted">{title}</span>
          <Party call={call} className="truncate text-title-sm text-text" />
          <PartyNumber call={call} />
        </div>
      </div>
      <div className="grid grid-cols-2 gap-2">
        <Button variant="danger" onClick={onDecline} data-testid="incoming-decline">
          <Icon icon={PhoneOff} size="sm" />
          {t('phone.incoming.decline')}
        </Button>
        <Button variant="primary" autoFocus onClick={onAnswer} data-testid="incoming-answer">
          <Icon icon={Phone} size="sm" />
          {t('phone.incoming.answer')}
        </Button>
      </div>
    </div>
  );
}

function Taken({ call, by }: { call: Call; by: string }) {
  const { t } = useApp();
  const name = usePeople().byId(by)?.name;
  return (
    <div role="status" className="flex min-w-0 flex-col" data-testid="call-taken">
      <span className="text-caption text-text-muted">{t('phone.incoming.taken', { name: name ?? t('shared.person.someone') })}</span>
      <Party call={call} className="truncate text-title-sm text-text" />
    </div>
  );
}

function VoiceLine({ voice }: { voice: Voice }) {
  const { t } = useApp();
  const words: MessageKey | null =
    voice.problem === 'microphone'
      ? 'phone.voice.microphone'
      : voice.state === 'starting'
        ? 'phone.voice.starting'
        : voice.state === 'unavailable'
          ? 'phone.voice.unavailable'
          : voice.state === 'failed'
            ? voice.failure === null
              ? 'phone.voice.failed'
              : 'phone.voice.failedWhy'
            : null;
  if (!words) return null;
  const bad = voice.problem !== null || voice.state === 'failed' || voice.state === 'unavailable';
  return (
    <span className={cn('flex items-center gap-1.5 text-caption', bad ? 'text-danger' : 'text-text-muted')} data-testid="softphone-voice" data-state={voice.state}>
      <span aria-hidden className={cn('size-1.5 shrink-0 rounded-full', bad ? 'bg-danger' : 'bg-text-muted')} />
      {t(words, { why: voice.failure ?? '' })}
    </span>
  );
}

function prepareNumbers(api: Api): void {
  api.cache.prepare(ReadCache.key('phone-numbers.list', {}), () => api.call('phone-numbers.list', {}));
}

function useCanReceiveCalls() {
  const { data, error, refresh } = useToolQuery('channel-accounts.list', { includeDisconnected: true });
  useEffect(() => {
    if (error?.code !== 'network' && error?.code !== 'internal') return;
    const retry = window.setTimeout(() => void refresh(), 10_000);
    return () => window.clearTimeout(retry);
  }, [error, refresh]);
  return data?.channelAccounts.some((account) => {
    if (account.status === 'disconnected' || account.status === 'revoked') return false;
    if (account.channel === 'sms') return account.abilities.includes('voice');
    return account.channel === 'whatsapp' && account.abilities.includes('calls') && account.address !== null && isE164(account.address);
  });
}

const ringOf = (call: Call) => `${call.id}:${call.legs.filter((leg) => leg.kind === 'transfer').length}`;

export function Softphone() {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [open, setOpen] = useState(false);
  const [call, setCall] = useState<Call | null>(null);
  const [ask, setAsk] = useState<DialAsk | null>(null);
  const [ringing, setRinging] = useState<Call | null>(null);
  const [taken, setTaken] = useState<Call | null>(null);
  const ringingRef = useRef(ringing);
  ringingRef.current = ringing;
  const declined = useRef(new Set<string>());
  const callRef = useRef<Call | null>(null);
  callRef.current = call;
  const canReceive = useCanReceiveCalls();
  const me = useBootSession().data?.user?.id;
  const mine = (c: Call | null) => c !== null && isLive(c, me);
  const mineRef = useRef(mine);
  mineRef.current = mine;
  const live = mine(call);
  const pollRef = useRef<(() => void) | null>(null);
  const voice = useVoice(api, live || canReceive, () => pollRef.current?.());

  useEffect(
    () =>
      onDial(api.cache, (next) => {
        if (mineRef.current(callRef.current)) {
          setOpen(true);
          return;
        }
        prepareNumbers(api);
        setCall(null);
        setAsk(next);
        setOpen(true);
      }),
    [api],
  );
  const close = () => {
    setOpen(false);
    setAsk(null);
  };

  useEffect(() => {
    if (!canReceive) {
      setRinging(null);
      return;
    }
    let stopped = false;
    let asked = 0;
    const poll = async () => {
      if (mineRef.current(callRef.current)) return;
      const mine = ++asked;
      try {
        const before = ringingRef.current;
        const page = await api.call('calls.list', { ringing: true });
        const next = page.calls.find((c) => !declined.current.has(ringOf(c))) ?? null;
        const gone = before && !next ? await freshCall(api, before.id) : null;
        if (stopped || mine !== asked || (before && !ringingRef.current)) return;
        setRinging(next);
        setTaken(gone?.answeredBy ? gone : null);
      } catch {
      }
    };
    pollRef.current = () => void poll();
    void poll();
    return () => {
      stopped = true;
      pollRef.current = null;
    };
  }, [api, canReceive]);
  useEffect(
    () =>
      api.cache.onNotice((notice) => {
        if (!notice || notice.changes.some((change) => change.kind === CALL_CHANGE) || (Array.isArray(notice.many) && notice.many.includes(CALL_CHANGE))) pollRef.current?.();
      }),
    [api],
  );

  useEffect(() => {
    if (!taken) return;
    const timer = window.setTimeout(() => setTaken(null), TAKEN_MS);
    return () => window.clearTimeout(timer);
  }, [taken]);

  const liveId = call && live ? call.id : null;
  useEffect(() => {
    if (!liveId) return;
    const timer = window.setInterval(() => {
      void freshCall(api, liveId).then((fresh) => {
        if (!fresh) return;
        setCall(fresh);
        if (!mineRef.current(fresh)) api.cache.invalidate(...CALL_READS);
      });
    }, LIVE_POLL_MS);
    return () => {
      window.clearInterval(timer);
      pollRef.current?.();
    };
  }, [api, liveId]);

  const answer = async (incoming: Call) => {
    try {
      const answered = await api.call('calls.answer', { id: incoming.id });
      voice.join(incoming.id);
      setRinging(null);
      setCall(answered);
      setOpen(true);
    } catch (error) {
      setRinging(null);
      toast({ message: errorText(error), tone: 'danger' });
    }
  };
  const decline = (incoming: Call) => {
    declined.current.add(ringOf(incoming));
    voice.reject(incoming.id);
    setRinging(null);
  };

  const shown = ringing && !live ? 'ringing' : open ? (call ? 'call' : 'dial') : taken && taken.answeredBy !== me ? 'taken' : null;
  const keyboard = useKeyboard();
  const bar = useTopBarSlot();
  const focused = useMatches({ select: (matches) => matches.some((m) => m.staticData.focus === true) });
  const prepareDialer = () => {
    if (!open && !call && !ringing) prepareNumbers(api);
  };
  const toggle = (inBar: boolean) => (
    <Button
      variant={live || ringing ? 'primary' : inBar ? 'ghost' : 'secondary'}
      {...(inBar ? { size: 'icon' as const } : {})}
      className={cn(inBar ? '' : 'size-11 rounded-full p-0', ringing && !live ? 'animate-pulse' : '')}
      aria-expanded={open}
      onPointerEnter={prepareDialer}
      onPointerDown={prepareDialer}
      onFocus={prepareDialer}
      aria-label={live ? t('phone.onCall') : t('phone.open')}
      onClick={() => (open ? close() : setOpen(true))}
      data-testid="softphone-toggle"
    >
      <Icon icon={live ? PhoneForwarded : Phone} />
    </Button>
  );

  return (
    <>
      {bar ? createPortal(<Tooltip label={live ? t('phone.onCall') : t('phone.open')}>{toggle(true)}</Tooltip>, bar) : null}
      <div
        className={cn(
          'pointer-events-none fixed z-40 flex flex-col items-end gap-2 docked:end-94',
          bar ? 'start-3 end-3 top-top-bar bottom-3 pt-2 md:start-auto md:end-4' : shown ? 'bottom-3 end-3 start-3 md:bottom-4 md:end-4 md:start-auto' : 'bottom-3 end-3 md:bottom-4 md:end-4',
          !bar && focused && !shown && !live && !ringing ? 'hidden' : '',
          keyboard.inset > 0 && 'mb-(--keyboard-inset)',
        )}
        style={{ '--keyboard-inset': keyboard.inset > 0 ? `${String(keyboard.inset)}px` : undefined } as CSSProperties}
        data-testid="softphone"
        data-voice={voice.state}
      >
        {shown ? (
          <section
            aria-label={t('phone.title')}
            className={cn('pointer-events-auto flex w-full flex-col gap-3 overflow-y-auto rounded-lg border border-border bg-surface p-4 text-text shadow-card md:w-80', bar ? 'max-h-full' : 'max-h-dvh')}
            data-testid="softphone-panel"
          >
            <header className="flex items-center justify-between gap-2">
              <div className="flex min-w-0 flex-col">
                <h2 className="text-title-sm">{t('phone.title')}</h2>
                {shown === 'dial' ? null : <VoiceLine voice={voice} />}
              </div>
              <div className="flex items-center gap-1">
                <Button asChild size="icon-sm" variant="ghost" className={TAP} aria-label={t('phone.log.open')}>
                  <Link to="/s/$subAccountId/conversations/calls" params={{ subAccountId: api.subAccountId }} data-testid="softphone-log">
                    <Icon icon={History} size="sm" />
                  </Link>
                </Button>
                {shown === 'ringing' || shown === 'taken' ? null : (
                  <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('shell.close')} onClick={close} data-testid="softphone-close">
                    <Icon icon={X} size="sm" />
                  </Button>
                )}
              </div>
            </header>
            {shown === 'ringing' && ringing ? (
              <Incoming call={ringing} onAnswer={() => void answer(ringing)} onDecline={() => decline(ringing)} />
            ) : shown === 'taken' && taken?.answeredBy ? (
              <Taken call={taken} by={taken.answeredBy} />
            ) : shown === 'call' && call ? (
              <LiveCall
                call={call}
                voice={voice}
                onChange={setCall}
                onClose={() => {
                  setCall(null);
                  setAsk(null);
                }}
              />
            ) : (
              <Dialer initial={ask} onCall={setCall} voice={voice} onNavigate={close} />
            )}
          </section>
        ) : null}
        {bar ? null : <span className={cn('pointer-events-auto', shown ? 'hidden md:inline-flex' : 'inline-flex')}>{toggle(false)}</span>}
      </div>
    </>
  );
}
