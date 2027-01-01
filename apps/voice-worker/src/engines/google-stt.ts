// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { GoogleGenAI, Modality, type LiveServerMessage, type Session } from '@google/genai';
import { inference, stt, VADEventType, type APIConnectOptions, type LanguageCode } from '@livekit/agents';

const SAMPLE_RATE = 16_000;

export interface GoogleSTTOptions {
  language: string;
  project: string;
  apiKey: string | undefined;
}

export class GoogleSTT extends stt.STT {
  label = 'google.gemini-transcribe';
  readonly #o: GoogleSTTOptions;

  constructor(o: GoogleSTTOptions) {
    super({ streaming: true, interimResults: true, alignedTranscript: false });
    this.#o = { ...o, language: o.language === 'en' ? 'en-US' : o.language };
  }

  protected _recognize(): Promise<stt.SpeechEvent> {
    return Promise.reject(new Error('Gemini Transcribe Live only streams'));
  }

  stream(options?: { connOptions?: APIConnectOptions }): stt.SpeechStream {
    return new Heard(this, this.#o, options?.connOptions);
  }
}

class Heard extends stt.SpeechStream {
  label = 'google.gemini-transcribe.stream';
  readonly #o: GoogleSTTOptions;

  constructor(owner: GoogleSTT, o: GoogleSTTOptions, connOptions?: APIConnectOptions) {
    super(owner, SAMPLE_RATE, connOptions);
    this.#o = o;
  }

  #put(type: stt.SpeechEventType, text: string | undefined): void {
    const said = text?.trim();
    if (said) this.queue.put({ type, alternatives: [{ language: this.#o.language as LanguageCode, text: said, startTime: 0, endTime: 0, confidence: 1 }] });
  }

  protected async run(): Promise<void> {
    const { apiKey, project, language } = this.#o;
    const ai = apiKey ? new GoogleGenAI({ vertexai: false, apiKey }) : new GoogleGenAI({ vertexai: true, project, location: 'global' });
    const line: { session: Session | null } = { session: null };
    const open = () =>
      new Promise<Session>((resolve, reject) => {
        const connecting = ai.live.connect({
          model: apiKey ? 'gemini-transcribe-live-1' : 'gemini-3.5-transcribe-live',
          config: { responseModalities: [Modality.TEXT], inputAudioTranscription: { languageCodes: [language] } },
          callbacks: {
            onmessage: (m: LiveServerMessage) => {
              this.#put(stt.SpeechEventType.INTERIM_TRANSCRIPT, m.serverContent?.interimInputTranscription?.text);
              this.#put(stt.SpeechEventType.FINAL_TRANSCRIPT, m.serverContent?.inputTranscription?.text);
            },
            onerror: () => undefined,
            onclose: ({ code, reason }) => {
              line.session = null;
              reject(new Error(`Google closed the transcription session: ${code} ${reason}`));
            },
          },
        });
        connecting.then(resolve, reject);
      });
    const silence = new inference.VAD().stream();
    const ends = (async () => {
      for await (const event of silence) if (event.type === VADEventType.END_OF_SPEECH) line.session?.sendRealtimeInput({ audioStreamEnd: true });
    })();
    ends.catch(() => undefined);
    try {
      for await (const frame of this.input) {
        if (this.abortController.signal.aborted) break;
        if (typeof frame === 'symbol') continue;
        const session = (line.session ??= await open());
        silence.pushFrame(frame);
        session.sendRealtimeInput({ audio: { data: Buffer.from(frame.data.buffer, frame.data.byteOffset, frame.data.byteLength).toString('base64'), mimeType: `audio/pcm;rate=${SAMPLE_RATE}` } });
      }
    } finally {
      silence.close();
      line.session?.close();
    }
  }
}
