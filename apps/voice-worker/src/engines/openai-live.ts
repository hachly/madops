// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { APIError, llm, type voice } from '@livekit/agents';
import { GPTLiveModel, GPTLiveSession } from '@livekit/agents/llm/openai_realtime/gpt_live_model';
import type { ClientEvent, ErrorBody, InputItem, ServerEvent } from '@livekit/agents/llm/openai_realtime/gpt_live_types';
import { AudioFrame } from '@livekit/rtc-node';
import { DEFAULT_BACKEND, DEFAULT_LIVE, effortFor, voiceFor, type Effort } from './openai-live-models.ts';
import { backendPrompt, clip, lastOf, pieces, roughTokens, voicePrompt } from './openai-live-prompt.ts';
import { UsageMeter, type LiveUsage } from './openai-live-usage.ts';

export { linesOf, sayExactly } from './openai-live-prompt.ts';
export type { LiveUsage } from './openai-live-usage.ts';

const RATE = 24_000;
const TICK_MS = 100;
const GAP_MS = 200;
const APPEND_TOKENS = 500;
const HISTORY_TOKENS = 8_192;
const HISTORY_ITEMS = 128;
const ALWAYS_LISTENING: OpenAiSpeaker['duplex'] = { turnHandling: { turnDetection: 'realtime_llm', interruption: { discardAudioIfUninterruptible: false } }, aecWarmupDuration: null };
const FAILED = 'That could not be checked.';

export interface OpenAiLiveSetup {
  instructions: string;
  language: string;
  tools: readonly { name: string; description: string }[];
  interruptions?: 'allow' | 'finish-sentence';
  thinking?: string;
}

export interface OpenAiLiveOptions {
  model?: string | undefined;
  voice?: string | undefined;
  eagerness?: 'low' | 'medium' | 'high' | undefined;
  backend?: string | undefined;
  fast?: boolean | undefined;
  delegate?: ((said: string) => Promise<unknown>) | undefined;
  noted?: ((warning: string) => void) | undefined;
}

export interface OpenAiSpeaker {
  model: llm.RealtimeModel;
  sampleRate: number;
  talks: string;
  duplex: Pick<voice.AgentSessionOptions, 'turnHandling' | 'aecWarmupDuration'>;
  thinks?: string;
  thinking?: Effort;
  interject: (instructions: string) => void;
  usage: () => LiveUsage;
}

function answerOf(answer: unknown): { text: string; aloud: boolean } {
  if (typeof answer === 'string') return { text: answer, aloud: true };
  const { say, note, result } = (answer ?? {}) as { say?: unknown; note?: unknown; result?: unknown };
  if (typeof say === 'string') return { text: say, aloud: true };
  if (result !== undefined) return { text: JSON.stringify(result), aloud: true };
  return typeof note === 'string' ? { text: note, aloud: false } : { text: FAILED, aloud: true };
}

export function historyThatFits(items: readonly InputItem[]): InputItem[] {
  const fits: InputItem[] = [];
  let left = HISTORY_TOKENS;
  for (const item of items.slice(-HISTORY_ITEMS).reverse()) {
    const text = item.content.map((part) => part.text).join(' ');
    const type = item.content[0]?.type ?? 'input_text';
    const kept = lastOf(text, left);
    if (kept !== '') fits.unshift({ ...item, content: [{ type, text: kept }] });
    left -= roughTokens(text);
    if (left <= 0) break;
  }
  return fits;
}

class LiveSession extends GPTLiveSession {
  readonly #options: OpenAiLiveOptions;
  readonly #meter: UsageMeter;
  readonly #prompted: (brief: string) => string;
  readonly #ticking: ReturnType<typeof setInterval>;
  readonly #sent = new Set<string>();
  #given = llm.ToolContext.empty();
  #connection = 0;
  #live = false;
  #pushedAt = Date.now();
  #inputRate = RATE;
  #callerSaid = '';

