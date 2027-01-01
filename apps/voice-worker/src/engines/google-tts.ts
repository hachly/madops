// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { TextToSpeechClient } from '@google-cloud/text-to-speech';
import { AudioByteStream, shortuuid, tts, type APIConnectOptions } from '@livekit/agents';
import { listed } from './listed.ts';

const SAMPLE_RATE = 24_000;

let shared: TextToSpeechClient | null = null;
const client = () => (shared ??= new TextToSpeechClient());

export type ChirpVoices = Record<string, string[]>;

export async function readChirpVoices(timeout = 8_000): Promise<ChirpVoices> {
  const [{ voices }] = await client().listVoices({}, { timeout });
  const found: ChirpVoices = {};
  for (const { name } of voices ?? []) {
    const [, locale, voice] = /^(.+)-Chirp3-HD-(\w+)$/.exec(name ?? '') ?? [];
    if (locale && voice) (found[locale] ??= []).push(voice);
  }
  if (Object.keys(found).length === 0) throw new Error('it names no Chirp voice');
  return found;
}

export const chirpVoices = listed("Google's Chirp voices", () => readChirpVoices());

const localeOf = (code: string): Intl.Locale => new Intl.Locale(code.replace(/^no\b/, 'nb')).maximize();

export function chirpVoice(voice: string, language: string, voices: ChirpVoices | null): string {
  const asked = localeOf(language);
  const locales = Object.keys(voices ?? {}).filter((l) => localeOf(l).language === asked.language);
  const locale = locales.find((l) => l === language) ?? locales.find((l) => localeOf(l).region === asked.region) ?? locales[0] ?? (language.includes('-') ? language : `${language}-${asked.region}`);
  const there = voices?.[locale] ?? [voice];
  return `${locale}-Chirp3-HD-${[voice, 'Aoede'].find((name) => there.includes(name)) ?? there[0]}`;
}

export class GoogleTTS extends tts.TTS {
  label = 'google.chirp3';
  readonly voiceName: string;
  readonly languageCode: string;

  constructor(voiceName: string) {
    super(SAMPLE_RATE, 1, { streaming: true });
    this.voiceName = voiceName;
    this.languageCode = this.voiceName.split('-').slice(0, 2).join('-');
  }

  synthesize(text: string, connOptions?: APIConnectOptions, abortSignal?: AbortSignal): tts.ChunkedStream {
    return new OneShot(text, this, connOptions, abortSignal);
  }

  stream(): tts.SynthesizeStream {
    return new Streamed(this);
  }
}

function pcmOf(wav: Buffer): Buffer {
  if (wav.subarray(0, 4).toString('latin1') !== 'RIFF') return wav;
  const data = wav.indexOf('data', 12, 'latin1');
  return data < 0 ? wav.subarray(44) : wav.subarray(data + 8);
}

class OneShot extends tts.ChunkedStream {
  label = 'google.chirp3.chunked';
  readonly #tts: GoogleTTS;
  constructor(text: string, voice: GoogleTTS, connOptions?: APIConnectOptions, abortSignal?: AbortSignal) {
    super(text, voice, connOptions, abortSignal);
    this.#tts = voice;
  }
  protected async run(): Promise<void> {
    const [answer] = await client().synthesizeSpeech({
      input: { text: this.inputText },
      voice: { languageCode: this.#tts.languageCode, name: this.#tts.voiceName },
      audioConfig: { audioEncoding: 'LINEAR16', sampleRateHertz: SAMPLE_RATE },
    });
    const requestId = shortuuid();
    const bytes = new AudioByteStream(SAMPLE_RATE, 1);
    const wav = answer.audioContent ? Buffer.from(typeof answer.audioContent === 'string' ? Buffer.from(answer.audioContent, 'base64') : answer.audioContent) : null;
    const audio = wav === null ? null : pcmOf(wav);
    const frames = audio ? [...bytes.write(audio), ...bytes.flush()] : [];
    frames.forEach((frame, i) => this.queue.put({ requestId, segmentId: requestId, frame, final: i === frames.length - 1 }));
  }
}

class Streamed extends tts.SynthesizeStream {
  label = 'google.chirp3.stream';
  readonly #tts: GoogleTTS;
  constructor(voice: GoogleTTS) {
    super(voice);
    this.#tts = voice;
  }
  protected async run(): Promise<void> {
    const requestId = shortuuid();
    const call = client().streamingSynthesize();
    call.write({ streamingConfig: { voice: { languageCode: this.#tts.languageCode, name: this.#tts.voiceName }, streamingAudioConfig: { audioEncoding: 'PCM', sampleRateHertz: SAMPLE_RATE } } });
    const sending = (async () => {
      for await (const data of this.input) {
        if (typeof data !== 'string' || data.trim() === '') continue;
        this.markStarted();
        call.write({ input: { text: data } });
      }
      call.end();
    })();
    const bytes = new AudioByteStream(SAMPLE_RATE, 1);
    let last: ReturnType<AudioByteStream['flush']>[number] | undefined;
    const put = (final: boolean) => {
      if (last && !this.queue.closed) this.queue.put({ requestId, segmentId: requestId, frame: last, final });
      last = undefined;
    };
    this.abortController.signal.addEventListener('abort', () => call.cancel(), { once: true });
    for await (const answer of call as AsyncIterable<{ audioContent?: Uint8Array | string | null }>) {
      const audio = answer.audioContent;
      if (!audio) continue;
      for (const frame of bytes.write(typeof audio === 'string' ? Buffer.from(audio, 'base64') : audio)) {
        put(false);
        last = frame;
      }
    }
    for (const frame of bytes.flush()) {
      put(false);
      last = frame;
    }
    put(true);
    await sending;
  }
}
