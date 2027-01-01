// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { ReadableStream, type ReadableStreamDefaultController } from 'node:stream/web';
import { AudioByteStream, llm } from '@livekit/agents';
import { AudioFrame, AudioResampler } from '@livekit/rtc-node';
import type { CallSetup } from '../setup.ts';
import { reportError } from '../log.ts';
import { askFor, listed } from './listed.ts';
import { museSpeaks, museVoice } from './muse-live-voices.ts';

const HOST = 'api.meta.ai';
const RATE = 24_000;
const CHUNK_MS = 40;
const CHUNK = (RATE * CHUNK_MS) / 1_000;
const SILENT_AFTER_MS = 200;
const SILENCE = Buffer.alloc(CHUNK * 2).toString('base64');
const BACKOFF_MS = 250;
const TRIES = 3;
const MAX_INSTRUCTIONS = 16_384;
const MAX_CAPABILITIES = 4_096;
const MAX_HISTORY = 8_192;
const MAX_ITEM = 1_024;

export const MUSE_TALKER = 'muse-realtime-voice-1.0';
export const MUSE_BRAIN = 'muse-ember-1.1';

export const MUSE_PAUSES = [200, 400, 600, 800, 1_000] as const;
export type MusePause = (typeof MUSE_PAUSES)[number];

export type MuseEffort = 'low' | 'medium' | 'high' | 'xhigh' | 'max';

export interface MuseUsage {
  talks: string;
  seconds: number;
  thinks: { model: string; steps: number; input: number; cached: number; output: number; reasoning: number } | null;
}

export interface MuseOptions {
  key: string;
  talks: string;
  voice: string;
  pauseMs?: MusePause;
  behind: { brain: string; effort: MuseEffort; instructions: string } | { tool: string; does: { name: string; description: string }[] };
  safetyId?: string;
  url?: string;
  noted?: (warning: string) => void;
}

type Fields = Record<string, unknown>;
const text = (value: unknown): string => (typeof value === 'string' ? value : '');
const fields = (value: unknown): Fields => (value !== null && typeof value === 'object' && !Array.isArray(value) ? (value as Fields) : {});
const count = (value: unknown): number => (typeof value === 'number' && value > 0 ? value : 0);

const wireName = (name: string): string => (name.split('.').length > 2 ? name.replaceAll('.', '_') : name);

function tokens(said: string): number {
  let thirds = 0;
  for (const c of said) thirds += c < '\u0080' ? 1 : 3;
  return Math.ceil(thirds / 3);
}

function cut(said: string, limit: number): string {
  let thirds = 0;
  let kept = '';
  for (const c of said) {
    thirds += c < '\u0080' ? 1 : 3;
    if (thirds > limit * 3) return kept;
    kept += c;
  }
  return said;
}

function channel<T>(): { stream: ReadableStream<T>; push: (value: T) => void; end: () => void } {
  let out: ReadableStreamDefaultController<T> | null = null;
  const stream = new ReadableStream<T>({
    start: (controller) => {
      out = controller;
    },
    cancel: () => {
      out = null;
    },
  });
  return {
    stream,
    push: (value) => out?.enqueue(value),
    end: () => {
      out?.close();
      out = null;
    },
  };
}

export const REPLY_MS = 10_000;

interface Reply {
  instructions: string | undefined;
  event: string;
  resolve: (event: llm.GenerationCreatedEvent) => void;
  reject: (error: Error) => void;
}

interface Speaking {
  id: string;
  at: number;
  firstAt: number | null;
  said: string;
  audio: ReturnType<typeof channel<AudioFrame>>;
  words: ReturnType<typeof channel<string>>;
}

interface Turn {
  item: string;
  at: number;
  text: string;
}

interface Work {
  id: string;
  calls: string[];
  outputs: Map<string, string>;
  stepDone: boolean;
  over: 'forgotten' | 'cut off' | null;
}

export class MuseModel extends llm.RealtimeModel {
  readonly options: MuseOptions;
  readonly used: MuseUsage;
  private readonly sessions = new Set<MuseSession>();

