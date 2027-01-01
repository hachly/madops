// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Notice, Skeleton } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { useCallback, useEffect, useRef, useState } from 'react';
import type { ToolOutput } from '../api/tools.generated.ts';
import { type ToolCallError, errorOf } from '../api/tools.ts';
import { visitorForLink, type VisitorClient } from '../api/visitor.ts';
import { useApp } from '../app-context.tsx';
import { VideoPlayer } from '../portal/video-player.tsx';
import { LiveRoom, RecordingNotice } from '../shared/live-room.tsx';

type Watch = ToolOutput<'sites.webinars.watch'>;

const AGAIN_MS = 30_000;
const DEVICE = 'madops.webinar.device';

function deviceToken(): string {
  try {
    const kept = localStorage.getItem(DEVICE);
    if (kept && kept.length >= 8) return kept;
    const made = crypto.randomUUID();
    localStorage.setItem(DEVICE, made);
    return made;
  } catch {
    return crypto.randomUUID();
  }
}

function roomOf(roomUrl: string): { url: string; token: string } | null {
  try {
    const parsed = new URL(roomUrl);
    const token = parsed.searchParams.get('access_token');
    parsed.search = '';
    return token ? { url: parsed.href.replace(/\/$/, ''), token } : null;
  } catch {
    return null;
  }
}

export function WebinarWatchScreen() {
  const { token } = useParams({ strict: false });
  return <WebinarWatch key={token} token={token ?? ''} />;
}

function WebinarWatch({ token }: { token: string }) {
  const { t, format } = useApp();
  const device = useRef(deviceToken());
  const client = useRef<VisitorClient | null>(null);
  const [watch, setWatch] = useState<Watch | null>(null);
  const [problem, setProblem] = useState<ToolCallError | null>(null);
  const [tick, setTick] = useState(0);

  const open = useCallback(async () => {
    const input = { token, deviceToken: device.current };
    if (client.current) return client.current.call('sites.webinars.watch', input);
    const found = await visitorForLink((c) => c.call('sites.webinars.watch', input));
    client.current = found.client;
    if (found.error) throw found.error;
    return found.data;
  }, [token]);

  useEffect(() => {
    let live = true;
    open().then(
      (answer) => {
        if (!live) return;
        setProblem(null);
        setWatch(answer);
      },
      (caught: unknown) => live && setProblem(errorOf(caught)),
    );
    return () => {
      live = false;
    };
  }, [open, tick]);

  const waiting = watch !== null && watch.roomUrl === null && watch.stream === null && (!watch.ended || watch.replay !== null);
  useEffect(() => {
    if (!waiting) return;
    const timer = window.setTimeout(() => setTick((n) => n + 1), AGAIN_MS);
    return () => window.clearTimeout(timer);
  }, [waiting, tick]);

  const box = useRef<HTMLDivElement>(null);
  const position = watch?.positionSeconds ?? 0;
  useEffect(() => {
    const video = box.current?.querySelector('video');
    if (!video || position <= 0) return;
    const start = () => {
      if (video.currentTime < position - 2) video.currentTime = position;
    };
    video.addEventListener('loadedmetadata', start);
    return () => video.removeEventListener('loadedmetadata', start);
  }, [watch?.stream, position]);

  const room = watch?.roomUrl ? roomOf(watch.roomUrl) : null;
  const recording = watch?.recordingNotice === true;
  return (
    <main className="flex min-h-dvh flex-col items-stretch justify-center bg-surface p-4 text-text" data-testid="webinar-watch">
      {problem?.code === 'forbidden' && client.current ? (
        <OpenedElsewhere client={client.current} token={token} />
      ) : problem ? (
        <Notice tone="danger" title={problem.code === 'not_found' ? t('sites.webinar.watch.gone') : problem.message} description={problem.code === 'not_found' ? t('sites.webinar.watch.goneHint') : undefined} data-testid="webinar-watch-refused" />
      ) : watch === null ? (
        <Skeleton className="aspect-video w-full" />
      ) : room ? (
        <LiveRoom
          url={room.url}
          token={room.token}
          recording={recording}
          watchOnly
          onLeave={() => setTick((n) => n + 1)}
          text={{
            connecting: t('portal.live.room.connecting'),
            failed: t('portal.live.room.failed'),
            recording: t('portal.live.room.recording'),
            mic: t('portal.live.room.mic'),
            camera: t('portal.live.room.camera'),
            share: t('portal.live.room.share'),
            leave: t('portal.live.room.leave'),
            chat: t('portal.live.room.chat'),
            message: t('portal.live.room.message'),
            send: t('portal.live.room.send'),
            someone: t('portal.live.room.someone'),
          }}
        />
      ) : watch.stream ? (
        <div ref={box} className="mx-auto flex w-full max-w-5xl flex-col gap-3">
          <VideoPlayer stream={watch.stream} testId={watch.replay ? 'webinar-replay' : 'webinar-recording'} />
          {watch.replay ? <p className="text-body text-text-secondary">{t('sites.webinar.watch.replayUntil', { date: format.date(new Date(watch.replay.until)) })}</p> : null}
        </div>
      ) : watch.replay ? (
        <Notice tone="info" title={t('sites.webinar.watch.replaySoon')} description={t('sites.webinar.watch.replaySoonHint')} data-testid="webinar-replay-soon" />
      ) : watch.ended ? (
        <Notice tone="info" title={t('sites.webinar.watch.ended')} data-testid="webinar-watch-ended" />
      ) : (
        <div className="flex flex-col gap-3">
          {recording ? <RecordingNotice text={t('portal.live.room.recording')} /> : null}
          <Notice tone="info" title={t('sites.webinar.watch.notYet')} data-testid="webinar-watch-waiting" />
        </div>
      )}
    </main>
  );
}

function OpenedElsewhere({ client, token }: { client: VisitorClient; token: string }) {
  const { t } = useApp();
  const [state, setState] = useState<'idle' | 'sending' | 'sent'>('idle');
  const [failed, setFailed] = useState<string | null>(null);
  const send = async () => {
    setState('sending');
    setFailed(null);
    try {
      await client.call('sites.webinars.links.send', { token });
      setState('sent');
    } catch (caught) {
      setFailed(errorOf(caught).message);
      setState('idle');
    }
  };
  if (state === 'sent') return <Notice tone="success" title={t('sites.webinar.watch.linkSent')} description={t('sites.webinar.watch.linkSentHint')} data-testid="webinar-link-sent" />;
  return (
    <div className="mx-auto flex w-full max-w-100 flex-col gap-3">
      <Notice tone="info" title={t('sites.webinar.watch.refused')} description={t('sites.webinar.watch.refusedHint')} data-testid="webinar-watch-refused" />
      {failed ? <Notice tone="danger" title={failed} /> : null}
      <Button variant="primary" disabled={state === 'sending'} onClick={() => void send()} data-testid="webinar-link-send">
        {t('sites.webinar.watch.sendLink')}
      </Button>
    </div>
  );
}
