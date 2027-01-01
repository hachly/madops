// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Mono, Notice, Sheet, SheetContent, SheetTrigger, Skeleton } from '@mados/ui';
import { FileText, Pause, Play } from 'lucide-react';
import { useRef, useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { errorOf } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { clock } from './types.ts';
import { ReadNotice } from '../../settings/access.tsx';

interface Recording {
  url: string;
  expiresAt: string;
  durationSeconds: number;
  startsWithNotice: boolean;
  stoppedAtSecond: number | null;
}

export function RecordingPlayer({ callId }: { callId: string }) {
  const { t } = useApp();
  const api = useApi();
  const audio = useRef<HTMLAudioElement>(null);
  const [recording, setRecording] = useState<Recording | null>(null);
  const [playing, setPlaying] = useState(false);
  const [at, setAt] = useState(0);
  const [length, setLength] = useState(0);
  const [problem, setProblem] = useState<string | null>(null);
  const total = length || recording?.durationSeconds || 0;
  const press = (): void => {
    setProblem(null);
    if (!recording) {
      void api
        .call('calls.recording.get', { callId })
        .then((got) => (got.ready ? setRecording(got) : setProblem(t('phone.recording.notReady'))))
        .catch((error: unknown) => setProblem(errorOf(error).message));
      return;
    }
    const el = audio.current;
    if (!el) return;
    if (el.paused) void el.play().catch(() => setProblem(t('phone.recording.notReady')));
    else el.pause();
  };
  return (
    <span className="inline-flex flex-col gap-1" data-testid="recording">
      <span className="inline-flex h-10 w-72 max-w-full items-center gap-2 rounded-full border border-border bg-surface py-1 ps-1 pe-3 pointer-coarse:h-13">
        <Button size="icon-sm" variant="primary" className="pointer-coarse:size-control" aria-label={t(playing ? 'phone.recording.pause' : 'phone.recording.play')} onClick={press} data-testid="recording-play">
          <Icon icon={playing ? Pause : Play} size="sm" />
        </Button>
        <input
          type="range"
          className="h-1 min-w-0 flex-1 cursor-pointer accent-primary pointer-coarse:h-control"
          min={0}
          max={Math.max(1, Math.round(total))}
          step={1}
          value={Math.min(Math.round(at), Math.max(1, Math.round(total)))}
          disabled={!recording}
          aria-label={t('phone.recording.position')}
          onChange={(e) => {
            const to = Number(e.target.value);
            setAt(to);
            if (audio.current) audio.current.currentTime = to;
          }}
        />
        <Mono className="shrink-0 text-mono-meta text-text-muted">{recording ? `${clock(at)} / ${clock(total)}` : t('phone.recording.label')}</Mono>
      </span>
      {recording ? (
        <audio
          ref={audio}
          src={recording.url}
          autoPlay
          preload="metadata"
          className="hidden"
          onPlay={() => setPlaying(true)}
          onPause={() => setPlaying(false)}
          onEnded={() => setPlaying(false)}
          onTimeUpdate={(e) => setAt(e.currentTarget.currentTime)}
          onLoadedMetadata={(e) => setLength(Number.isFinite(e.currentTarget.duration) ? e.currentTarget.duration : 0)}
          onError={() => setProblem(t('phone.recording.notReady'))}
        >
          <track kind="captions" />
        </audio>
      ) : null}
      {recording && recording.stoppedAtSecond !== null ? <span className="text-caption text-text-muted">{t('phone.recording.stopped', { at: clock(recording.stoppedAtSecond) })}</span> : null}
      {problem ? <span className="text-caption text-danger">{problem}</span> : null}
    </span>
  );
}

function Said({ ours, who, at, text }: { ours: boolean; who: string; at: string | null; text: string }) {
  return (
    <li className={`flex flex-col gap-0.5 ${ours ? 'items-end' : 'items-start'}`}>
      <span className="text-caption text-text-muted">
        {who}
        {at === null ? null : (
          <>
            {' · '}
            <Mono className="text-mono-meta">{at}</Mono>
          </>
        )}
      </span>
      <p className={`max-w-xs whitespace-pre-wrap rounded-2xl px-3 py-2 text-message ${ours ? 'border border-accent-border bg-bubble-ai text-text' : 'bg-bubble-in text-text'}`}>{text}</p>
    </li>
  );
}

function AgentLeft({ at }: { at: number | null | undefined }) {
  const { t } = useApp();
  return typeof at === 'number' ? <p className="text-caption text-text-muted" data-testid="transcript-agent-left">{t('phone.transcript.agentLeft', { at: clock(at) })}</p> : null;
}

function Summary({ text, agentLeft }: { text: string | null | undefined; agentLeft: number | null | undefined }) {
  const { t } = useApp();
  return text ? (
    <section className="flex flex-col gap-1 rounded-lg border border-border bg-surface p-3" data-testid="call-summary">
      <span className="text-caption-medium text-text-secondary">{t('phone.transcript.summary')}</span>
      <p className="text-body text-text">{text}</p>
      <AgentLeft at={agentLeft} />
    </section>
  ) : null;
}

function AgentCallWords({ callId, logEntryId, summary }: { callId: string; logEntryId: string; summary: string | null }) {
  const { t } = useApp();
  const read = useToolQuery('live-ai-agents.log.get', { id: logEntryId });
  const agentLeft = useToolQuery('calls.transcript.get', { callId }).data?.agentLeftAtSecond;
  if (read.error) return <ReadNotice title={t('phone.transcript.error')} error={read.error} />;
  if (!read.data) return <Skeleton className="w-3/4" />;
  const entry = read.data;
  const began = Date.parse(entry.startedAt);
  const lines: { from: 'contact' | 'agent' | 'user'; text: string; at: string | null }[] =
    entry.transcript.length > 0 ? entry.transcript.map((l) => ({ from: l.from, text: l.text, at: clock((Date.parse(l.at) - began) / 1000) })) : (entry.heard ?? []).map((l) => ({ from: l.from, text: l.text, at: null }));
  const coming = entry.recording !== null && entry.recording.fileId === null && (entry.endedAt === null || (entry.recording.seconds > 0 && Date.now() - Date.parse(entry.endedAt) < 3_600_000));
  return (
    <div className="flex flex-col gap-4" data-testid="transcript">
      <Summary text={entry.summary ?? summary} agentLeft={agentLeft} />
      {lines.length === 0 ? <Notice title={t(coming ? 'phone.transcript.pending' : 'phone.transcript.skipped')} /> : null}
      <ol className="flex flex-col gap-3">
        {lines.map((line, i) => (
          <Said key={i} ours={line.from !== 'contact'} who={t(line.from === 'contact' ? 'phone.transcript.contact' : line.from === 'agent' ? 'phone.transcript.agent' : 'phone.transcript.you')} at={line.at} text={line.text} />
        ))}
      </ol>
      {lines.length > 0 ? <AgentLeft at={agentLeft} /> : null}
    </div>
  );
}

function TranscriptBody({ callId }: { callId: string }) {
  const { t } = useApp();
  const read = useToolQuery('calls.transcript.get', { callId });
  if (read.error) return <Notice title={t('phone.transcript.skipped')} />;
  if (!read.data) return <Skeleton className="w-3/4" />;
  const transcript = read.data;
  if (transcript.status !== 'ready') return <Notice title={t(transcript.status === 'pending' ? 'phone.transcript.pending' : 'phone.transcript.skipped')} description={transcript.reason ?? undefined} />;
  return (
    <div className="flex flex-col gap-4" data-testid="transcript">
      <Summary text={transcript.summary} agentLeft={transcript.agentLeftAtSecond} />
      <ol className="flex flex-col gap-3">
        {transcript.segments.map((segment, i) => (
          <Said key={i} ours={segment.speaker === 'user'} who={t(segment.speaker === 'user' ? 'phone.transcript.you' : segment.speaker === 'contact' ? 'phone.transcript.contact' : 'phone.transcript.other')} at={clock(segment.atSecond)} text={segment.text} />
        ))}
      </ol>
      <AgentLeft at={transcript.agentLeftAtSecond} />
    </div>
  );
}

function CallWords({ callId }: { callId: string }) {
  const agent = useToolQuery('live-ai-agents.calls.outcome', { callId, tests: true });
  if (agent.data) return <AgentCallWords callId={callId} logEntryId={agent.data.logEntryId} summary={agent.data.summary} />;
  if (agent.error) return <TranscriptBody callId={callId} />;
  return <Skeleton className="w-3/4" />;
}

export function TranscriptButton({ callId }: { callId: string }) {
  const { t } = useApp();
  return (
    <Sheet>
      <SheetTrigger asChild>
        <Button size="sm" variant="secondary" className="pointer-coarse:h-control" data-testid="transcript-open">
          <Icon icon={FileText} size="sm" />
          {t('phone.transcript.open')}
        </Button>
      </SheetTrigger>
      <SheetContent title={t('phone.transcript.title')} closeLabel={t('shell.close')}>
        <CallWords callId={callId} />
      </SheetContent>
    </Sheet>
  );
}
