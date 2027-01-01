// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createServer, type Server } from 'node:http';
import { elevenVoices } from './engines/elevenlabs-voices.ts';
import { voiceSample } from './engines/samples.ts';
import { engines } from './engines/status.ts';
import { AgentDispatchClient } from 'livekit-server-sdk';
import { signedBy } from './events.ts';
import { reportError } from './log.ts';

export { post, sign, signedBy } from './events.ts';

export const AGENT_NAME = process.env['VOICE_AGENT_NAME'] === 'mados-voice-dev' ? 'mados-voice-dev' : process.env['K_REVISION'] ? `mados-voice-${process.env['K_REVISION']}` : 'mados-voice';
const DEV_AGENT = 'mados-voice-dev';

export interface WorkerConfig {
  liveKitUrl: string;
  apiKey: string;
  apiSecret: string;
  secret: string;
  port: number;
}

export function configOf(env: NodeJS.ProcessEnv): WorkerConfig {
  const need = (name: string) => {
    const value = env[name];
    if (value === undefined || value === '') throw new Error(`the voice worker needs ${name}`);
    return value;
  };
  return {
    liveKitUrl: need('LIVEKIT_URL'),
    apiKey: need('LIVEKIT_API_KEY'),
    apiSecret: need('LIVEKIT_API_SECRET'),
    secret: need('VOICE_EVENT_SECRET'),
    port: Number(env['PORT'] ?? 8080),
  };
}

const MAX_JOIN_BYTES = 16 * 1024;

export function startJoins(config: WorkerConfig, onError: (error: unknown) => void = (error) => reportError('serving a join', error)): Server {
  const dispatch = new AgentDispatchClient(config.liveKitUrl, config.apiKey, config.apiSecret);
  const dispatched = new Set<string>();
  const server = createServer((request, response) => {
    if (request.method === 'GET' && request.url === '/health') {
      response.writeHead(200).end('ok');
      return;
    }
    if (request.method === 'GET' && request.url?.startsWith('/sample?')) {
      const q = new URL(request.url, 'http://worker').searchParams;
      const voice = q.get('voice') ?? '';
      if (!/^[A-Za-z]{2,30}$/.test(voice)) {
        response.writeHead(400).end();
        return;
      }
      void voiceSample(voice, q.get('language') ?? 'en-US', q.get('engine') ?? '', engines(process.env).chirp, process.env['GOOGLE_CLOUD_PROJECT'] ?? '').then(
        (wav) => response.writeHead(200, { 'content-type': 'audio/wav', 'cache-control': 'max-age=86400' }).end(wav),
        (error: unknown) => {
          reportError('making a voice sample', error);
          response.writeHead(502).end();
        },
      );
      return;
    }
    if (request.method === 'GET' && request.url === '/engines') {
      response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(engines(process.env)));
      return;
    }
    if (request.method === 'GET' && request.url === '/voices/elevenlabs') {
      void elevenVoices(process.env).then(
        (voices) => response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(voices)),
        () => response.writeHead(500).end(),
      );
      return;
    }
    if (request.method !== 'POST' || request.url !== '/join') {
      response.writeHead(404).end();
      return;
    }
    const declared = Number(request.headers['content-length'] ?? 0);
    if (!Number.isFinite(declared) || declared > MAX_JOIN_BYTES) {
      response.writeHead(413, { connection: 'close' }).end();
      request.destroy();
      return;
    }
    const chunks: Buffer[] = [];
    let size = 0;
    request.on('data', (chunk: Buffer) => {
      if (size > MAX_JOIN_BYTES) return;
      size += chunk.length;
      if (size > MAX_JOIN_BYTES) {
        response.writeHead(413, { connection: 'close' }).end();
        request.destroy();
        return;
      }
      chunks.push(chunk);
    });
    request.on('end', () => {
      if (size > MAX_JOIN_BYTES) return;
      const body = Buffer.concat(chunks).toString('utf8');
      const signature = request.headers['x-signature'];
      if (typeof signature !== 'string' || !signedBy(config.secret, body, signature)) {
        response.writeHead(401).end();
        return;
      }
      let join: { room?: unknown; agent?: unknown };
      try {
        join = JSON.parse(body) as { room?: unknown; agent?: unknown };
      } catch {
        response.writeHead(400).end();
        return;
      }
      if (typeof join.room !== 'string' || join.room === '') {
        response.writeHead(400).end();
        return;
      }
      const room = join.room;
      if (dispatched.has(room)) {
        response.writeHead(202).end();
        return;
      }
      dispatch
        .createDispatch(room, join.agent === DEV_AGENT ? DEV_AGENT : AGENT_NAME)
        .then(() => {
          dispatched.add(room);
          response.writeHead(202).end();
        })
        .catch((error: unknown) => {
          onError(error);
          response.writeHead(502).end();
        });
    });
  });
  server.listen(config.port);
  void elevenVoices(process.env).catch(() => undefined);
  engines(process.env);
  return server;
}
