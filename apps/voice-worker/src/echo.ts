// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { voice } from '@livekit/agents';
import { ApmProcessReverseStreamRequest, ApmProcessStreamRequest, FfiHandle, FfiRequest, FfiResponse, NewApmRequest, livekitFfiRequest, livekitRetrievePtr } from '@livekit/rtc-ffi-bindings';
import { FrameProcessor, type AudioFrame, type AudioSource } from '@livekit/rtc-node';

const STEP_MS = 10;
const ask = (message: FfiRequest['message']): FfiResponse['message'] => FfiResponse.fromBinary(livekitFfiRequest(new FfiRequest({ message }).toBinary())).message;

export class EchoCanceller extends FrameProcessor<AudioFrame> {
  readonly #failed: (error: unknown) => void;
  #apm: FfiHandle | undefined;
  #ahead = new Int16Array(0);
  #rate = 24_000;
  #toldUntil = 0;

  constructor(failed: (error: unknown) => void) {
    super();
    this.#failed = failed;
    try {
      const made = ask({ case: 'newApm', value: new NewApmRequest({ echoCancellerEnabled: true, gainControllerEnabled: false, highPassFilterEnabled: false, noiseSuppressionEnabled: false }) });
      const id = made.case === 'newApm' ? made.value.apm?.handle?.id : undefined;
      if (id === undefined) throw new Error('LiveKit made no echo canceller');
      this.#apm = new FfiHandle(id);
    } catch (error) {
      failed(error);
    }
  }

  follow(output: voice.AudioOutput | null): void {
    this.#guard(() => {
      let at = output as unknown as { audioSource?: AudioSource; nextInChain?: unknown } | undefined;
      while (at && !at.audioSource) at = at.nextInChain as typeof at;
      const source = at?.audioSource;
      if (!source) throw new Error("The agent's sound was not found, so its echo can't be told apart");
      const [capture, clear] = [source.captureFrame.bind(source), source.clearQueue.bind(source)];
      source.captureFrame = (frame) => {
        this.#guard(() => {
          this.#tell();
          this.#rate = frame.sampleRate;
          const ahead = new Int16Array(this.#ahead.length + frame.data.length);
          ahead.set(this.#ahead);
          ahead.set(frame.data, this.#ahead.length);
          this.#ahead = ahead;
        });
        return capture(frame);
      };
      source.clearQueue = () => {
        this.#guard(() => this.#tell());
        this.#ahead = new Int16Array(0);
        clear();
      };
    });
  }

  process(frame: AudioFrame): AudioFrame {
    this.#guard(() => {
      this.#tell();
      const step = (frame.sampleRate * STEP_MS) / 1_000;
      for (let i = 0; i < frame.data.length; i += step) this.#run('apmProcessStream', frame.data.subarray(i, i + step), frame.sampleRate);
    });
    return frame;
  }

  isEnabled(): boolean {
    return this.#apm !== undefined;
  }

  setEnabled(): void {}

  close(): void {
    this.#apm?.dispose();
    this.#apm = undefined;
  }

  #tell(): void {
    const step = (this.#rate * STEP_MS) / 1_000;
    this.#toldUntil ||= performance.now();
    for (; this.#toldUntil + STEP_MS <= performance.now(); this.#toldUntil += STEP_MS) {
      const played = new Int16Array(step);
      played.set(this.#ahead.subarray(0, step));
      this.#ahead = this.#ahead.subarray(step);
      this.#run('apmProcessReverseStream', played, this.#rate);
    }
  }

  #run(which: 'apmProcessStream' | 'apmProcessReverseStream', data: Int16Array, sampleRate: number): void {
    if (!this.#apm) return;
    if (data.length * 1_000 !== sampleRate * STEP_MS) throw new Error(`The echo canceller takes ${STEP_MS} ms at a time, not ${data.length} samples at ${sampleRate} Hz`);
    const value = { apmHandle: this.#apm.handle, dataPtr: livekitRetrievePtr(new Uint8Array(data.buffer, data.byteOffset, data.byteLength)), size: data.byteLength, sampleRate, numChannels: 1 };
    const done = ask(which === 'apmProcessStream' ? { case: which, value: new ApmProcessStreamRequest(value) } : { case: which, value: new ApmProcessReverseStreamRequest(value) });
    if (done.case === which && done.value.error) throw new Error(done.value.error);
  }

  #guard(work: () => void): void {
    if (!this.#apm) return;
    try {
      work();
    } catch (error) {
      this.close();
      this.#failed(error);
    }
  }
}
