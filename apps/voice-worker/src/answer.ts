// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { ParticipantKind, RoomEvent, type RemoteParticipant, type Room } from '@livekit/rtc-node';

const TOPIC = 'agent.signal';
const CHECK_MS = 500;
const WAIT_MARGIN_S = 15;
const CLOCK_SLACK_MS = 5_000;

export class Signals {
  answer: { at: unknown; heardAt: number } | null = null;
  machine = false;
  ended = false;
  readonly #listeners: (() => void)[] = [];

  constructor(room: Room) {
    room.on(RoomEvent.DataReceived, (payload: Uint8Array, _from?: RemoteParticipant, _kind?: unknown, topic?: string) => {
      if (topic !== TOPIC) return;
      let data: { answered?: unknown; at?: unknown; machine?: unknown; ended?: unknown };
      try {
        data = JSON.parse(new TextDecoder().decode(payload)) as typeof data;
      } catch {
        return;
      }
      if (data.answered === true) this.answer ??= { at: data.at, heardAt: Date.now() };
      this.machine ||= data.machine === true;
      this.ended ||= data.ended === true;
      for (const listener of this.#listeners) listener();
    });
  }

  watch(listener: () => void): void {
    this.#listeners.push(listener);
    listener();
  }
}

export interface AnswerOptions {
  room: Room;
  signals: Signals;
  ringSeconds: number | undefined;
  ask: () => Promise<Record<string, unknown>>;
  timeline: (line: Record<string, unknown>) => void;
  gaveUp: (why: string) => Promise<void>;
}

export function whenAnswered({ room, signals, ringSeconds, ask, timeline, gaveUp }: AnswerOptions): Promise<number | null> {
  return new Promise((resolve) => {
    let settled = false;
    let asking = false;
    let legAt = 0;
    let limit: ReturnType<typeof setTimeout> | undefined;

    const settle = (at: number | null): void => {
      if (settled) return;
      settled = true;
      clearInterval(checking);
      clearTimeout(limit);
      resolve(at);
    };
    const answered = (how: string, said: unknown, heardAt = Date.now()): void => {
      if (settled) return;
      const told = typeof said === 'number' && Number.isFinite(said) ? Math.min(said, Date.now()) : null;
      const at = told !== null && heardAt - told <= CLOCK_SLACK_MS ? told : heardAt;
      if (at !== told) timeline({ kind: 'warning', warning: 'The answer came with no usable time of its own, so the call counts from when the voice worker heard of it.' });
      timeline({ kind: 'tool', tool: 'answered (room first)', ms: legAt > 0 ? Math.max(0, at - legAt) : 0, outcome: `${how}, ${Math.max(0, Date.now() - at)} ms after` });
      settle(at);
    };
    const checking = setInterval(() => {
      if (asking) return;
      asking = true;
      void ask()
        .then((data) => {
          const result = data['result'] as { answered?: unknown; at?: unknown; ended?: unknown } | undefined;
          if (result?.answered === true) answered('by asking', result.at);
          else if (result?.ended === true) settle(null);
        })
        .catch(() => undefined)
        .finally(() => (asking = false));
    }, CHECK_MS);

    const legJoined = (p: RemoteParticipant): void => {
      if (p.kind !== ParticipantKind.SIP || legAt > 0) return;
      legAt = Date.now();
      if (ringSeconds === undefined) return;
      const seconds = ringSeconds + WAIT_MARGIN_S;
      limit = setTimeout(() => {
        if (settled) return;
        settle(null);
        void gaveUp(`No answer and no end came ${seconds} s after the phone began to ring, so the call was closed with nothing said.`);
      }, seconds * 1_000);
    };
    for (const p of room.remoteParticipants.values()) legJoined(p);
    room.on(RoomEvent.ParticipantConnected, legJoined);
    room.on(RoomEvent.ParticipantDisconnected, (p: RemoteParticipant) => {
      if (p.kind === ParticipantKind.SIP) settle(null);
    });
    room.on(RoomEvent.Disconnected, () => settle(null));
    signals.watch(() => {
      if (signals.ended) settle(null);
      else if (signals.answer) answered('by signal', signals.answer.at, signals.answer.heardAt);
    });
  });
}
