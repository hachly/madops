// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { subAccountOfSipRoom } from './sip-carrier.ts';

export interface SipLogin {
  username: string;
  password: string;
}

export interface RoomsPort {
  readonly provider: string;
  project(): { project: string; secret: string };
  createRoom(name: string, metadata?: Record<string, string>, sip?: SipLogin): Promise<{ room: string }>;
  sipAddress(room: string): string;
  token(room: string, identity: string): Promise<string>;
  readonly url?: string;
  say(room: string, words: string): Promise<void>;
  invite(room: string, who: { userId: string } | { phone: string; from: string }): Promise<{ identity: string }>;
  canDial?(): boolean;
  remove(room: string, identity: string): Promise<void>;
  recording(room: string, on: boolean): Promise<void>;
  close(room: string): Promise<void>;
  enginesOff?(): Promise<{ engine: string; reason: string }[]>;
  elevenVoices?(): Promise<{ voices: { id: string; name: string; labels: Record<string, string> }[]; default: string | null }>;
  voiceSample?(voice: string, language: string): Promise<Buffer>;
  signal?(room: string, data: Record<string, unknown>): Promise<void>;
  agentsIn?(room: string): Promise<number>;
  rejoin?(room: string, metadata?: Record<string, string>): Promise<void>;
}

export class RoomsUnavailable extends Error {
  readonly forNow: boolean;
  constructor(message: string, forNow: boolean) {
    super(message);
    this.name = 'RoomsUnavailable';
    this.forNow = forNow;
  }
}

export function subAccountOfRoom(room: string): string | null {
  const match = /^([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})\.[0-9a-f-]{36}$/i.exec(room);
  return match?.[1] ?? subAccountOfSipRoom(room);
}
