// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Notice, Skeleton } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { useCallback, useEffect, useRef, useState } from 'react';
import type { ToolOutput } from '../api/tools.generated.ts';
import { ToolCallError } from '../api/tools.ts';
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
  const { t } = useApp();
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
      (caught: unknown) => live && setProblem(caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) })),
    );
    return () => {
      live = false;
    };
  }, [open, tick]);

  const waiting = watch !== null && watch.roomUrl === null && watch.stream === null && !watch.ended;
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
      {problem ? (
        <Notice tone="danger" title={problem.code === 'not_found' ? t('sites.webinar.watch.gone') : t('sites.webinar.watch.refused')} description={problem.code === 'not_found' ? t('sites.webinar.watch.goneHint') : problem.message} data-testid="webinar-watch-refused" />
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
            chatEmpty: t('portal.live.room.chatEmpty'),
            message: t('portal.live.room.message'),
            send: t('portal.live.room.send'),
            someone: t('portal.live.room.someone'),
          }}
        />
      ) : watch.stream ? (
        <div ref={box}>
          <VideoPlayer stream={watch.stream} testId="webinar-recording" />
        </div>
      ) : watch.ended ? (
        <Notice tone="info" title={t('sites.webinar.watch.ended')} description={t('sites.webinar.watch.endedHint')} data-testid="webinar-watch-ended" />
      ) : (
        <div className="flex flex-col gap-3">
          {recording ? <RecordingNotice text={t('portal.live.room.recording')} /> : null}
          <Notice tone="info" title={t('sites.webinar.watch.notYet')} description={t('sites.webinar.watch.notYetHint')} data-testid="webinar-watch-waiting" />
        </div>
      )}
    </main>
  );
}
