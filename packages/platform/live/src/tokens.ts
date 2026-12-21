// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { errors, jwtVerify } from 'jose';

function key(secret: string): Uint8Array {
  return new TextEncoder().encode(secret);
}

export class LiveTokenRefused extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'LiveTokenRefused';
  }
}

export async function verifyLiveTokens(secret: string, tokens: { connectionToken: string; feedToken: string; feed: string }, now: number): Promise<{ subject: string }> {
  const options = { algorithms: ['HS256'], currentDate: new Date(now) };
  const read = async (token: string, what: string) => {
    try {
      return (await jwtVerify(token, key(secret), options)).payload;
    } catch (error) {
      if (error instanceof errors.JOSEError) throw new LiveTokenRefused(`the ${what} token is refused: ${error.code}`);
      throw error;
    }
  };
  const connection = await read(tokens.connectionToken, 'connection');
  const subscription = await read(tokens.feedToken, 'subscription');
  if (typeof connection.sub !== 'string' || connection.sub === '') throw new LiveTokenRefused('the connection token names nobody');
  if (subscription.sub !== connection.sub) throw new LiveTokenRefused('the subscription token is for someone else');
  if (subscription['channel'] !== tokens.feed) throw new LiveTokenRefused('the subscription token is for another feed');
  return { subject: connection.sub };
}
