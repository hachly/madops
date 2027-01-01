// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash } from 'node:crypto';
import { AudioSource, AudioStream, LocalAudioTrack, Room, RoomEvent, TrackKind, TrackPublishOptions, TrackSource, type RemoteParticipant, type RemoteTrack } from '@livekit/rtc-node';
import { CallerVoice } from '../caller-voice.ts';
import { reportError } from '../log.ts';
import type { CallSetup } from '../setup.ts';

export interface BridgeIO {
  callerAudio: () => AsyncIterable<{ data: Int16Array; sampleRate: number }>;
  caller: CallerVoice;
  play: (frame: { data: Int16Array; sampleRate: number }) => Promise<void>;
  runTool: (name: string, input: Record<string, unknown>) => Promise<unknown>;
  said: (from: 'contact' | 'agent', text: string) => void;
  timeline: (line: Record<string, unknown>) => void;
  hangUp: () => Promise<void>;
  callerGone: Promise<void>;
  ready: (line: FishLine) => void;
}

export interface FishLine {
  talking: () => boolean;
  heardAt: () => { caller: number; agent: number };
  tell: (text: string) => Promise<void>;
  end: (why: string) => void;
}

const API = 'https://api.fish.audio/v1/agent';
let ask: typeof fetch = (...args) => fetch(...args);
export const useFetch = (f: typeof fetch): void => {
  ask = f;
};
const RATE = 48_000;
const QUIET_SAMPLE = 200;
const BREATH_MS = 700;

async function fish(key: string, method: string, path: string, body?: unknown): Promise<Record<string, unknown>> {
  const response = await ask(`${API}${path}`, { method, headers: { authorization: `Bearer ${key}`, 'content-type': 'application/json' }, ...(body === undefined ? {} : { body: JSON.stringify(body) }), signal: AbortSignal.timeout(15_000) });
  const text = await response.text();
  if (!response.ok) throw new Error(`Fish Audio ${method} ${path}: ${response.status} ${text.slice(0, 300)}`);
  return (text ? JSON.parse(text) : {}) as Record<string, unknown>;
}
const list = (v: unknown): Record<string, unknown>[] => (Array.isArray(v) ? (v as Record<string, unknown>[]) : Array.isArray((v as { items?: unknown })?.items) ? ((v as { items: Record<string, unknown>[] }).items) : []);

export const TRANSFER = 'transfer_call';
const patience = (tool: CallSetup['tools'][number]): { timeout_seconds?: number } => (tool.name === TRANSFER ? { timeout_seconds: 60 } : {});
const wireName = (tool: CallSetup['tools'][number]): string => `${tool.name.replace(/[^A-Za-z0-9_-]/g, '_').slice(0, 51)}_${digest([tool.description, tool.parameters, ...Object.values(patience(tool))])}`;

export type FishMode = 'pipeline' | 'realtime';
export const FISH_BRAIN = 'gemini-3.5-flash-lite';
const MAX_DESCRIPTION = 2_000;

const idOf = (made: Record<string, unknown>): string => String(made['tool_id'] ?? made['agent_id'] ?? made['id']);
const named = async (key: string, path: string, name: string): Promise<string | null> => list(await fish(key, 'GET', `${path}?search=${encodeURIComponent(name)}`)).filter((x) => x['name'] === name).map(idOf)[0] ?? null;
const digest = (of: unknown): string => createHash('sha256').update(JSON.stringify(of)).digest('hex').slice(0, 12);

async function bridgeAgent(key: string, tools: CallSetup['tools'], mode: FishMode): Promise<string> {
  const wanted = tools.map((t) => ({ name: wireName(t), description: t.description.slice(0, MAX_DESCRIPTION), tool_type: 'client', parameters: t.parameters, parameter_mode: 'legacy', expects_response: true, ...patience(t) }));
  const config = {
    mode,
    ...(mode === 'pipeline' ? { voice: { engine: 'live3', voice_id: 'clara', tts_model: 's3-pro' } } : {}),
    conversation: { interruptible: true, max_duration_seconds: 3600 },
    llm: { model: `google/${FISH_BRAIN}` },
  };
  const name = `madOps ${mode} ${digest([config, wanted])}`;
  const made = await named(key, '/agents', name);
  if (made !== null) return made;
  const toolIds = await Promise.all(wanted.map(async (tool) => (await named(key, '/tools', tool.name)) ?? idOf(await fish(key, 'POST', '/tools', tool))));
  const withTools = { ...config, tools: { enabled: true, tool_ids: toolIds, system_tools: { hang_up_call: true } } };
  const agentId = idOf(await fish(key, 'POST', '/agents', { name, description: 'Run by the madOps voice worker: its instructions and opening come with each session.', config: withTools }));
  await fish(key, 'POST', `/agents/${agentId}/publish`, {}).catch(async (error: unknown) => {
    await fish(key, 'DELETE', `/agents/${agentId}`).catch(() => undefined);
    throw error;
  });
  return agentId;
}

