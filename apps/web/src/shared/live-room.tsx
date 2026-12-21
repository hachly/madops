// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Avatar, Button, Icon, Input, Notice, cn } from '@mados/ui';
import { Room, RoomEvent, Track, type Participant } from 'livekit-client';
import { Mic, MicOff, MonitorUp, PhoneOff, SendHorizontal, Video, VideoOff } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';

export interface LiveRoomText {
  connecting: string;
  failed: string;
  recording: string;
  mic: string;
  camera: string;
  share: string;
  leave: string;
  chat: string;
  message: string;
  send: string;
  someone: string;
}

export type LiveRoomNames = (identities: readonly string[]) => Promise<ReadonlyMap<string, string | null>>;

const CHAT_TOPIC = 'lk.chat';
const CHAT_MAX = 2000;

interface ChatLine {
  id: string;
  from: string;
  body: string;
}

function Tile({ participant, name }: { participant: Participant; name: string }) {
  const video = useRef<HTMLVideoElement>(null);
  const publication = participant.getTrackPublication(Track.Source.ScreenShare) ?? participant.getTrackPublication(Track.Source.Camera);
  const track = publication?.track;
  useEffect(() => {
    const element = video.current;
    if (!track || !element) return;
    track.attach(element);
    return () => {
      track.detach(element);
    };
  }, [track]);
  return (
    <div className="relative flex aspect-video items-center justify-center overflow-hidden rounded-md border border-border bg-surface-subtle" data-testid="live-tile">
      {track ? <video ref={video} autoPlay playsInline muted={participant.isLocal} className="size-full object-cover" /> : <Avatar name={name} size={28} />}
      <span className="absolute bottom-1 start-1 max-w-full truncate rounded-sm bg-surface px-1.5 text-small text-text" data-testid="live-tile-name">
        {name}
      </span>
    </div>
  );
}

function Chat({ lines, nameOf, mine, live, text, onSend }: { lines: readonly ChatLine[]; nameOf: (identity: string) => string; mine: string; live: boolean; text: LiveRoomText; onSend: (body: string) => Promise<void> }) {
  const [draft, setDraft] = useState('');
  const [sending, setSending] = useState(false);
  const list = useRef<HTMLOListElement>(null);
  useEffect(() => {
    const element = list.current;
    if (element) element.scrollTop = element.scrollHeight;
  }, [lines.length]);
  const send = () => {
    const body = draft.trim();
    if (!body || sending) return;
    setSending(true);
    onSend(body).then(
      () => {
        setDraft('');
        setSending(false);
      },
      () => setSending(false),
    );
  };
  return (
    <section className="flex flex-col rounded-md border border-border bg-surface" aria-label={text.chat} data-testid="live-chat">
      <h2 className="border-b border-border px-3 py-2 text-title-sm text-text">{text.chat}</h2>
      <ol ref={list} className="flex max-h-72 min-h-24 flex-1 flex-col gap-3 overflow-y-auto p-3 lg:max-h-96" aria-live="polite">
        {lines.map((line) => (
          <li key={line.id} className="flex items-start gap-2" data-testid="live-chat-line">
            <Avatar name={nameOf(line.from)} size={22} />
            <div className="flex min-w-0 flex-col">
              <span className={cn('text-small-medium', line.from === mine ? 'text-text-accent' : 'text-text')} data-testid="live-chat-from">
                {nameOf(line.from)}
              </span>
              <p className="whitespace-pre-wrap break-words text-body text-text">{line.body}</p>
            </div>
          </li>
        ))}
      </ol>
      <form
        className="flex items-center gap-2 border-t border-border p-2"
        onSubmit={(e) => {
          e.preventDefault();
          send();
        }}
      >
        <Input aria-label={text.message} placeholder={text.message} value={draft} maxLength={CHAT_MAX} disabled={!live} onChange={(e) => setDraft(e.target.value)} data-testid="live-chat-text" />
        <Button type="submit" variant="primary" aria-label={text.send} disabled={!live || sending || !draft.trim()} data-testid="live-chat-send">
          <Icon icon={SendHorizontal} size="sm" className="rtl:-scale-x-100" />
        </Button>
      </form>
    </section>
  );
}

export function RecordingNotice({ text }: { text: string }) {
  return <Notice tone="warning" title={text} data-testid="live-recording-notice" />;
}

