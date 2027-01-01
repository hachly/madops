// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac, randomBytes, randomUUID } from 'node:crypto';
import type { ModelMessage, ModelPort, ModelReply } from './fakes-ai.ts';
import type { WebhookRequest, WebhookSender } from './fakes-channels.ts';

export const ROOMS_PROVIDER = 'livekit';

export type ParticipantKind = 'phone' | 'web' | 'user' | 'agent';

export interface RoomParticipant {
  identity: string;
  kind: ParticipantKind;
  state: 'ringing' | 'joined' | 'left';
  carrierCallId: string | null;
  phone: string | null;
  userId: string | null;
}

export interface RoomUtterance {
  ms: number;
  identity: string;
  words: string;
}

export interface FakeRoom {
  name: string;
  metadata: Record<string, string>;
  participants: RoomParticipant[];
  transcript: RoomUtterance[];
  recording: boolean;
  closed: boolean;
  sip: { username: string; password: string } | null;
  latenciesMs: number[];
}

export interface RoomEventResult {
  status: number;
  body?: string;
}

export type RoomAccess = 'full' | 'watch';

export interface RoomGrant {
  token: string;
  room: string;
  identity: string;
  access: RoomAccess;
}

export interface FakeRooms {
  readonly rooms: readonly FakeRoom[];
  readonly grants: readonly RoomGrant[];
  grant(token: string): RoomGrant | undefined;
  byCall(carrierCallId: string): FakeRoom | undefined;
  get(room: string): FakeRoom;
  said(room: string): string[];
  join(token: string): Promise<{ room: string; identity: string; result: RoomEventResult }>;
  speak(room: string, words: string, identity?: string): Promise<RoomEventResult>;
  silence(room: string, seconds: number): Promise<RoomEventResult>;
  accept(room: string, identity: string): Promise<RoomEventResult>;
  leave(room: string, identity: string): Promise<RoomEventResult>;
  readonly undelivered: { what: string; error: string }[];
  unreachable(on: boolean): void;
  workerless(on: boolean): void;
  reset(): void;
}

interface CallSession {
  instructions: string;
  opening: string;
  engine?: string;
  tools: { name: string; description: string; parameters: Record<string, unknown> }[];
  silence?: { seconds: number; prompt: string };
}

interface CallWorker {
  session: CallSession;
  heard: ModelMessage[];
  quietSeconds: number;
  prompted: boolean;
}

export interface LiveModel {
  id: string;
  name: string;
  levels: string[];
  vertex: boolean;
}

export interface RoomsPort {
  readonly provider: string;
  project(): { project: string; secret: string };
  createRoom(name: string, metadata?: Record<string, string>, sip?: { username: string; password: string }): Promise<{ room: string }>;
  sipAddress(room: string): string;
  token(room: string, identity: string, access?: RoomAccess): Promise<string>;
  say(room: string, words: string): Promise<void>;
  invite(room: string, who: { userId: string } | { phone: string; from: string }): Promise<{ identity: string }>;
  remove(room: string, identity: string): Promise<void>;
  recording(room: string, on: boolean): Promise<void>;
  close(room: string): Promise<void>;
  engines(): Promise<{ off: { engine: string; reason: string }[]; live: LiveModel[] }>;
}

export interface RoomsCarrierHooks {
  dial(input: { from: string; to: string; room: string }): Promise<{ carrierCallId: string }>;
  end(carrierCallId: string): Promise<void>;
}

const hex = (secret: string, text: string) => createHmac('sha256', secret).update(text, 'utf8').digest('hex');

