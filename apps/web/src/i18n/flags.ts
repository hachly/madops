// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

/* eslint-disable design/no-raw-styles */
import type { languages } from './languages.ts';

type Shape = readonly [fill: string, path: string];

const FIELD = 'M0 0h24v16H0z';
const TOP = 'M0 0h24v5.34H0z';
const BOTTOM = 'M0 10.67h24V16H0z';
const LEFT = 'M0 0h8v16H0z';
const RIGHT = 'M16 0h8v16h-8z';

export const flags: Partial<Record<keyof typeof languages, readonly Shape[]>> = {
  de: [['#dd0000', FIELD], ['#000000', TOP], ['#ffcc00', BOTTOM]],
  en: [
    ['#012169', FIELD],
    ['#ffffff', 'M-.89 1.33.89-1.33l24 16-1.78 2.66zM23.11-1.33l1.78 2.66-24 16-1.78-2.66zM9.33 0h5.34v16H9.33zM0 5.33h24v5.34H0z'],
    ['#c8102e', 'M-.3.46.3-.46l24 16-.6.92zM23.7-.46l.6.92-24 16-.6-.92z'],
    ['#ffffff', 'M9.33 0h5.34v16H9.33zM0 5.33h24v5.34H0z'],
    ['#c8102e', 'M10.4 0h3.2v16h-3.2zM0 6.4h24v3.2H0z'],
  ],
  es: [['#aa151b', FIELD], ['#f1bf00', 'M0 4h24v8H0z']],
  fr: [['#ffffff', FIELD], ['#002654', LEFT], ['#ce1126', RIGHT]],
  it: [['#ffffff', FIELD], ['#008c45', LEFT], ['#cd212a', RIGHT]],
  nl: [['#ffffff', FIELD], ['#ae1c28', TOP], ['#21468b', BOTTOM]],
  pt: [
    ['#009739', FIELD],
    ['#fedd00', 'M12 1.7 22 8l-10 6.3L2 8z'],
    ['#012169', 'M8.4 8a3.6 3.6 0 1 0 7.2 0 3.6 3.6 0 1 0-7.2 0z'],
    ['#ffffff', 'M8.5 7.1c2.6-.2 5 .5 6.9 2.1l-.3.7c-1.8-1.5-4.2-2.2-6.7-2z'],
  ],
  uk: [['#ffd700', FIELD], ['#0057b7', 'M0 0h24v8H0z']],
  ar: [['#ffffff', FIELD], ['#009639', TOP], ['#000000', BOTTOM], ['#c8102e', 'M0 0h6v16H0z']],
};