export function LiveRoom({
  url,
  token,
  recording,
  watchOnly = false,
  text,
  names,
  onLeave,
}: {
  url: string;
  token: string;
  recording: boolean;
  watchOnly?: boolean;
  text: LiveRoomText;
  names?: LiveRoomNames;
  onLeave: () => void;
}) {
  const [room] = useState(() => new Room({ adaptiveStream: true, dynacast: true }));
  const [state, setState] = useState<'connecting' | 'live' | 'failed'>('connecting');
  const [lines, setLines] = useState<ChatLine[]>([]);
  const [named, setNamed] = useState<ReadonlyMap<string, string | null>>(new Map());
  const asked = useRef(new Set<string>());
  const namesRef = useRef(names);
  namesRef.current = names;
  const leaveRef = useRef(onLeave);
  leaveRef.current = onLeave;
  const [, redraw] = useState(0);
  useEffect(() => {
    let left = false;
    let joined = false;
    const update = () => redraw((n) => n + 1);
    room.on(RoomEvent.ParticipantConnected, update).on(RoomEvent.ParticipantDisconnected, update).on(RoomEvent.TrackSubscribed, update).on(RoomEvent.TrackUnsubscribed, update).on(RoomEvent.LocalTrackPublished, update).on(RoomEvent.LocalTrackUnpublished, update);
    room.on(RoomEvent.Disconnected, () => {
      if (!left && joined) leaveRef.current();
    });
    room.registerTextStreamHandler(CHAT_TOPIC, (reader, from) => {
      void reader.readAll().then((body) => {
        if (!left && body.trim()) setLines((all) => [...all, { id: reader.info.id, from: from.identity, body }]);
      });
    });
    room.connect(url, token).then(
      () => {
        joined = true;
        setState('live');
      },
      () => setState('failed'),
    );
    return () => {
      left = true;
      room.unregisterTextStreamHandler(CHAT_TOPIC);
      void room.disconnect();
    };
  }, [room, url, token]);
  const local = room.localParticipant;
  const people = [local, ...room.remoteParticipants.values()];
  const identities = [...new Set([...people.map((p) => p.identity), ...lines.map((l) => l.from)])].filter((i) => i !== '');
  const unnamed = identities.filter((i) => !asked.current.has(i)).join('\n');
  useEffect(() => {
    const ask = namesRef.current;
    if (!ask || unnamed === '') return;
    const fresh = unnamed.split('\n');
    for (const identity of fresh) asked.current.add(identity);
    ask(fresh).then(
      (found) => setNamed((before) => new Map([...before, ...found])),
      () => {
        for (const identity of fresh) asked.current.delete(identity);
      },
    );
  }, [unnamed]);
  const nameOf = (identity: string) => named.get(identity) ?? text.someone;
  const sendChat = async (body: string) => {
    const sent = await local.sendText(body, { topic: CHAT_TOPIC });
    setLines((all) => [...all, { id: sent.id, from: local.identity, body }]);
  };
  return (
    <div className="flex flex-col gap-3" data-testid="live-room">
      {recording ? <RecordingNotice text={text.recording} /> : null}
      {state === 'connecting' ? <p className="text-body text-text-muted">{text.connecting}</p> : null}
      {state === 'failed' ? <Notice tone="danger" title={text.failed} /> : null}
      <div className="grid grid-cols-1 gap-3 lg:grid-cols-3">
        <div className="flex flex-col gap-3 lg:col-span-2">
          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            {state === 'live' ? people.map((p) => <Tile key={p.identity} participant={p} name={nameOf(p.identity)} />) : null}
          </div>
          <div className="flex flex-wrap items-center justify-center gap-2">
            {watchOnly ? null : (
              <>
                <Button aria-label={text.mic} aria-pressed={local.isMicrophoneEnabled} disabled={state !== 'live'} onClick={() => void local.setMicrophoneEnabled(!local.isMicrophoneEnabled).then(() => redraw((n) => n + 1))}>
                  <Icon icon={local.isMicrophoneEnabled ? Mic : MicOff} size="sm" />
                </Button>
                <Button aria-label={text.camera} aria-pressed={local.isCameraEnabled} disabled={state !== 'live'} onClick={() => void local.setCameraEnabled(!local.isCameraEnabled).then(() => redraw((n) => n + 1))}>
                  <Icon icon={local.isCameraEnabled ? Video : VideoOff} size="sm" />
                </Button>
                <Button aria-label={text.share} aria-pressed={local.isScreenShareEnabled} disabled={state !== 'live'} onClick={() => void local.setScreenShareEnabled(!local.isScreenShareEnabled).then(() => redraw((n) => n + 1))}>
                  <Icon icon={MonitorUp} size="sm" />
                </Button>
              </>
            )}
            <Button variant="danger" onClick={onLeave} data-testid="live-leave">
              <Icon icon={PhoneOff} size="sm" />
              {text.leave}
            </Button>
          </div>
        </div>
        <Chat lines={lines} nameOf={nameOf} mine={local.identity} live={state === 'live'} text={text} onSend={sendChat} />
      </div>
    </div>
  );
}
