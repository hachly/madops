// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createAudioAnalyser, createLocalAudioTrack, Room, RoomEvent, Track, type LocalAudioTrack, type LocalTrack, type Participant, type RemoteTrack } from 'livekit-client';

const TEST_TOPIC = 'mados.test';
const WORDS_TOPIC = 'lk.transcription';
const STATE = 'lk.agent.state';
const MICROPHONE = 'madops.test-call.microphone';

export type AgentState = 'listening' | 'thinking' | 'speaking';
export type MicProblem = 'blocked' | 'missing' | 'busy' | 'other';

export interface Running {
  talks?: string;
  hears?: string;
  thinks?: string;
  speaks?: string;
  thinking?: string;
}

export interface Spoken {
  id: string;
  from: 'contact' | 'agent';
  text: string;
}

export interface CallEvents {
  ended: () => void;
  state: (state: AgentState) => void;
  words: (line: Spoken) => void;
  running: (parts: Running) => void;
  tool: (name: string, outcome: string | null) => void;
  replied: (ms: number) => void;
  soundBlocked: (blocked: boolean) => void;
  reconnecting: (on: boolean) => void;
}

export interface TestRoom {
  hangUp: () => void;
  mute: (on: boolean) => Promise<void>;
  microphone: (deviceId: string) => Promise<void>;
  sound: () => Promise<void>;
  levels: () => { agent: number; you: number };
}

export function micProblem(caught: unknown): MicProblem {
  const name = caught instanceof Error ? caught.name : '';
  if (name === 'NotAllowedError' || name === 'SecurityError' || name === 'PermissionDeniedError') return 'blocked';
  if (name === 'NotFoundError' || name === 'OverconstrainedError' || name === 'DevicesNotFoundError') return 'missing';
  if (name === 'NotReadableError' || name === 'AbortError' || name === 'TrackStartError') return 'busy';
  return 'other';
}

export function savedMicrophone(): string | null {
  try {
    return window.localStorage.getItem(MICROPHONE);
  } catch {
    return null;
  }
}

function keepMicrophone(deviceId: string) {
  try {
    window.localStorage.setItem(MICROPHONE, deviceId);
  } catch {
    return;
  }
}

const meter = (track: LocalAudioTrack | RemoteTrack) => createAudioAnalyser(track as Parameters<typeof createAudioAnalyser>[0], { smoothingTimeConstant: 0.5 });

const heard = { echoCancellation: true, noiseSuppression: true, autoGainControl: true } as const;

export async function openMicrophone(): Promise<LocalAudioTrack> {
  const saved = savedMicrophone();
  return createLocalAudioTrack({ ...heard, ...(saved ? { deviceId: { ideal: saved } } : {}) });
}

export async function microphoneAllowed(): Promise<boolean> {
  try {
    return (await navigator.permissions.query({ name: 'microphone' })).state === 'granted';
  } catch {
    return false;
  }
}

export async function microphones(): Promise<{ id: string; name: string }[]> {
  try {
    const all = await Room.getLocalDevices('audioinput', false);
    return all.filter((d) => d.deviceId && d.label && d.deviceId !== 'communications').map((d) => ({ id: d.deviceId, name: d.label }));
  } catch {
    return [];
  }
}

const isState = (state: string | undefined): state is AgentState => state === 'listening' || state === 'thinking' || state === 'speaking';

