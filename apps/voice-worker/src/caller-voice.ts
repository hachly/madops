// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { inference, VADEventType } from '@livekit/agents';
import { AudioStream, type RemoteTrack } from '@livekit/rtc-node';

const RATE = 16_000;

export class CallerVoice {
  talking = false;
  stoppedAt = 0;
  #agentTalking = false;
  #agentAt = 0;
  #measured = 0;
  readonly #vad = new inference.VAD();
  readonly #replied: (ms: number) => void;

  constructor(replied: (ms: number) => void) {
    this.#replied = replied;
  }

  async listen(track: RemoteTrack): Promise<void> {
    const ears = this.#vad.stream();
    void (async () => {
      for await (const event of ears) {
        if (event.type === VADEventType.START_OF_SPEECH) this.talking = true;
        if (event.type !== VADEventType.END_OF_SPEECH) continue;
        this.talking = false;
        this.stoppedAt = Date.now() - event.silenceDuration - event.inferenceDuration;
        if (this.#agentTalking && this.#agentAt < this.stoppedAt) this.#measured = this.stoppedAt;
        else this.#measure();
      }
    })().catch(() => undefined);
    for await (const frame of new AudioStream(track, RATE, 1)) ears.pushFrame(frame);
    ears.close();
  }

  agentTalks(talking: boolean): void {
    this.#agentTalking = talking;
    if (!talking) return;
    this.#agentAt = Date.now();
    if (!this.talking) this.#measure();
  }

  #measure(): void {
    if (this.stoppedAt <= this.#measured || this.#agentAt < this.stoppedAt) return;
    this.#measured = this.stoppedAt;
    this.#replied(Math.round(this.#agentAt - this.stoppedAt));
  }
}
