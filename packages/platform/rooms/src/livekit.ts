// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { AccessToken, EgressClient, EgressStatus, EncodedFileOutput, EncodedFileType, GCPUpload, RoomServiceClient, type EgressInfo } from 'livekit-server-sdk';
import type { LiveRooms } from './rooms.ts';

export interface LiveKitMeetingOptions {
  url: string;
  apiKey: string;
  apiSecret: string;
  emptyTimeoutSeconds?: number;
  recordings?: { bucket: string; prefix: string; credentials?: string; read(object: string): Promise<Buffer | null> };
  finishWithinMs?: number;
}

const WRITING = new Set<EgressStatus>([EgressStatus.EGRESS_STARTING, EgressStatus.EGRESS_ACTIVE, EgressStatus.EGRESS_ENDING]);
const POLL_MS = 2_000;
const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

export function liveKitMeetingRooms(options: LiveKitMeetingOptions): LiveRooms {
  const rooms = new RoomServiceClient(options.url, options.apiKey, options.apiSecret);
  const egress = new EgressClient(options.url, options.apiKey, options.apiSecret);
  const recordings = options.recordings;

  return {
    async createRoom(name, metadata = {}) {
      const room = await rooms.createRoom({ name, metadata: JSON.stringify(metadata), emptyTimeout: options.emptyTimeoutSeconds ?? 300 });
      return { room: room.name };
    },
    async token(room, identity, access = 'full') {
      const token = new AccessToken(options.apiKey, options.apiSecret, { identity, ttl: '2h' });
      token.addGrant(
        access === 'watch'
          ? { roomJoin: true, room, canPublish: false, canPublishSources: [], canPublishData: true, canSubscribe: true }
          : { roomJoin: true, room, canPublish: true, canSubscribe: true },
      );
      return token.toJwt();
    },
    async recording(room, on) {
      const active = await egress.listEgress({ roomName: room, active: true });
      if (!on) {
        for (const running of active) await egress.stopEgress(running.egressId);
        return;
      }
      if (active.length > 0) return;
      if (recordings === undefined) throw new Error('Recording live rooms is not set up here (no recordings bucket).');
      const file = new EncodedFileOutput({
        fileType: EncodedFileType.MP4,
        filepath: `${recordings.prefix}/${room}/{time}.mp4`,
        output: { case: 'gcp', value: new GCPUpload({ bucket: recordings.bucket, credentials: recordings.credentials ?? '' }) },
      });
      await egress.startRoomCompositeEgress(room, { file });
    },
    async close(room) {
      await rooms.deleteRoom(room);
    },
    async recordingFile(room) {
      if (recordings === undefined) return null;
      let done: EgressInfo[] = [];
      const tries = Math.max(1, Math.ceil((options.finishWithinMs ?? 60_000) / POLL_MS));
      for (let attempt = 1; attempt <= tries; attempt++) {
        const all = await egress.listEgress({ roomName: room });
        if (attempt === tries || !all.some((e) => WRITING.has(e.status))) {
          done = all.filter((e) => e.status === EgressStatus.EGRESS_COMPLETE);
          break;
        }
        await sleep(POLL_MS);
      }
      const files = done.flatMap((e) => e.fileResults).filter((f) => f.filename !== '');
      const longest = files.sort((a, b) => Number(b.duration - a.duration))[0];
      return longest === undefined ? null : recordings.read(longest.filename);
    },
  };
}