  constructor(options: MuseOptions) {
    super({
      messageTruncation: true,
      turnDetection: true,
      canDisableTurnDetection: false,
      userTranscription: true,
      autoToolReplyGeneration: true,
      audioOutput: true,
      manualFunctionCalls: false,
      midSessionChatCtxUpdate: true,
      midSessionInstructionsUpdate: true,
      midSessionToolsUpdate: true,
      perResponseToolChoice: false,
    });
    this.options = options;
    this.used = { talks: options.talks, seconds: 0, thinks: 'brain' in options.behind ? { model: options.behind.brain, steps: 0, input: 0, cached: 0, output: 0, reasoning: 0 } : null };
  }

  override get model(): string {
    return this.options.talks;
  }

  override get provider(): string {
    return 'Meta';
  }

  usage(): MuseUsage {
    const open = [...this.sessions].reduce((sum, s) => sum + s.openSeconds(), 0);
    return { ...this.used, seconds: this.used.seconds + open, thinks: this.used.thinks && { ...this.used.thinks } };
  }

  override session(): MuseSession {
    const session = new MuseSession(this);
    this.sessions.add(session);
    return session;
  }

  override async close(): Promise<void> {
    await Promise.all([...this.sessions].map((s) => s.close()));
  }
}

export class MuseSession extends llm.RealtimeSession {
  private readonly muse: MuseModel;
  private brief = '';
  private ctx = llm.ChatContext.empty();
  private toolset = llm.ToolContext.empty();

  private socket: WebSocket | null = null;
  private openedAt = 0;
  private ready = false;
  private settings = '';
  private stale = false;
  private shut = false;
  private cutOff = false;
  private failures = 0;
  private refused: { message: string; final: boolean } | null = null;
  private retry: ReturnType<typeof setTimeout> | undefined;
  private readonly beat: ReturnType<typeof setInterval>;

  private readonly chunks = new AudioByteStream(RATE, 1, CHUNK);
  private resampler: { from: number; by: AudioResampler } | null = null;
  private lastAudioAt = 0;

  private responding: string | null = null;
  private dropping = false;
  private speaking: Speaking | null = null;
  private queued: Reply[] = [];
  private asked: Reply[] = [];
  private turns: Turn[] = [];
  private readonly works = new Map<string, Work>();
  private readonly lost = new Set<Work>();

  constructor(muse: MuseModel) {
    super(muse);
    this.muse = muse;
    this.beat = setInterval(() => {
      if (this.ready && Date.now() - this.lastAudioAt >= SILENT_AFTER_MS) this.send('input_audio_buffer.append', { audio: SILENCE });
    }, CHUNK_MS);
  }

  get chatCtx(): llm.ChatContext {
    return this.ctx.copy();
  }

  get tools(): llm.ToolContext {
    return this.toolset.copy();
  }

  override _updateSession(instructions?: string, chatCtx?: llm.ChatContext, tools?: llm.ToolContext): Promise<void> {
    if (instructions !== undefined) this.brief = instructions;
    if (tools !== undefined) this.toolset = tools.copy();
    if (chatCtx !== undefined) {
      const next = chatCtx.copy({ excludeInstructions: true, excludeEmptyMessage: true, excludeHandoff: true, excludeConfigUpdate: true });
      if (next.items.some((item) => item.type === 'message' && this.ctx.getById(item.id) === undefined)) this.stale = true;
      this.ctx = next;
    }
    if (this.socket === null && this.retry === undefined) this.open();
    else this.renew();
    return Promise.resolve();
  }

  updateInstructions(instructions: string): Promise<void> {
    return this._updateSession(instructions);
  }

  updateChatCtx(chatCtx: llm.ChatContext): Promise<void> {
    return this._updateSession(undefined, chatCtx);
  }

  updateTools(tools: llm.ToolContext): Promise<void> {
    return this._updateSession(undefined, undefined, tools);
  }

  updateOptions(): void {
    return;
  }

