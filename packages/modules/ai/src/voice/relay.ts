// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { defineSeam } from '@mados/relay';
import { type RoomsPort } from './ports.ts';

type RoomCalls = Pick<RoomsPort, 'createRoom' | 'token' | 'say' | 'invite' | 'remove' | 'recording' | 'close'>;

export const ROOMS_SEAM = defineSeam<RoomCalls>('ai.rooms', ['createRoom', 'token', 'say', 'invite', 'remove', 'recording', 'close']);