  constructor(model: GPTLiveModel, options: OpenAiLiveOptions, meter: UsageMeter, prompted: (brief: string) => string) {
    super(model);
    this.#options = options;
    this.#meter = meter;
    this.#prompted = prompted;
    this.on('openai_client_event_queued', (event) => this.#leaving(event as ClientEvent));
    this.on('openai_server_event_received', (event) => this.#arrived(event));
    this.on('delegation_created', (task) => void this.#handOff(task.id, task.pendingTranscript));
    this.on('input_audio_transcription_completed', (said) => {
      if (said.isFinal && said.transcript.trim() !== '') this.#callerSaid = said.transcript.trim();
    });
    this.#ticking = setInterval(() => this.#keepSoundComing(), TICK_MS);
    this.#ticking.unref();
  }

  override get tools(): llm.ToolContext {
    return this.#given.copy();
  }

  override async _updateInstructions(brief: string): Promise<void> {
    await super._updateInstructions(this.#prompted(brief));
  }

  override async _updateTools(tools: llm.ToolContext): Promise<void> {
    await super._updateTools(tools);
    this.#given = new llm.ToolContext(tools.tools.map((tool) => (llm.isFunctionTool(tool) ? this.#answering(tool) : tool)));
  }

  override async _appendItems(items: llm.ChatItem[]): Promise<void> {
    const fresh = items.filter((item) => item.type !== 'function_call_output' || !this.#sent.has(item.callId));
    if (fresh.length > 0) await super._appendItems(fresh);
  }

  override _generateReply(instructions?: string): void {
    if (instructions === undefined) super._generateReply();
    else this.sendEvent({ type: 'session.instructions.append', event_id: `say_${Date.now()}`, delegation_id: null, content: clip(instructions, APPEND_TOKENS) });
  }

  override pushAudio(frame: AudioFrame): void {
    this.#pushedAt = Date.now();
    this.#inputRate = frame.sampleRate;
    super.pushAudio(frame);
  }

  protected override isFatalError(error: ErrorBody): boolean {
    return error.code === 'invalid_model' || (error.code === 'responses_validation_failed' && !this.#options.delegate) || super.isFatalError(error);
  }

  protected override async closeConnection(): Promise<void> {
    clearInterval(this.#ticking);
    await super.closeConnection();
    this.#meter.dropped();
  }

  #keepSoundComing(): void {
    const gap = Date.now() - this.#pushedAt;
    if (!this.#live || gap < GAP_MS) return;
    const samples = Math.round((this.#inputRate * gap) / 1_000);
    this.pushAudio(new AudioFrame(new Int16Array(samples), this.#inputRate, 1, samples));
  }

  #answering(tool: llm.FunctionTool): llm.FunctionTool {
    return {
      ...tool,
      execute: async (input, context) => {
        const result = await tool.execute(input, context);
        if (!this._closing && !this.#sent.has(context.toolCallId)) {
          await this._appendItems([llm.FunctionCallOutput.create({ callId: context.toolCallId, name: tool.name, output: JSON.stringify(result ?? {}), isError: false })]);
          this.#sent.add(context.toolCallId);
        }
        return result;
      },
    };
  }

  #leaving(event: ClientEvent): void {
    if (event.type !== 'session.start') return;
    if (event.session.input) event.session.input = historyThatFits(event.session.input);
    if (this.#options.eagerness) Object.assign(event.session, { speech_eagerness: this.#options.eagerness });
  }

  #arrived(event: ServerEvent): void {
    this.#meter.take(event);
    if (event.type === 'session.started') {
      this.#live = true;
      this.#connection++;
      this.#pushedAt = Date.now();
    } else if (event.type === 'session.closed') {
      this.#live = false;
      if (event.reason && event.reason !== 'close_requested') this.#options.noted?.(`OpenAI ended the voice session: ${event.reason}.`);
      if (event.reason === 'content') {
        this.emit('error', { type: 'realtime_model_error', timestamp: Date.now(), label: this.duplexModel.label(), error: new APIError("OpenAI's safety filter ended the voice session.", { retryable: false }), recoverable: false });
        void this.close();
      }
    } else if (event.type === 'error') this.#options.noted?.(`OpenAI: ${event.error?.code ?? event.error?.type ?? 'error'}: ${event.error?.message ?? 'no reason given'}`.slice(0, 300));
  }

  async #handOff(id: string, pending: string): Promise<void> {
    const delegate = this.#options.delegate;
    if (!delegate) return;
    const connection = this.#connection;
    const { text, aloud } = await delegate(pending.trim() || this.#callerSaid).then(answerOf, (error: unknown) => {
      this.#options.noted?.(`The planner failed: ${error instanceof Error ? error.message : String(error)}`.slice(0, 300));
      return { text: FAILED, aloud: true };
    });
    if (this._closing) return;
    const delegationId = connection === this.#connection ? id : null;
    for (const part of pieces(text, APPEND_TOKENS)) {
      if (aloud) this.appendCommentary(part, { delegationId });
      else this.appendThinking(part, { delegationId });
    }
  }
}

class LiveModel extends GPTLiveModel {
  readonly #options: OpenAiLiveOptions;
  readonly #meter: UsageMeter;
  readonly #prompted: (brief: string) => string;
  #session: LiveSession | null = null;

  constructor(options: OpenAiLiveOptions, connection: ConstructorParameters<typeof GPTLiveModel>[0], meter: UsageMeter, prompted: (brief: string) => string) {
    super(connection);
    this.#options = options;
    this.#meter = meter;
    this.#prompted = prompted;
  }

  override session(): GPTLiveSession {
    this.#session = new LiveSession(this, this.#options, this.#meter, this.#prompted);
    return this.#session;
  }

  interject(instructions: string): void {
    this.#session?._generateReply(instructions);
  }
}

export function openAiLive(setup: OpenAiLiveSetup, env: NodeJS.ProcessEnv, options: OpenAiLiveOptions = {}): OpenAiSpeaker {
  const apiKey = env['OPENAI_API_KEY'];
  if (!apiKey) throw new Error('GPT-Live needs an OpenAI key, and the voice worker has no OPENAI_API_KEY.');
  const talks = options.model ?? DEFAULT_LIVE;
  const thinks = options.backend ?? DEFAULT_BACKEND;
  const thinking = effortFor(thinks, setup.thinking);
  const meter = new UsageMeter(talks, thinks);
  const live = new LiveModel(
    options,
    {
      model: talks,
      voice: voiceFor(setup.language, options.voice),
      apiKey,
      ...(env['OPENAI_BASE_URL'] ? { baseURL: env['OPENAI_BASE_URL'] } : {}),
      ...(options.delegate
        ? { delegation: 'client' }
        : {
            delegation: 'responses',
            responsesOptions: { model: thinks, instructions: backendPrompt(setup.instructions), parallelToolCalls: false, ...(thinking ? { reasoning: { effort: thinking } } : {}), ...(options.fast === true ? { serviceTier: 'priority' } : {}) },
          }),
    },
    meter,
    (brief) => voicePrompt(brief, setup.tools, setup.interruptions === 'finish-sentence', (warning) => options.noted?.(warning)),
  );
  return { model: new llm.DuplexRealtimeAdapter(live), sampleRate: RATE, talks, duplex: ALWAYS_LISTENING, ...(options.delegate ? {} : { thinks, ...(thinking ? { thinking } : {}) }), interject: (instructions) => live.interject(instructions), usage: () => meter.read() };
}