  private configuration(): Fields {
    const { voice, pauseMs, behind, safetyId } = this.muse.options;
    const format = { type: 'audio/pcm', rate: RATE };
    const tools = Object.values(this.toolset.functionTools);
    const does = 'does' in behind ? [...behind.does, ...tools.filter((t) => t.name !== behind.tool)] : [];
    const capabilities = `## Delegated Backend Capabilities\n\nThe backend can use these tools:\n${does.map((t) => `- \`${t.name}\`: ${t.description.replace(/\s+/g, ' ')}`).join('\n')}`;
    return {
      instructions: this.fit("The agent's instructions", this.brief, MAX_INSTRUCTIONS),
      audio: {
        input: { format, turn_detection: { create_response: true, vad_settings: { type: 'native_vad', ...(pauseMs === undefined ? {} : { endpointing_delay_ms: pauseMs }) } } },
        output: { format, voice },
      },
      ...(safetyId === undefined ? {} : { safety_identifier: safetyId }),
      ...('brain' in behind
        ? {
            delegation: {
              type: 'RESPONSES',
              responses: {
                model: behind.brain,
                instructions: behind.instructions,
                reasoning: { effort: behind.effort },
                tools: tools.map((t) => ({ type: 'function', name: wireName(t.name), description: t.description, parameters: t.parameters })),
              },
            },
          }
        : { delegation: { type: 'CLIENT' }, delegation_instructions: this.fit('What the agent can do', capabilities, MAX_CAPABILITIES) }),
    };
  }

  private fit(what: string, said: string, limit: number): string {
    const kept = cut(said, limit);
    if (kept !== said) this.muse.options.noted?.(`${what}: longer than Muse Realtime Voice takes, so the end was left out.`);
    return kept;
  }

  private soFar(): { role: 'user' | 'assistant'; text: string }[] {
    const kept: { role: 'user' | 'assistant'; text: string }[] = [];
    let left = MAX_HISTORY;
    for (const item of [...this.ctx.items].reverse()) {
      if (item.type !== 'message' || (item.role !== 'user' && item.role !== 'assistant')) continue;
      const said = item.textContent ?? '';
      left -= tokens(said);
      if (left < 0) break;
      if (said !== '') kept.unshift({ role: item.role, text: said });
    }
    return kept;
  }

  private open(): void {
    clearTimeout(this.retry);
    this.retry = undefined;
    if (this.shut || this.socket !== null) return;
    const sessionId = randomUUID();
    const url = new URL(this.muse.options.url ?? `wss://${HOST}/v1/voice/realtime`);
    url.searchParams.set('session_id', sessionId);
    this.logger.info({ sessionId }, 'opening a Muse Realtime Voice session');
    const socket = new WebSocket(url);
    this.socket = socket;
    this.refused = null;
    this.stale = false;
    socket.onopen = () => {
      this.openedAt = Date.now();
      const configuration = this.configuration();
      const history = this.soFar();
      this.settings = JSON.stringify(configuration);
      socket.send(JSON.stringify({ model: this.muse.options.talks, authorization: { access_token: this.muse.options.key }, session: { ...configuration, ...(history.length > 0 ? { preseeded_history: history } : {}) } }));
    };
    socket.onmessage = (event: MessageEvent) => {
      if (typeof event.data !== 'string') return;
      try {
        const frame = fields(JSON.parse(event.data));
        this.hear(text(frame['type']), fields(frame['message']));
      } catch (error) {
        reportError('reading a Muse Realtime Voice event', error);
      }
    };
    socket.onclose = (event: CloseEvent) => this.gone(event.code, event.reason);
  }

  private started(message: Fields): void {
    this.ready = true;
    this.lastAudioAt = Date.now();
    const speaks = text(fields(fields(fields(message['session'])['audio'])['output'])['voice']);
    if (speaks !== '' && speaks !== this.muse.options.voice) this.muse.options.noted?.(`Meta has no voice called ${this.muse.options.voice}, so the call speaks as ${speaks}.`);
    if (this.cutOff && this.lost.size === 0 && this.soFar().at(-1)?.role === 'user') this.send('response.create');
    this.cutOff = false;
    this.renew();
    if (this.ready) for (const reply of this.queued.splice(0)) this.ask(reply);
  }

  private renew(): void {
    if (!this.ready || this.responding !== null || this.works.size > 0) return;
    if (!this.stale && JSON.stringify(this.configuration()) === this.settings) return;
    this.leave();
    this.open();
  }

  private leave(): void {
    const socket = this.socket;
    this.socket = null;
    this.ready = false;
    if (this.openedAt > 0) this.muse.used.seconds += (Date.now() - this.openedAt) / 1_000;
    this.openedAt = 0;
    this.queued = [...this.asked.splice(0), ...this.queued];
    if (socket === null) return;
    socket.onopen = null;
    socket.onmessage = null;
    socket.onclose = null;
    socket.close(1_000);
  }

  private gone(code: number, reason: string): void {
    const wasReady = this.ready;
    this.leave();
    this.endSpeaking('cancelled');
    this.responding = null;
    this.dropping = false;
    for (const work of this.works.values()) {
      work.over = 'cut off';
      this.lost.add(work);
    }
    this.works.clear();
    const why = this.refused?.message || reason || (code === 1_006 ? 'the connection dropped' : `it closed with ${code}`);
    this.failures++;
    if ((!wasReady && this.refused?.final === true) || this.failures > TRIES) {
      const error = new Error(`Muse Realtime Voice can't run this call: ${why}`);
      this.shut = true;
      clearInterval(this.beat);
      for (const reply of this.queued.splice(0)) reply.reject(error);
      this.complain(error, false);
      return;
    }
    this.cutOff ||= wasReady;
    this.muse.options.noted?.(`The connection to Muse Realtime Voice ended (${why}), and a new one is opening with the call so far.`);
    this.retry = setTimeout(() => this.open(), BACKOFF_MS * 2 ** (this.failures - 1));
  }

  private complain(error: Error, recoverable: boolean): void {
    if (this.listenerCount('error') > 0) this.emit('error', { type: 'realtime_model_error', timestamp: Date.now(), label: this.muse.label(), error, recoverable } satisfies llm.RealtimeModelError);
  }

  openSeconds(): number {
    return this.openedAt > 0 ? (Date.now() - this.openedAt) / 1_000 : 0;
  }

  override async close(): Promise<void> {
    this.shut = true;
    clearInterval(this.beat);
    clearTimeout(this.retry);
    this.leave();
    this.endSpeaking('cancelled');
    for (const reply of this.queued.splice(0)) reply.reject(new llm.RealtimeError('The Muse Realtime Voice session is closed.'));
    this.resampler?.by.close();
    this.resampler = null;
    await super.close();
  }

  private send(type: string, message: Fields = {}): string {
    const event_id = randomUUID();
    if (this.ready) this.socket?.send(JSON.stringify({ event_id, type, message: { type, ...message } }));
    return event_id;
  }

  pushAudio(frame: AudioFrame): void {
    if (!this.ready) return;
    this.lastAudioAt = Date.now();
    let frames = [frame];
    if (frame.sampleRate !== RATE || frame.channels !== 1) {
      if (this.resampler?.from !== frame.sampleRate) {
        this.resampler?.by.close();
        this.resampler = { from: frame.sampleRate, by: new AudioResampler(frame.sampleRate, RATE, 1) };
      }
      frames = this.resampler.by.push(frame);
    }
    for (const part of frames) for (const chunk of this.chunks.write(part.data)) this.send('input_audio_buffer.append', { audio: Buffer.from(chunk.data.buffer, chunk.data.byteOffset, chunk.data.byteLength).toString('base64') });
  }

  commitAudio(): Promise<void> {
    return Promise.resolve();
  }

  clearAudio(): Promise<void> {
    return Promise.resolve();
  }

  generateReply(instructions?: string, options: { signal?: AbortSignal } = {}): Promise<llm.GenerationCreatedEvent> {
    if (this.shut) return Promise.reject(new llm.RealtimeError('The Muse Realtime Voice session is closed.'));
    return new Promise((resolve, reject) => {
      const reply: Reply = { instructions, event: '', resolve, reject };
      options.signal?.addEventListener('abort', () => this.forget(reply), { once: true });
      setTimeout(() => this.forget(reply, 'Muse did not begin the reply in time.'), REPLY_MS).unref();
      if (this.ready) this.ask(reply);
      else this.queued.push(reply);
    });
  }

  private ask(reply: Reply): void {
    if (reply.instructions !== undefined) this.tell(reply.instructions);
    reply.event = this.send('response.create');
    this.asked.push(reply);
  }

  private tell(instruction: string): void {
    this.send('conversation.item.create', { item: { type: 'instruction', role: 'developer', content: [{ type: 'input_text', text: this.fit('An instruction', instruction, MAX_ITEM) }] } });
  }

  private forget(reply: Reply, why = 'The reply was interrupted.'): void {
    this.queued = this.queued.filter((r) => r !== reply);
    this.asked = this.asked.filter((r) => r !== reply);
    reply.reject(new llm.RealtimeError(why));
  }

  interrupt(): Promise<void> {
    for (const reply of [...this.queued, ...this.asked]) this.forget(reply);
    if (this.responding !== null && !this.dropping) {
      this.dropping = true;
      this.send('response.cancel');
    }
    return Promise.resolve();
  }

  truncate({ messageId, audioTranscript }: { messageId: string; audioTranscript?: string }): Promise<void> {
    const item = this.ctx.getById(messageId);
    if (audioTranscript === undefined || item?.type !== 'message') return Promise.resolve();
    if (audioTranscript === '') this.ctx.remove(item);
    else item.content = [audioTranscript];
    return Promise.resolve();
  }

  private startSpeaking(id: string, asked: Reply | undefined): void {
    this.endSpeaking('completed');
    const speaking: Speaking = { id, at: Date.now(), firstAt: null, said: '', audio: channel<AudioFrame>(), words: channel<string>() };
    this.speaking = speaking;
    const messages = channel<llm.MessageGeneration>();
    messages.push({ messageId: id, textStream: speaking.words.stream, audioStream: speaking.audio.stream, modalities: Promise.resolve(['audio', 'text']) });
    messages.end();
    const calls = channel<llm.FunctionCall>();
    calls.end();
    const event: llm.GenerationCreatedEvent = { messageStream: messages.stream, functionStream: calls.stream, userInitiated: asked !== undefined, responseId: id };
    if (asked) asked.resolve(event);
    else this.emit('generation_created', event);
  }

  private endSpeaking(status: string, usage: Fields = {}): void {
    const s = this.speaking;
    if (s === null) return;
    this.speaking = null;
    s.audio.end();
    s.words.end();
    if (s.said.trim() !== '') this.ctx.insert(llm.ChatMessage.create({ role: 'assistant', content: s.said.trim(), id: s.id, createdAt: s.at }));
    const durationMs = Date.now() - s.at;
    const none = { audioTokens: 0, textTokens: 0, imageTokens: 0 };
    this.emit('metrics_collected', {
      type: 'realtime_model_metrics',
      label: this.muse.label(),
      requestId: s.id,
      timestamp: s.at,
      durationMs,
      ttftMs: s.firstAt === null ? -1 : s.firstAt - s.at,
      cancelled: status === 'cancelled',
      inputTokens: count(usage['input_tokens']),
      outputTokens: count(usage['output_tokens']),
      totalTokens: count(usage['total_tokens']),
      tokensPerSecond: durationMs > 0 ? count(usage['output_tokens']) / (durationMs / 1_000) : 0,
      inputTokenDetails: { ...none, cachedTokens: 0 },
      outputTokenDetails: none,
      metadata: { modelName: this.muse.options.talks, modelProvider: 'Meta' },
    });
  }

  private hear(type: string, m: Fields): void {
    switch (type) {
      case 'session.created':
        this.started(m);
        return;
      case 'input_audio_buffer.speech_started':
        this.turns = [...this.turns.slice(-4), { item: text(m['item_id']), at: Date.now(), text: '' }];
        this.dropping = this.responding !== null;
        this.emit('input_speech_started', {});
        this.endSpeaking('cancelled');
        return;
      case 'input_audio_buffer.speech_stopped':
        this.emit('input_speech_stopped', { userTranscriptionEnabled: true });
        return;
      case 'conversation.item.input_audio_transcription.delta':
        this.words(text(m['item_id']), text(m['delta']), false);
        return;
      case 'conversation.item.input_audio_transcription.completed':
        this.words(text(m['item_id']), text(m['transcript']), true);
        return;
      case 'response.created': {
        const id = text(fields(m['response'])['id']) || randomUUID();
        this.failures = 0;
        this.responding = id;
        this.dropping = false;
        this.startSpeaking(id, this.asked.shift());
        return;
      }
      case 'response.output_audio.delta': {
        if (this.dropping || this.speaking === null) return;
        const bytes = Buffer.from(text(m['delta']), 'base64');
        const samples = new Int16Array(bytes.byteLength >> 1);
        for (let i = 0; i < samples.length; i++) samples[i] = bytes.readInt16LE(i * 2);
        if (samples.length === 0) return;
        this.speaking.firstAt ??= Date.now();
        this.speaking.audio.push(new AudioFrame(samples, RATE, 1, samples.length));
        return;
      }
      case 'response.output_audio_transcript.delta':
        if (this.dropping || this.speaking === null) return;
        this.speaking.said += text(m['delta']);
        this.speaking.words.push(text(m['delta']));
        return;
      case 'response.done': {
        const response = fields(m['response']);
        const status = text(response['status']) || text(m['status']);
        this.responding = null;
        this.dropping = false;
        this.endSpeaking(status, fields(response['usage']));
        if (status === 'failed') this.complain(new Error('Muse Realtime Voice could not finish a reply.'), true);
        this.renew();
        return;
      }
      case 'conversation.delegation.created':
        void this.handOver(text(m['delegation_id']));
        return;
      case 'delegation.tool_call':
        void this.call(text(m['delegation_id']), text(m['call_id']), text(m['name']), text(m['arguments']));
        return;
      case 'delegation.response.done':
        this.stepped(text(m['delegation_id']), text(m['status']), fields(m['usage']));
        return;
      case 'safety_violation':
        this.muse.options.noted?.(m['violation_type'] === 'PROMPT' ? "Meta's safety check blocked what the caller said." : "Meta's safety check blocked a reply.");
        return;
      case 'error': {
        const error = fields(m['error']);
        const said = [text(error['param']), text(error['message']) || text(error['type'])].filter((part) => part !== '').join(': ');
        this.refused = { message: text(error['param']).startsWith('authorization') ? "Meta refused this server's key." : said, final: error['type'] === 'invalid_request_error' };
        if (!this.ready) return;
        const about = this.asked.find((r) => r.event === error['event_id']);
        this.asked = this.asked.filter((r) => r !== about);
        about?.reject(new llm.RealtimeError(said));
        this.complain(new Error(`Muse Realtime Voice: ${said}`), true);
        return;
      }
      default:
    }
  }

  private words(item: string, given: string, whole: boolean): void {
    const turn = this.turns.findLast((t) => t.item === item) ?? this.turns.at(-1);
    if (!turn) return;
    turn.text = whole ? given : turn.text + given;
    const said = turn.text.trim();
    if (said === '') return;
    const itemId = item || `muse_${turn.at}`;
    if (whole && this.ctx.getById(itemId) === undefined) this.ctx.insert(llm.ChatMessage.create({ role: 'user', content: said, id: itemId, createdAt: turn.at }));
    this.emit('input_audio_transcription_completed', { itemId, transcript: said, isFinal: whole, turnStartedAt: turn.at } satisfies llm.InputTranscriptionCompleted);
  }

  private work(id: string): Work {
    const known = this.works.get(id);
    if (known) return known;
    const work: Work = { id, calls: [], outputs: new Map(), stepDone: false, over: null };
    this.works.set(id, work);
    return work;
  }

  private finish(work: Work): void {
    work.over = 'forgotten';
    this.works.delete(work.id);
    this.renew();
  }

  private async run(name: string, input: Fields, toolCallId: string): Promise<string> {
    const tool = Object.values(this.toolset.functionTools).find((t) => wireName(t.name) === name);
    if (!tool) return `There is no tool called ${name}.`;
    try {
      const output: unknown = await tool.execute(input, { toolCallId, abortSignal: new AbortController().signal } as llm.ToolOptions);
      return typeof output === 'string' ? output : JSON.stringify(output ?? {});
    } catch (error) {
      return error instanceof Error ? error.message : String(error);
    }
  }

  private announce(work: Work, output: string): void {
    this.lost.delete(work);
    if (this.shut) return;
    const reply: Reply = { instructions: output, event: '', resolve: (event) => this.emit('generation_created', { ...event, userInitiated: false }), reject: () => undefined };
    if (this.ready) this.ask(reply);
    else this.queued.push(reply);
  }

  private async call(id: string, callId: string, name: string, given: string): Promise<void> {
    const work = this.work(id);
    work.calls.push(callId);
    const input = ((): Fields => {
      try {
        return fields(JSON.parse(given));
      } catch {
        return {};
      }
    })();
    const output = await this.run(name, input, callId);
    if (work.over === 'cut off') this.announce(work, `${name}: ${output}`);
    if (work.over !== null) return;
    work.outputs.set(callId, output);
    this.step(work);
  }

  private stepped(id: string, status: string, usage: Fields): void {
    const thinks = this.muse.used.thinks;
    if (thinks) {
      thinks.steps++;
      thinks.input += count(usage['input_tokens']);
      thinks.cached += count(fields(usage['input_tokens_details'])['cached_tokens']);
      thinks.output += count(usage['output_tokens']);
      thinks.reasoning += count(fields(usage['output_tokens_details'])['reasoning_tokens']);
    }
    const work = this.works.get(id);
    if (!work) return;
    if (status === 'completed' && work.calls.length > 0) {
      work.stepDone = true;
      this.step(work);
      return;
    }
    if (status === 'failed') this.muse.options.noted?.('The model behind the voice could not finish.');
    this.finish(work);
  }

  private step(work: Work): void {
    if (!work.stepDone || work.calls.some((c) => !work.outputs.has(c))) return;
    for (const call_id of work.calls) this.send('delegation.item.create', { item: { type: 'function_call_output', call_id, output: { type: 'text', value: this.fit("A tool's answer", work.outputs.get(call_id) ?? '', MAX_ITEM) } } });
    work.calls = [];
    work.outputs.clear();
    work.stepDone = false;
    this.send('delegation.response.create');
  }

  private async handOver(id: string): Promise<void> {
    const { behind } = this.muse.options;
    const work = this.work(id);
    if ('brain' in behind) return;
    const output = await this.run(behind.tool, { need: this.turns.at(-1)?.text.trim() ?? '' }, id);
    const said = ((): string => {
      try {
        const answer = fields(JSON.parse(output));
        return typeof answer['say'] === 'string' ? answer['say'] : (answer['result'] === undefined && text(answer['note'])) || output;
      } catch {
        return output;
      }
    })();
    if (work.over === 'cut off') this.announce(work, said);
    if (work.over !== null) return;
    if (said !== '') {
      this.send('conversation.item.create', { item: { type: 'commentary', role: 'delegation_output', delegation_id: id, content: [{ type: 'input_text', text: this.fit("The planner's answer", said, MAX_ITEM) }] } });
      this.send('response.create');
    }
    this.finish(work);
  }
}

