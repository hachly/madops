// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { APIConnectionError, APIError, AudioByteStream, stt, type APIConnectOptions, type LanguageCode } from '@livekit/agents';
import { decode, encode } from '@msgpack/msgpack';

const SAMPLE_RATE = 16_000;
const FRAME_SAMPLES = SAMPLE_RATE / 25;
const OPEN_MS = 5_000;

type Turn = { is: 'ready' } | { is: 'speaking' } | { is: 'words' | 'early' | 'final'; text: string } | { is: 'failed'; message: string; again: boolean };

interface Wire {
  label: string;
  url: (language: string) => string;
  headers: Record<string, string>;
  hello: ((language: string) => Uint8Array) | null;
  audio: (pcm: Uint8Array) => string | Uint8Array;
  read: (data: string | ArrayBuffer) => Turn | null;
}

const text = (v: unknown): string => (typeof v === 'string' ? v.trim() : '');
const base = (language: string): string => {
  const code = language.split('-')[0]?.toLowerCase() ?? 'en';
  return code === 'cmn' ? 'zh' : code;
};

export function scribe(key: string): Wire {
  return {
    label: 'elevenlabs.scribe-v3-live',
    url: (language) =>
      `wss://api.elevenlabs.io/v1/speech-to-text/realtime?${new URLSearchParams({
        model_id: 'scribe_v3_live',
        audio_format: 'pcm_16000',
        language_code: base(language),
        commit_strategy: 'turn_prediction',
        end_of_turn_threshold: '0.85',
        eager_end_of_turn_threshold: '0.6',
        end_of_turn_silence_ms: '400',
        vad_silence_threshold_secs: '2.5',
      }).toString()}`,
    headers: { 'xi-api-key': key },
    hello: null,
    audio: (pcm) => JSON.stringify({ message_type: 'input_audio_chunk', audio_base_64: Buffer.from(pcm).toString('base64'), commit: false, sample_rate: SAMPLE_RATE }),
    read: (data) => {
      const m = JSON.parse(typeof data === 'string' ? data : '{}') as Record<string, unknown>;
      switch (m['message_type']) {
        case 'session_started':
          return { is: 'ready' };
        case 'partial_transcript':
        case 'turn_resumed':
          return { is: 'words', text: text(m['text']) };
        case 'eager_end_of_turn':
          return { is: 'early', text: text(m['text']) };
        case 'committed_transcript':
          return { is: 'final', text: text(m['text']) };
        default:
          return m['error'] === undefined ? null : { is: 'failed', message: `ElevenLabs: ${String(m['message_type'])}`, again: !/auth|quota|input|unaccepted/.test(String(m['message_type'])) };
      }
    },
  };
}

export function flux(key: string): Wire {
  return {
    label: 'deepgram.flux-multi',
    url: (language) =>
      `wss://api.deepgram.com/v2/listen?${new URLSearchParams({
        model: 'flux-general-multi-v1.5',
        encoding: 'linear16',
        sample_rate: String(SAMPLE_RATE),
        language_hint: language,
        eager_eot_threshold: '0.4',
        eot_threshold: '0.7',
        eot_timeout_ms: '6000',
      }).toString()}`,
    headers: { authorization: `Token ${key}` },
    hello: null,
    audio: (pcm) => pcm,
    read: (data) => {
      const m = JSON.parse(typeof data === 'string' ? data : '{}') as Record<string, unknown>;
      if (m['type'] === 'Connected') return { is: 'ready' };
      if (m['type'] === 'Error') return { is: 'failed', message: `Deepgram: ${String(m['code'])}`, again: true };
      if (m['type'] !== 'TurnInfo') return null;
      const said = text(m['transcript']);
      if (m['event'] === 'StartOfTurn') return { is: 'speaking' };
      return { is: m['event'] === 'EagerEndOfTurn' ? 'early' : m['event'] === 'EndOfTurn' ? 'final' : 'words', text: said };
    },
  };
}

const FISH_HINTS = new Set('ar as az bn bs cs da de el en es fa fr gu he hi hr hy id it ja jv kk kn ko lv ml mr ms ne nl or pa pl ps pt ro ru sk sr sw ta te th tl tr uk ur uz vi yue zh'.split(' '));

export function fishTranscribe(key: string): Wire {
  return {
    label: 'fishaudio.transcribe-stream-2',
    url: () => 'wss://api.fish.audio/v1/asr/realtime',
    headers: { authorization: `Bearer ${key}`, model: 'transcribe-stream-2' },
    hello: (language) => {
      const code = base(language);
      return encode({
        type: 'config',
        audio: { format: 'pcm_s16le', sample_rate: SAMPLE_RATE, channels: 1 },
        turn_detection: { mode: 'auto', eager: true },
        ...(FISH_HINTS.has(code) ? { language_hints: [code] } : {}),
      });
    },
    audio: (pcm) => encode({ type: 'audio', data: pcm }),
    read: (data) => {
      if (typeof data === 'string') return null;
      const m = decode(new Uint8Array(data)) as Record<string, unknown>;
      switch (m['type']) {
        case 'session_started':
          return { is: 'ready' };
        case 'user_turn_taken':
          return { is: 'speaking' };
        case 'draft':
          return { is: 'words', text: text(m['text']) };
        case 'eager_end_of_turn':
          return { is: 'early', text: text(m['text']) };
        case 'committed':
          return m['user_turn'] === false ? null : { is: 'final', text: text(m['text']) };
        case 'error':
          return m['recoverable'] === true ? null : { is: 'failed', message: `Fish Audio: ${String(m['error_type'])}`, again: Number(m['code']) >= 500 || Number(m['code']) === 408 };
        default:
          return null;
      }
    },
  };
}