export async function fishLive(setup: CallSetup, env: NodeJS.ProcessEnv, io: BridgeIO, mode: FishMode): Promise<void> {
  const key = env['FISH_API_KEY'];
  if (!key) throw new Error('the voice worker needs FISH_API_KEY for the fish-live engine');
  const byFishName = new Map(setup.tools.map((t) => [wireName(t), t.name]));
  for (const tool of setup.tools) if (tool.description.length > MAX_DESCRIPTION) io.timeline({ kind: 'warning', warning: `The description of ${tool.name} is longer than Fish Audio takes, so the end was left out.` });
  const agentId = await bridgeAgent(key, setup.tools, mode);
  const session = await fish(key, 'POST', '/sessions', {
    agent_id: agentId,
    overrides: { system_prompt: setup.instructions, first_message: setup.opening, language: setup.language.split('-')[0] ?? 'en', ...(setup.talkerVoice ? { voice_id: setup.talkerVoice } : {}) },
    tool_events: false,
    record_audio: false,
  });
  if (session['transport'] !== 'livekit') throw new Error(`Fish Audio answered an unsupported transport: ${String(session['transport'])}`);

  const room = new Room();
  const send = (message: Record<string, unknown>) => room.localParticipant?.publishData(new TextEncoder().encode(JSON.stringify(message)), { reliable: true, topic: 'client-event' });

  let state = '';
  let soundAt = 0;
  const heardAt = { caller: 0, agent: 0 };
  room.on(RoomEvent.TrackSubscribed, (track: RemoteTrack) => {
    if (track.kind !== TrackKind.KIND_AUDIO) return;
    void (async () => {
      for await (const frame of new AudioStream(track, RATE, 1)) {
        if (frame.data.some((sample) => Math.abs(sample) > QUIET_SAMPLE)) heardAt.agent = soundAt = Date.now();
        await io.play(frame);
      }
    })().catch(() => undefined);
  });
  room.on(RoomEvent.ParticipantAttributesChanged, (changed: Record<string, string>) => {
    const next = changed['lk.agent.state'];
    if (next === undefined) return;
    if (state === 'speaking' || next === 'speaking') heardAt.agent = Date.now();
    state = next;
  });

  const finished = new Set<string>();
  let unfinished = { id: '', text: '' };
  room.registerTextStreamHandler('lk.transcription', (reader, participant) => {
    void (async () => {
      const mine = participant.identity === room.localParticipant?.identity;
      const final = reader.info.attributes?.['lk.transcription_final'] === 'true';
      const id = reader.info.attributes?.['lk.segment_id'] ?? '';
      let text = '';
      try {
        for await (const part of reader) {
          text += part;
          heardAt[mine ? 'caller' : 'agent'] = Date.now();
          if (mine && !finished.has(id) && (unfinished.id !== id || text.trim().length > unfinished.text.length)) unfinished = { id, text: text.trim() };
        }
      } catch {
        if (mine) return;
      }
      if (mine && final) {
        finished.add(id);
        if (unfinished.id === id) unfinished = { id: '', text: '' };
      } else if (mine && !finished.has(id)) unfinished = { id, text: text.trim() };
      if ((final || !mine) && text.trim() !== '') io.said(mine ? 'contact' : 'agent', text.trim());
    })();
  });

  let ended: (why: string) => void = () => undefined;
  const over = new Promise<string>((resolve) => {
    ended = resolve;
  });
  room.on(RoomEvent.DataReceived, (payload: Uint8Array, _participant?: RemoteParticipant, _kind?: unknown, topic?: string) => {
    if (topic !== 'agent-event') return;
    let event: Record<string, unknown>;
    try {
      event = JSON.parse(new TextDecoder().decode(payload)) as Record<string, unknown>;
    } catch {
      return;
    }
    if (event['type'] === 'client_tool.call') {
      const ours = byFishName.get(String(event['toolName']));
      const started = Date.now();
      void (ours === undefined ? Promise.reject(new Error('No such tool.')) : io.runTool(ours, (event['params'] ?? {}) as Record<string, unknown>))
        .then((result) => send({ type: 'client_tool.result', callId: event['callId'], result }))
        .catch((error: unknown) => send({ type: 'client_tool.result', callId: event['callId'], isError: true, result: { error: error instanceof Error ? error.message : String(error) } }))
        .finally(() => io.timeline({ kind: 'tool', tool: `fish: ${String(event['toolName'])}`, ms: Date.now() - started }));
    } else if (event['type'] === 'session.ended') ended(typeof event['reason'] === 'string' ? event['reason'] : 'ended');
    else if (event['type'] === 'error') io.timeline({ kind: 'error', error: `Fish Audio: ${typeof event['code'] === 'string' ? event['code'] : 'error'}` });
  });
  room.on(RoomEvent.Disconnected, () => ended('fish-room-closed'));

  await room.connect(String(session['livekit_url']), String(session['token']), { autoSubscribe: true, dynacast: false });
  const mic = new AudioSource(RATE, 1);
  const options = new TrackPublishOptions();
  options.source = TrackSource.SOURCE_MICROPHONE;
  await room.localParticipant?.publishTrack(LocalAudioTrack.createAudioTrack('caller', mic), options);
  void (async () => {
    for await (const frame of io.callerAudio()) await mic.captureFrame(frame as never);
  })().catch(() => undefined);

  let byUs = false;
  io.ready({
    talking: () => state === 'speaking' || state === 'thinking' || Date.now() - soundAt < BREATH_MS,
    heardAt: () => ({ ...heardAt, caller: io.caller.talking ? Date.now() : Math.max(heardAt.caller, io.caller.stoppedAt) }),
    tell: async (text) => {
      await send({ type: 'user.message', text });
    },
    end: (reason) => {
      byUs = true;
      ended(reason);
    },
  });

  const why = await Promise.race([over, io.callerGone.then(() => 'caller-left')]);
  if (byUs || why === 'caller-left') await send({ type: 'user.hangup' })?.catch(() => undefined);
  if (why !== 'caller-left') await io.hangUp();
  io.timeline({ kind: 'tool', tool: 'fish: end', outcome: why });
  await room.disconnect();
  if (unfinished.text !== '') io.said('contact', unfinished.text);
}

