// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Notice, Skeleton } from '@mados/ui';
import { useCallback, useEffect, useRef, useState } from 'react';
import { useApi } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { LiveRoom, type LiveRoomNames } from '../shared/live-room.tsx';

export function LiveSessionRoom({ sessionId, onLeave, onJoined }: { sessionId: string; onLeave: () => void; onJoined?: (session: { title: string }) => void }) {
  const { t } = useApp();
  const api = useApi();
  const [joined, setJoined] = useState<ToolOutput<'memberships.live.join'> | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const leaveRef = useRef(onLeave);
  leaveRef.current = onLeave;
  const joinedRef = useRef(onJoined);
  joinedRef.current = onJoined;
  const leave = useCallback(() => leaveRef.current(), []);
  const names = useCallback<LiveRoomNames>(
    (identities) =>
      api
        .call('memberships.live.names', { id: sessionId, identities: [...identities] })
        .then((answer) => new Map(answer.people.map((p) => [p.identity, p.name]))),
    [api, sessionId],
  );
  useEffect(() => {
    let live = true;
    api.call('memberships.live.join', { id: sessionId }).then(
      (answer) => {
        if (!live) return;
        setJoined(answer);
        joinedRef.current?.(answer);
      },
      (caught: unknown) => live && setProblem(caught instanceof ToolCallError ? caught.message : String(caught)),
    );
    return () => {
      live = false;
    };
  }, [api, sessionId]);
  if (problem) return <Notice tone="danger" title={t('portal.live.room.refused')} description={problem} data-testid="live-refused" />;
  if (!joined)
    return (
      <div className="flex flex-col gap-2" aria-busy="true">
        <Skeleton className="aspect-video w-full" />
      </div>
    );
  if (joined.roomUrl === null) return <Notice tone="info" title={t('portal.live.room.notSetUp')} data-testid="live-not-set-up" />;
  return (
    <LiveRoom
      url={joined.roomUrl}
      token={joined.joinToken}
      recording={joined.recordingNotice}
      watchOnly={joined.watchOnly}
      names={names}
      onLeave={leave}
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
  );
}
