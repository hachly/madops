// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { StandInAirtable, install } from './airtable.ts';
import { exampleBases } from './bases.ts';

const asked = new URLSearchParams(window.location.search);
const base = exampleBases(asked.get('run') ?? undefined, Number(asked.get('size') ?? 500))[asked.get('base') ?? 'leads'];
if (!base) throw new Error('No such example base.');
const standIn = new StandInAirtable(base, asked.get('user') ?? undefined);
install(standIn);
Object.assign(window, { standIn });
await import('../frontend/index.tsx');