export async function openRoom(url: string, token: string, microphone: LocalAudioTrack, on: CallEvents): Promise<TestRoom> {
  const room = new Room({ audioCaptureDefaults: heard });
  let left = false;
  const players = new Map<string, HTMLMediaElement>();
  const meters: { agent?: ReturnType<typeof createAudioAnalyser>; you?: ReturnType<typeof createAudioAnalyser> } = {};
  const newest = new Map<string, number>();

  const close = () => {
    if (left) return;
    left = true;
    room.removeAllListeners();
    room.unregisterTextStreamHandler(WORDS_TOPIC);
    void meters.agent?.cleanup();
    void meters.you?.cleanup();
    for (const player of players.values()) player.remove();
    microphone.stop();
    void room.disconnect();
  };

  const stateOf = (participant: Participant) => {
    const state = participant.attributes[STATE];
    if (participant !== room.localParticipant && isState(state)) on.state(state);
  };

  room.registerTextStreamHandler(WORDS_TOPIC, (reader, sender) => {
    void (async () => {
      const id = reader.info.attributes?.['lk.segment_id'] ?? reader.info.id;
      const from = sender.identity === room.localParticipant.identity ? 'contact' : 'agent';
      const started = reader.info.timestamp;
      let text = '';
      for await (const chunk of reader) {
        if (left || (newest.get(id) ?? 0) > started) return;
        newest.set(id, started);
        text += chunk;
        on.words({ id, from, text });
      }
    })().catch(() => undefined);
  });
  room.on(RoomEvent.DataReceived, (payload, _from, _kind, topic) => {
    if (topic !== TEST_TOPIC) return;
    try {
      const said = JSON.parse(new TextDecoder().decode(payload)) as { type?: string; parts?: Running; tool?: string; line?: { kind?: string; latencyMs?: number; tool?: string; outcome?: string | null } };
      if (said.type === 'runs' && said.parts) on.running(said.parts);
      else if (said.type === 'tool' && said.tool) on.tool(said.tool, null);
      else if (said.type === 'timeline' && said.line?.kind === 'turn' && typeof said.line.latencyMs === 'number') on.replied(said.line.latencyMs);
      else if (said.type === 'timeline' && said.line?.kind === 'tool' && said.line.tool) on.tool(said.line.tool, said.line.outcome ?? 'done');
    } catch {
      return;
    }
  });
  room.on(RoomEvent.TrackSubscribed, (track: RemoteTrack) => {
    if (track.kind !== Track.Kind.Audio) return;
    const player = track.attach();
    player.hidden = true;
    document.body.append(player);
    players.set(track.sid ?? String(players.size), player);
    void meters.agent?.cleanup();
    meters.agent = meter(track);
  });
  room.on(RoomEvent.TrackUnsubscribed, (track: RemoteTrack) => {
    for (const player of track.detach()) player.remove();
  });
  room.on(RoomEvent.ParticipantAttributesChanged, (_changed, participant) => stateOf(participant));
  room.on(RoomEvent.ParticipantConnected, stateOf);
  room.on(RoomEvent.AudioPlaybackStatusChanged, () => on.soundBlocked(!room.canPlaybackAudio));
  room.on(RoomEvent.Reconnecting, () => on.reconnecting(true));
  room.on(RoomEvent.Reconnected, () => on.reconnecting(false));
  room.on(RoomEvent.Disconnected, () => {
    if (left) return;
    close();
    on.ended();
  });

  try {
    await room.connect(url, token);
    await room.localParticipant.publishTrack(microphone as LocalTrack, { source: Track.Source.Microphone });
  } catch (caught) {
    close();
    throw caught;
  }
  meters.you = meter(microphone);
  for (const participant of room.remoteParticipants.values()) stateOf(participant);
  void room.startAudio().catch(() => on.soundBlocked(true));
  return {
    hangUp: close,
    mute: async (muted) => {
      if (muted) await microphone.mute();
      else await microphone.unmute();
    },
    microphone: async (deviceId) => {
      await microphone.setDeviceId({ exact: deviceId });
      keepMicrophone(deviceId);
      void meters.you?.cleanup();
      meters.you = meter(microphone);
    },
    sound: async () => {
      await room.startAudio();
      on.soundBlocked(!room.canPlaybackAudio);
    },
    levels: () => ({ agent: meters.agent?.calculateVolume() ?? 0, you: microphone.isMuted ? 0 : (meters.you?.calculateVolume() ?? 0) }),
  };
}
