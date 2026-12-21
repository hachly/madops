// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Button,
  Dialog,
  DialogContent,
  EmptyState,
  FieldRow,
  Icon,
  Input,
  Mono,
  Notice,
  PageHeader,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Skeleton,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Badge,
  Textarea,
  cn,
} from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { SetupCard } from '../../shared/setup-card.tsx';
import { NotebookPen, Phone, PhoneIncoming, PhoneMissed, PhoneOutgoing, Settings } from 'lucide-react';
import { useState } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { fromZonedInput } from '../../i18n/format.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { ModulePage } from '../../pages/module-page.tsx';
import { PersonName } from '../../shared/people.tsx';
import { contactKind } from '../../records/kinds.ts';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { useWideMenu } from '../../shell/frame.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { ContactLabel } from '../../conversations/contact-name.tsx';
import { useContactPage } from '../../shared/contact-page.ts';
import { RecordingPlayer, TranscriptButton } from './recording.tsx';
import { useDial } from './dial.ts';
import { CALL_READS, clock, otherParty, type Call } from './types.ts';
import { displayPhone } from '@mados/shared/phone';

type Direction = 'all' | 'inbound' | 'outbound';

const TONE: Partial<Record<Call['status'], 'success' | 'danger' | 'warning' | 'neutral'>> = {
  completed: 'success',
  'in-progress': 'success',
  missed: 'danger',
  failed: 'danger',
  blocked: 'danger',
  busy: 'warning',
  voicemail: 'warning',
  ringing: 'warning',
};

function LogCallDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const { t, prefs } = useApp();
  const api = useApi();
  const toast = useToast();
  const [contactId, setContactId] = useState<string | null>(null);
  const [direction, setDirection] = useState<'inbound' | 'outbound'>('outbound');
  const [when, setWhen] = useState('');
  const [minutes, setMinutes] = useState('5');
  const [outcome, setOutcome] = useState('');
  const [note, setNote] = useState('');
  const [problem, setProblem] = useState<string | null>(null);
  const at = when ? fromZonedInput(when, prefs.timeZone) : new Date().toISOString();
  const save = async () => {
    if (!contactId || !at) return;
    setProblem(null);
    try {
      await api.call('calls.log', {
        contactId,
        direction,
        at,
        durationSeconds: Math.max(0, Math.round(Number(minutes) * 60)),
        ...(outcome.trim() ? { outcome: outcome.trim() } : {}),
        ...(note.trim() ? { note: note.trim() } : {}),
      });
      api.cache.invalidate(...CALL_READS);
      toast({ message: t('phone.log.logged') });
      onOpenChange(false);
    } catch (error) {
      setProblem(error instanceof ToolCallError ? error.message : String(error));
    }
  };
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent title={t('phone.log.add')} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3">
          <RecordPicker kind={contactKind} label={t('phone.log.contact')} value={contactId} onChange={setContactId} />
          <FieldRow label={t('phone.log.direction')}>
            <Select value={direction} onValueChange={(v) => setDirection(v as 'inbound' | 'outbound')}>
              <SelectTrigger aria-label={t('phone.log.direction')}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="outbound">{t('phone.direction.outbound')}</SelectItem>
                <SelectItem value="inbound">{t('phone.direction.inbound')}</SelectItem>
              </SelectContent>
            </Select>
          </FieldRow>
          <FieldRow label={t('phone.log.when', { zone: prefs.timeZone })}>
            <Input type="datetime-local" value={when} onChange={(e) => setWhen(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('phone.log.minutes')}>
            <Input type="number" min={0} step={1} value={minutes} onChange={(e) => setMinutes(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('phone.log.outcome')}>
            <Input value={outcome} onChange={(e) => setOutcome(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('phone.log.note')}>
            <Textarea value={note} onChange={(e) => setNote(e.target.value)} />
          </FieldRow>
          {problem ? <Notice tone="danger" title={t('phone.log.refused')} description={problem} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={() => onOpenChange(false)}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!contactId || !at} onClick={() => void save()} data-testid="log-call-save">
              {t('phone.log.save')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function callFacts(call: Call) {
  const missed = call.direction === 'inbound' && (call.status === 'missed' || call.status === 'voicemail');
  const length = call.durationSeconds ?? 0;
  const recorded = !call.recording.unavailable && (call.recording.state === 'recording' || call.recording.state === 'stopped' || (call.status === 'voicemail' && call.recording.state !== 'expired'));
  return { missed, length, recorded };
}

function CallRow({ call, contacts }: { call: Call; contacts: ReturnType<typeof useContactPage> }) {
  const { t, format } = useApp();
  const dial = useDial();
  const { missed, length, recorded } = callFacts(call);
  return (
    <TableRow data-testid="call-row" data-status={call.status}>
      <TableCell>
        <span className="flex items-center gap-2">
          <Icon
            icon={missed ? PhoneMissed : call.direction === 'inbound' ? PhoneIncoming : PhoneOutgoing}
            size="sm"
            className={missed ? 'text-danger' : 'text-text-muted'}
            aria-label={t(call.direction === 'inbound' ? 'phone.direction.inbound' : 'phone.direction.outbound')}
          />
          {call.contactId ? <ContactLabel row={contacts.rows.get(call.contactId)} loading={contacts.loading} className="truncate text-body-medium text-text" /> : <Mono>{displayPhone(otherParty(call))}</Mono>}
        </span>
      </TableCell>
      <TableCell>{call.contactId ? <Mono className="text-mono-meta text-text-secondary">{displayPhone(otherParty(call))}</Mono> : null}</TableCell>
      <TableCell>
        <span className="flex items-center gap-1">
          <Badge tone={TONE[call.status] ?? 'neutral'}>{t(`phone.status.${call.status}` as MessageKey)}</Badge>
          {call.logged ? <Badge>{t('phone.log.loggedBadge')}</Badge> : null}
        </span>
        {call.outcome ? <span className="block text-caption text-text-muted">{call.outcome}</span> : null}
      </TableCell>
      <TableCell>{call.userId ? <PersonName userId={call.userId} /> : call.answeredBy ? <PersonName userId={call.answeredBy} /> : null}</TableCell>
      <TableCell>
        <Mono className="text-mono-meta">{length > 0 ? clock(length) : t('phone.log.noLength')}</Mono>
      </TableCell>
      <TableCell>
        <Mono className="text-mono-meta text-text-secondary">{format.dateTime(new Date(call.startedAt))}</Mono>
      </TableCell>
      <TableCell>
        <span className="flex flex-wrap items-center justify-end gap-1">
          {call.recording.unavailable ? <span className="text-caption text-text-muted">{t('conversations.call.recordingFailed')}</span> : null}
          {recorded && length > 0 ? <RecordingPlayer callId={call.id} /> : null}
          {call.transcription.state !== 'off' || call.byAiAgent ? <TranscriptButton callId={call.id} /> : null}
          <Button
            size="icon-sm"
            variant="ghost"
            aria-label={t('phone.log.callBack')}
            onClick={() => dial(call.contactId ? { contactId: call.contactId } : { number: otherParty(call) })}
            data-testid="call-back"
          >
            <Icon icon={Phone} size="sm" />
          </Button>
        </span>
      </TableCell>
    </TableRow>
  );
}

function CallItem({ call, contacts }: { call: Call; contacts: ReturnType<typeof useContactPage> }) {
  const { t, format } = useApp();
  const dial = useDial();
  const { missed, length, recorded } = callFacts(call);
  const taker = call.userId ?? call.answeredBy;
  const words = call.transcription.state !== 'off' || call.byAiAgent;
  return (
    <li className="flex flex-col gap-2 border-b border-border py-3" data-testid="call-row" data-status={call.status}>
      <div className="flex items-start gap-3">
        <Icon
          icon={missed ? PhoneMissed : call.direction === 'inbound' ? PhoneIncoming : PhoneOutgoing}
          size="sm"
          className={cn('mt-1 shrink-0', missed ? 'text-danger' : 'text-text-muted')}
          aria-label={t(call.direction === 'inbound' ? 'phone.direction.inbound' : 'phone.direction.outbound')}
        />
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          <div className="flex min-w-0 items-center gap-2">
            {call.contactId ? <ContactLabel row={contacts.rows.get(call.contactId)} loading={contacts.loading} className="min-w-0 truncate text-body-medium text-text" /> : <Mono className="min-w-0 truncate text-body-medium">{displayPhone(otherParty(call))}</Mono>}
            <Badge tone={TONE[call.status] ?? 'neutral'}>{t(`phone.status.${call.status}` as MessageKey)}</Badge>
            {call.logged ? <Badge>{t('phone.log.loggedBadge')}</Badge> : null}
          </div>
          <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-small text-text-muted">
            {call.contactId ? <Mono className="text-mono-meta">{displayPhone(otherParty(call))}</Mono> : null}
            {length > 0 ? <Mono className="text-mono-meta">{clock(length)}</Mono> : null}
            <Mono className="text-mono-meta">{format.dateTime(new Date(call.startedAt))}</Mono>
            {taker ? (
              <span className="inline-flex min-w-0 items-center gap-1">
                {t('phone.log.user')}
                <PersonName userId={taker} />
              </span>
            ) : null}
          </div>
          {call.outcome ? <span className="text-caption text-text-muted">{call.outcome}</span> : null}
        </div>
        <Button
          size="icon"
          variant="ghost"
          className="-me-2 shrink-0"
          aria-label={t('phone.log.callBack')}
          onClick={() => dial(call.contactId ? { contactId: call.contactId } : { number: otherParty(call) })}
          data-testid="call-back"
        >
          <Icon icon={Phone} size="sm" />
        </Button>
      </div>
      {call.recording.unavailable || (recorded && length > 0) || words ? (
        <div className="flex flex-wrap items-center gap-2 ps-7">
          {call.recording.unavailable ? <span className="text-caption text-text-muted">{t('conversations.call.recordingFailed')}</span> : null}
          {recorded && length > 0 ? <RecordingPlayer callId={call.id} /> : null}
          {words ? <TranscriptButton callId={call.id} /> : null}
        </div>
      ) : null}
    </li>
  );
}

function CallLog({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  const [direction, setDirection] = useState<Direction>('all');
  const [cursor, setCursor] = useState<string | null>(null);
  const [logging, setLogging] = useState(false);
  const numbers = useToolQuery('phone-numbers.list', {});
  const page = useToolQuery('calls.list', { limit: 50, ...(direction === 'all' ? {} : { direction }), ...(cursor ? { cursor } : {}) });
  const calls = page.data?.calls ?? [];
  const contacts = useContactPage(calls.flatMap(call => call.contactId ? [call.contactId] : []));
  const wide = useWideMenu();
  return (
    <div className="flex h-full min-h-0 flex-col" data-testid="calls-page">
      <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto p-4 md:p-6">
        <PageHeader
          className="p-0 md:px-0"
          title={t('phone.log.title')}
          actions={
            <>
              <Button asChild variant="ghost">
                <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'phone-numbers' }} aria-label={t('phone.log.settingsLink')} className="pointer-coarse:min-w-control" data-testid="calls-settings">
                  <Icon icon={Settings} size="sm" />
                  <span className="hidden sm:inline">{t('phone.log.settingsLink')}</span>
                </Link>
              </Button>
              <Select
                value={direction}
                onValueChange={(v) => {
                  setDirection(v as Direction);
                  setCursor(null);
                }}
              >
                <SelectTrigger aria-label={t('phone.log.direction')} className="w-40" data-testid="calls-direction">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="all">{t('phone.direction.all')}</SelectItem>
                  <SelectItem value="inbound">{t('phone.direction.inbound')}</SelectItem>
                  <SelectItem value="outbound">{t('phone.direction.outbound')}</SelectItem>
                </SelectContent>
              </Select>
              <Button onClick={() => setLogging(true)} data-testid="log-call">
                <Icon icon={NotebookPen} size="sm" />
                {t('phone.log.add')}
              </Button>
            </>
          }
        />
        <SetupCard id="phone" subAccountId={subAccountId} missing={numbers.data ? numbers.data.numbers.length === 0 : undefined} title={t('phone.setup.title')} action={t('phone.setup.action')} section="phone-numbers" />
        {page.error ? (
          <Notice
            tone="danger"
            title={t('phone.log.error')}
            description={page.error.message}
            action={
              <Button size="sm" onClick={() => void page.refresh()}>
                {t('records.retry')}
              </Button>
            }
          />
        ) : page.loading ? (
          <div className="flex flex-col gap-2">
            {Array.from({ length: 5 }, (_, i) => (
              <Skeleton key={i} className="w-full" />
            ))}
          </div>
        ) : calls.length === 0 ? (
          <EmptyState icon={Phone} title={t('phone.log.empty')} />
        ) : !wide ? (
          <ul aria-label={t('phone.log.title')} className="-mt-2 flex flex-col">
            {calls.map((call) => (
              <CallItem key={call.id} call={call} contacts={contacts} />
            ))}
          </ul>
        ) : (
          <Table aria-label={t('phone.log.title')}>
            <TableHeader>
              <TableRow>
                <TableHead>{t('phone.log.who')}</TableHead>
                <TableHead>{t('phone.log.number')}</TableHead>
                <TableHead>{t('phone.log.result')}</TableHead>
                <TableHead>{t('phone.log.user')}</TableHead>
                <TableHead>{t('phone.log.length')}</TableHead>
                <TableHead>{t('phone.log.at')}</TableHead>
                <TableHead>
                  <span className="sr-only">{t('phone.log.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {calls.map((call) => (
                <CallRow key={call.id} call={call} contacts={contacts} />
              ))}
            </TableBody>
          </Table>
        )}
        {page.data?.cursor ? (
          <Button className="w-fit" onClick={() => setCursor(page.data?.cursor ?? null)}>
            {t('phone.log.older')}
          </Button>
        ) : null}
      </div>
      <LogCallDialog open={logging} onOpenChange={setLogging} />
    </div>
  );
}

export function CallsScreen() {
  const { subAccountId } = useParams({ from: '/s/$subAccountId/conversations/calls' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="conversations" />;
  return <CallLog key={subAccountId} subAccountId={subAccountId} />;
}