export function createFakeRooms(sender: () => WebhookSender | null, carrier: () => RoomsCarrierHooks, model: () => ModelPort, now: () => number): { rooms: FakeRooms; provider: RoomsPort; bridge(input: { carrierCallId: string; sip: string; from: string; to: string; channel: string; direction: 'inbound' | 'outbound' }): void; hungUp(carrierCallId: string): void } {
  const project = `p_${randomBytes(6).toString('hex')}`;
  const secret = randomBytes(24).toString('hex');
  const rooms: FakeRoom[] = [];
  const opened = new Map<string, number>();
  const tokens = new Map<string, RoomGrant>();
  const grants: RoomGrant[] = [];
  const starting = new Map<string, Promise<RoomEventResult>>();
  const workers = new Map<string, CallWorker>();
  const turns = new Map<string, Promise<unknown>>();
  const undelivered: { what: string; error: string }[] = [];
  let down = false;
  let noWorker = false;
  const refused = (): Promise<never> => Promise.reject(new Error('connect ECONNREFUSED: the room service is unreachable'));

  const find = (name: string): FakeRoom => {
    const room = rooms.find((r) => r.name === name);
    if (!room) throw new Error(`the fake rooms have no room ${name}`);
    return room;
  };
  const open = (name: string, metadata: Record<string, string> = {}): FakeRoom => {
    const known = rooms.find((r) => r.name === name && !r.closed);
    if (known) {
      Object.assign(known.metadata, metadata);
      return known;
    }
    const room: FakeRoom = { name, metadata: { ...metadata }, participants: [], transcript: [], recording: false, closed: false, sip: null, latenciesMs: [] };
    rooms.push(room);
    opened.set(name, performance.now());
    return room;
  };
  const sinceOpen = (room: FakeRoom) => Math.round(performance.now() - (opened.get(room.name) ?? performance.now()));
  const caller = (room: FakeRoom): RoomParticipant | undefined => room.participants.find((p) => (p.kind === 'phone' || p.kind === 'web') && p.state === 'joined');

  async function post(data: Record<string, unknown>): Promise<RoomEventResult> {
    const send = sender();
    if (!send) throw new Error('the harness delivers no room events: boot binds the fakes to the API');
    const payload = JSON.stringify({ id: `EV${randomBytes(12).toString('hex')}`, type: 'room', data });
    const body = JSON.stringify({ provider: ROOMS_PROVIDER, connection: project, payload, signature: hex(secret, payload) });
    return send(ROOMS_PROVIDER, (): WebhookRequest => ({ body, headers: { 'content-type': 'application/json' } }));
  }
  const later = (what: string, sent: Promise<RoomEventResult>) => {
    void sent.then(
      (result) => {
        if (result.status >= 300) undelivered.push({ what, error: `HTTP ${result.status}: ${result.body ?? ''}` });
      },
      (error: unknown) => undelivered.push({ what, error: String(error) }),
    );
  };

  const join = (room: FakeRoom, participant: RoomParticipant) => {
    const known = room.participants.find((p) => p.identity === participant.identity);
    if (known) Object.assign(known, participant);
    else room.participants.push(participant);
  };

  const TAKEN: RoomEventResult = { status: 200 };
  const answered = (result: RoomEventResult): Record<string, unknown> => {
    if (result.status >= 300) return {};
    const body = JSON.parse(result.body ?? '{}') as Record<string, unknown> & { data?: Record<string, unknown> };
    return body.data ?? body;
  };
  const at = () => new Date(now()).toISOString();
  const timeline = (room: FakeRoom, line: Record<string, unknown>) => post({ event: 'timeline', room: room.name, line: { at: at(), ...line } });

  async function says(room: FakeRoom, worker: CallWorker, words: string): Promise<RoomEventResult> {
    if (room.closed) return TAKEN;
    worker.heard.push({ role: 'assistant', content: words });
    const kept = await post({ event: 'said', room: room.name, from: 'agent', text: words, at: at() });
    room.transcript.push({ ms: sinceOpen(room), identity: 'agent', words });
    return kept;
  }

  async function takeCall(room: FakeRoom): Promise<RoomEventResult> {
    let setup = await post({ event: 'setup', room: room.name, resume: false });
    for (let tries = 0; setup.status === 404 && tries < 20; tries++) {
      await new Promise((resolve) => setTimeout(resolve, 500));
      setup = await post({ event: 'setup', room: room.name, resume: false });
    }
    const session = answered(setup)['session'] as CallSession | null | undefined;
    if (!session) return setup;
    const worker: CallWorker = { session, heard: [], quietSeconds: 0, prompted: false };
    workers.set(room.name, worker);
    join(room, { identity: 'agent', kind: 'agent', state: 'joined', carrierCallId: null, phone: null, userId: null });
    const live = await post({ event: 'live', room: room.name });
    return live.status >= 300 ? live : says(room, worker, session.opening);
  }

  const callerJoined = (room: FakeRoom): Promise<RoomEventResult> => {
    if (noWorker || room.metadata['agentId'] === undefined) return Promise.resolve(TAKEN);
    const known = starting.get(room.name);
    if (known) return known;
    const started = takeCall(room);
    starting.set(room.name, started);
    turns.set(room.name, started.catch(() => undefined));
    return started;
  };
  const callerLeft = async (room: FakeRoom, p: RoomParticipant): Promise<RoomEventResult> => {
    await starting.get(room.name)?.catch(() => undefined);
    return workers.has(room.name) ? post({ event: 'participant-left', room: room.name, identity: p.identity, kind: p.kind }) : TAKEN;
  };

  const inTurn = (room: FakeRoom, work: (worker: CallWorker) => Promise<RoomEventResult>): Promise<RoomEventResult> => {
    const turn = (turns.get(room.name) ?? Promise.resolve()).then(() => {
      const worker = workers.get(room.name);
      return worker && !room.closed ? work(worker) : TAKEN;
    });
    turns.set(room.name, turn.catch(() => undefined));
    return turn;
  };

  async function runTool(room: FakeRoom, name: string, input: unknown): Promise<Record<string, unknown>> {
    const started = performance.now();
    const answer = await post({ event: 'tool', room: room.name, name, input });
    const result = (answered(answer)['result'] ?? { outcome: 'refused', error: `HTTP ${answer.status} ${answer.body ?? ''}` }) as Record<string, unknown>;
    await timeline(room, { kind: 'tool', tool: name, ms: Math.round(performance.now() - started), outcome: result['outcome'] ?? null, ...(typeof result['error'] === 'string' ? { error: result['error'] } : {}) });
    return result;
  }

  async function answers(room: FakeRoom, worker: CallWorker, asked: number): Promise<RoomEventResult> {
    const { instructions, engine, tools } = worker.session;
    for (;;) {
      let reply: ModelReply;
      try {
        reply = await model().generate({
          requestId: `call-${randomUUID()}`,
          model: engine ?? 'pipeline',
          region: 'global',
          subAccountId: room.name.split('.')[0] ?? room.name,
          messages: [{ role: 'system', content: instructions }, ...worker.heard],
          tools: tools.map((t) => ({ name: t.name, description: t.description, inputSchema: t.parameters })),
        });
      } catch (error) {
        return timeline(room, { kind: 'error', error: (error instanceof Error ? error.message : String(error)).slice(0, 500) });
      }
      if (reply.kind === 'text') {
        room.latenciesMs.push(Math.round(performance.now() - asked));
        return says(room, worker, reply.text);
      }
      if (reply.kind !== 'tool-calls') throw new Error(`the model answered a call with ${reply.kind}`);
      worker.heard.push({ role: 'assistant', content: JSON.stringify({ toolCalls: reply.calls }) });
      for (const { id, tool, input } of reply.calls) worker.heard.push({ role: 'tool', content: JSON.stringify({ id, tool, ...(await runTool(room, tool, input)) }) });
      if (room.closed) return TAKEN;
    }
  }

  const rooms_: FakeRooms = {
    rooms,
    grants,
    grant: (token) => tokens.get(token),
    byCall: (id) => [...rooms].reverse().find((r) => r.participants.some((p) => p.carrierCallId === id)),
    get: find,
    said: (name) => find(name).transcript.filter((u) => u.identity === 'agent').map((u) => u.words),
    async join(token) {
      const held = tokens.get(token);
      if (!held) throw new Error('the fake rooms gave no such token');
      const room = find(held.room);
      join(room, { identity: held.identity, kind: 'web', state: 'joined', carrierCallId: null, phone: null, userId: null });
      const result = held.access === 'watch' ? TAKEN : await callerJoined(room);
      return { room: room.name, identity: held.identity, result };
    },
    async speak(name, words, identity) {
      const room = find(name);
      const who = identity ?? caller(room)?.identity;
      if (!who) throw new Error(`nobody is on the call in room ${name}`);
      room.transcript.push({ ms: sinceOpen(room), identity: who, words });
      const asked = performance.now();
      return inTurn(room, async (worker) => {
        worker.quietSeconds = 0;
        worker.prompted = false;
        const heard = await post({ event: 'said', room: name, from: 'contact', text: words, at: at() });
        if (heard.status >= 300) return heard;
        worker.heard.push({ role: 'user', content: words });
        return answers(room, worker, asked);
      });
    },
    async silence(name, seconds) {
      const room = find(name);
      return inTurn(room, async (worker) => {
        const quiet = worker.session.silence;
        worker.quietSeconds += seconds;
        if (!quiet || worker.quietSeconds < quiet.seconds * (worker.prompted ? 2 : 1)) return TAKEN;
        const ms = worker.quietSeconds * 1000;
        worker.quietSeconds = 0;
        await timeline(room, { kind: 'tool', tool: 'silence', ms, outcome: worker.prompted ? 'goodbye' : 'prompted' });
        if (!worker.prompted) {
          worker.prompted = true;
          return says(room, worker, quiet.prompt);
        }
        await provider.close(name);
        return TAKEN;
      });
    },
    accept(name, identity) {
      const room = find(name);
      const p = room.participants.find((x) => x.identity === identity);
      if (!p || p.state !== 'ringing') throw new Error(`${identity} is not ringing in room ${name}`);
      p.state = 'joined';
      return Promise.resolve(TAKEN);
    },
    async leave(name, identity) {
      const room = find(name);
      const p = room.participants.find((x) => x.identity === identity);
      if (p) p.state = 'left';
      if (p?.carrierCallId) await carrier().end(p.carrierCallId);
      return p ? callerLeft(room, p) : TAKEN;
    },
    undelivered,
    unreachable(on) {
      down = on;
    },
    workerless(on) {
      noWorker = on;
    },
    reset() {
      down = false;
      noWorker = false;
      rooms.length = 0;
      tokens.clear();
      grants.length = 0;
      starting.clear();
      workers.clear();
      turns.clear();
      opened.clear();
      undelivered.length = 0;
    },
  };

  const provider: RoomsPort = {
    provider: ROOMS_PROVIDER,
    project: () => ({ project, secret }),
    createRoom(name, metadata = {}, sip) {
      if (down) return refused();
      const room = open(name, metadata);
      if (sip !== undefined) room.sip = sip;
      return Promise.resolve({ room: room.name });
    },
    sipAddress: (room) => `sip:${room}@sip.rooms.fake`,
    token(room, identity, access = 'full') {
      if (down) return refused();
      find(room);
      const token = `tk_${randomBytes(16).toString('hex')}`;
      const grant: RoomGrant = { token, room, identity, access };
      tokens.set(token, grant);
      grants.push(grant);
      return Promise.resolve(token);
    },
    say(name, words) {
      const room = find(name);
      if (room.closed) return Promise.reject(new Error(`room ${name} has ended`));
      room.transcript.push({ ms: sinceOpen(room), identity: 'agent', words });
      return Promise.resolve();
    },
    async invite(name, who) {
      const room = find(name);
      if ('userId' in who) {
        const identity = `user:${who.userId}`;
        join(room, { identity, kind: 'user', state: 'ringing', carrierCallId: null, phone: null, userId: who.userId });
        return { identity };
      }
      const identity = `phone:${who.phone}`;
      const { carrierCallId } = await carrier().dial({ from: who.from, to: who.phone, room: name });
      join(room, { identity, kind: 'phone', state: 'ringing', carrierCallId, phone: who.phone, userId: null });
      return { identity };
    },
    async remove(name, identity) {
      const room = find(name);
      const p = room.participants.find((x) => x.identity === identity);
      if (!p) return;
      p.state = 'left';
      if (p.carrierCallId) await carrier().end(p.carrierCallId);
    },
    recording(name, on) {
      find(name).recording = on;
      return Promise.resolve();
    },
    async close(name) {
      const room = find(name);
      if (room.closed) return;
      room.closed = true;
      room.recording = false;
      room.sip = null;
      for (const p of room.participants) {
        if (p.state === 'left') continue;
        p.state = 'left';
        if (p.carrierCallId) await carrier().end(p.carrierCallId);
      }
      if (workers.has(name)) later(`room-finished ${name}`, post({ event: 'room-finished', room: name }));
    },
    engines() {
      return Promise.resolve({
        off: [{ engine: 'gpt-live', reason: 'Needs LiveKit Inference, which this voice server does not have.' }],
        live: [
          { id: 'gemini-live-1', name: 'Gemini Live 1', levels: ['minimal', 'low', 'medium', 'high'], vertex: false },
          { id: 'gemini-3.8-live-extended-thinking', name: 'Gemini 3.8 Live Extended Thinking', levels: [], vertex: false },
        ],
      });
    },
  };

  return {
    rooms: rooms_,
    provider,
    bridge(input) {
      const name = /^sip:([^@]+)@/.exec(input.sip)?.[1];
      if (!name) {
        undelivered.push({ what: `a bridge to ${input.sip}`, error: 'not a room address' });
        return;
      }
      const room = open(name);
      const phone = input.direction === 'inbound' ? input.from : input.to;
      const identity = `phone:${phone}`;
      join(room, { identity, kind: 'phone', state: 'joined', carrierCallId: input.carrierCallId, phone, userId: null });
      later(`the agent taking ${identity} in ${name}`, callerJoined(room));
    },
    hungUp(carrierCallId) {
      for (const room of rooms) {
        const p = room.participants.find((x) => x.carrierCallId === carrierCallId && x.state !== 'left');
        if (!p) continue;
        p.state = 'left';
        later(`participant-left ${p.identity} in ${room.name}`, callerLeft(room, p));
      }
    },
  };
}
