// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { prospectSeam, relayProspectData } from '@mados/prospecting';
import { harnessRelayLink } from '../relay-link.ts';
import { bridged, bridgeMethods } from '../rust-server.ts';
import { defineHarnessModule } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

export default defineHarnessModule({
  name: 'prospecting',
  after: ['records'],
  compose({ pools, fakes, options, onError, now, rust }) {
    function throughRelay() {
      fakes.relay.serve(prospectSeam('fake'), fakes.prospects.port);
      const link = harnessRelayLink({ pools, fakes, options, onError, now });
      return relayProspectData(fakes.relay.connector, () => {
        const standing = link.standingNow();
        const vendor = standing?.prospecting?.vendor;
        return vendor !== undefined && standing?.seams.includes(prospectSeam(vendor).name) === true ? vendor : null;
      });
    }
    const provider = options.relay?.prospecting ? throughRelay() : fakes.prospects.port;
    bridgeMethods((route, handler) => rust.bridge(route, handler), 'fakes/prospecting', provider, ['search', 'audit']);
    rust.bridge('fakes/prospecting/provider', bridged(() => ({ name: provider.name, available: provider.available !== false })));
    return {
      tools: moduleTools('prospecting'),
      makers: {
        prospect: async ({ call }) => {
          const prospect = await call('prospects.create', { name: `Northwind Bakery ${randomUUID().slice(0, 8)}`, city: 'Lyon', website: 'https://northwind.example' });
          return String(prospect['id']);
        },
      },
    };
  },
});