const EFFORTS: MuseEffort[] = ['low', 'medium', 'high', 'xhigh', 'max'];

export function museLive(
  setup: Pick<CallSetup, 'instructions' | 'voice' | 'language' | 'tools' | 'brain'> & { thinking?: string },
  env: NodeJS.ProcessEnv,
  { talks = MUSE_TALKER, planner = false, pauseMs, safetyId, url, noted }: { talks?: string; planner?: boolean; pauseMs?: MusePause; safetyId?: string; url?: string; noted?: (warning: string) => void } = {},
): { model: MuseModel; sampleRate: number; talks: string; thinks?: string; thinking?: MuseEffort } {
  const key = env['META_MODEL_API_KEY'];
  if (!key) throw new Error('Muse Realtime Voice needs a Meta Model API key, and the voice worker has no META_MODEL_API_KEY.');
  if (!museSpeaks(setup.language)) noted?.(`Muse Realtime Voice does not speak ${setup.language}.`);
  const brain = setup.brain?.startsWith('muse-') === true ? setup.brain : MUSE_BRAIN;
  const effort = EFFORTS.find((level) => level === setup.thinking) ?? 'low';
  const model = new MuseModel({
    key,
    talks,
    voice: museVoice(setup.voice, setup.language),
    behind: planner ? { tool: 'ask_planner', does: setup.tools } : { brain, effort, instructions: setup.instructions },
    ...(pauseMs === undefined ? {} : { pauseMs }),
    ...(safetyId === undefined ? {} : { safetyId }),
    ...(url === undefined ? {} : { url }),
    ...(noted === undefined ? {} : { noted }),
  });
  return { model, sampleRate: RATE, talks, ...(planner ? {} : { thinks: brain, thinking: effort }) };
}

export const museLevels = (id: string): MuseEffort[] => EFFORTS.filter((level) => level !== 'max' || !/^muse-spark-1\.[12]$/.test(id));

export interface MuseModels {
  talks: string[];
  thinks: { id: string; levels: MuseEffort[] }[];
}

export const museModels = listed("Meta's models", async (env, fetcher): Promise<MuseModels> => {
  const { data } = await askFor(`https://${HOST}/v1/models`, { authorization: `Bearer ${env['META_MODEL_API_KEY']}` }, fetcher);
  const ids = (Array.isArray(data) ? data : []).map((m) => text(fields(m)['id'])).sort((a, b) => b.localeCompare(a, 'en', { numeric: true }));
  return { talks: ids.filter((id) => /^muse-realtime-voice-\d/.test(id)), thinks: ids.filter((id) => /^muse-(?:wonder|spark|ember)-\d+(?:\.\d+)?$/.test(id)).map((id) => ({ id, levels: museLevels(id) })) };
});