export async function runFishCall(
  room: Room,
  setup: CallSetup,
  env: NodeJS.ProcessEnv,
  mode: FishMode,
  hooks: { runTool: (name: string, input: unknown) => Promise<unknown>; said: (from: 'contact' | 'agent', text: string) => void; timeline: (line: Record<string, unknown>) => void; live: () => Promise<void>; hangUp: () => Promise<void>; ready: (line: FishLine) => void; isCaller: (p: RemoteParticipant) => boolean },
): Promise<void> {
  const callerTrack = new Promise<RemoteTrack>((resolve) => {
    for (const p of room.remoteParticipants.values()) for (const pub of p.trackPublications.values()) if (hooks.isCaller(p) && pub.track && pub.kind === TrackKind.KIND_AUDIO) resolve(pub.track);
    room.on(RoomEvent.TrackSubscribed, (track: RemoteTrack, _pub, p: RemoteParticipant) => {
      if (track.kind === TrackKind.KIND_AUDIO && hooks.isCaller(p)) resolve(track);
    });
  });
  const callerGone = new Promise<void>((resolve) => {
    room.on(RoomEvent.ParticipantDisconnected, (p: RemoteParticipant) => {
      if (hooks.isCaller(p)) resolve();
    });
    room.on(RoomEvent.Disconnected, () => resolve());
  });
  const out = new AudioSource(RATE, 1);
  const options = new TrackPublishOptions();
  options.source = TrackSource.SOURCE_MICROPHONE;
  await room.localParticipant?.publishTrack(LocalAudioTrack.createAudioTrack('agent', out), options);
  const track = await callerTrack;
  const caller = new CallerVoice(() => undefined);
  void caller.listen(track).catch((error: unknown) => reportError("listening for the caller's turns", error, room.name));
  await hooks.live();
  await fishLive(setup, env, {
    callerAudio: () => new AudioStream(track, RATE, 1),
    caller,
    play: (frame) => out.captureFrame(frame as never),
    runTool: (name, input) => hooks.runTool(name, input),
    said: hooks.said,
    timeline: hooks.timeline,
    hangUp: hooks.hangUp,
    ready: hooks.ready,
    callerGone,
  }, mode);
}