export class TurnSTT extends stt.STT {
  label: string;
  readonly #wire: Wire;
  readonly #language: string;

  constructor(wire: Wire, language: string) {
    super({ streaming: true, interimResults: true, alignedTranscript: false });
    this.label = wire.label;
    this.#wire = wire;
    this.#language = language;
  }

  protected _recognize(): Promise<stt.SpeechEvent> {
    return Promise.reject(new Error(`${this.label} only streams`));
  }

  stream(options?: { connOptions?: APIConnectOptions }): stt.SpeechStream {
    return new Heard(this, this.#wire, this.#language, options?.connOptions);
  }
}

class Heard extends stt.SpeechStream {
  label: string;
  readonly #wire: Wire;
  readonly #language: string;
  #speaking = false;

  constructor(owner: TurnSTT, wire: Wire, language: string, connOptions?: APIConnectOptions) {
    super(owner, SAMPLE_RATE, connOptions);
    this.label = `${wire.label}.stream`;
    this.#wire = wire;
    this.#language = language;
  }

  #put(type: stt.SpeechEventType, said = ''): void {
    this.queue.put({ type, alternatives: [{ language: this.#language as LanguageCode, text: said, startTime: 0, endTime: 0, confidence: 1 }] });
  }

  #heard(turn: Turn): void {
    if (turn.is === 'ready' || turn.is === 'failed') return;
    const words = turn.is === 'speaking' ? '' : turn.text;
    if (!this.#speaking && (turn.is === 'speaking' || words)) {
      this.#speaking = true;
      this.#put(stt.SpeechEventType.START_OF_SPEECH);
    }
    if (turn.is === 'words' && words) this.#put(stt.SpeechEventType.INTERIM_TRANSCRIPT, words);
    if (turn.is === 'early' && words) this.#put(stt.SpeechEventType.PREFLIGHT_TRANSCRIPT, words);
    if (turn.is === 'final' && this.#speaking) {
      this.#speaking = false;
      if (words) this.#put(stt.SpeechEventType.FINAL_TRANSCRIPT, words);
      this.#put(stt.SpeechEventType.END_OF_SPEECH, words);
    }
  }

  protected async run(): Promise<void> {
    const wire = this.#wire;
    const socket = new WebSocket(wire.url(this.#language), { headers: wire.headers });
    socket.binaryType = 'arraybuffer';
    let gone: Error | null = null;
    let settle: () => void = () => undefined;
    const settled = new Promise<void>((resolve) => (settle = resolve));
    const lose = (error: Error): void => {
      gone ??= error;
      settle();
    };
    const late = setTimeout(() => lose(new APIConnectionError({ message: `${wire.label} did not open within ${OPEN_MS} ms` })), OPEN_MS);
    socket.onopen = () => {
      const hello = wire.hello?.(this.#language);
      if (hello) socket.send(hello);
    };
    socket.onerror = () => undefined;
    socket.onclose = (e) => lose(new APIConnectionError({ message: `${wire.label} closed the line (${e.code} ${e.reason})` }));
    socket.onmessage = (e) => {
      const turn = wire.read(e.data as string | ArrayBuffer);
      if (turn?.is === 'ready') settle();
      else if (turn?.is === 'failed') lose(turn.again ? new APIConnectionError({ message: turn.message }) : new APIError(turn.message, { retryable: false }));
      else if (turn) this.#heard(turn);
    };
    const check = (): void => {
      if (gone) throw gone;
    };
    try {
      await settled;
      clearTimeout(late);
      check();
      const chunks = new AudioByteStream(SAMPLE_RATE, 1, FRAME_SAMPLES);
      for await (const frame of this.input) {
        if (this.abortController.signal.aborted) break;
        check();
        if (typeof frame === 'symbol') continue;
        const pcm = new Uint8Array(frame.data.buffer, frame.data.byteOffset, frame.data.byteLength);
        for (const f of chunks.write(pcm.slice().buffer)) socket.send(wire.audio(new Uint8Array(f.data.buffer, f.data.byteOffset, f.data.byteLength)));
      }
    } finally {
      clearTimeout(late);
      if (this.#speaking) {
        this.#speaking = false;
        this.#put(stt.SpeechEventType.END_OF_SPEECH);
      }
      socket.close();
    }
  }
}
