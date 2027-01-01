// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { defineHarnessModule, type ExampleFill } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

export const NEUTRAL_DOMAIN = 'brand-host.net';

export async function brandDomainRecords(call: (tool: 'brands.domains.check', input: Record<string, unknown>) => Promise<Record<string, unknown>>, brandId: unknown, host: string): Promise<{ type: string; host: string; value: string }[]> {
  const { records } = await call('brands.domains.check', { brandId, host });
  return (records as { type: string; name: string; value: string }[]).map(({ type, name, value }) => ({ type, host: name, value }));
}

export default defineHarnessModule({
  name: 'brands',
  after: ['records'],
  compose({ fakes }) {
    const tag = () => randomUUID().slice(0, 8);
    const added = async (call: Parameters<ExampleFill>[0]['call'], brandId: unknown, purpose: 'app' | 'links' | 'email'): Promise<string> => {
      const host = `${purpose}-${tag()}.bay.example`;
      const domain = await call('brands.domains.add', { brandId, host, purpose });
      const verification = domain['verification'] as { name: string; value: string } | undefined;
      if (!verification) throw new Error(`brands.domains.add answered no ownership record for ${host}`);
      fakes.dns.publish([{ type: 'TXT', host: verification.name, value: verification.value }]);
      return host;
    };
    const exampleFills: Record<string, ExampleFill> = {
      'brands.domains.add': () => Promise.resolve({ host: `app-${tag()}.bay.example` }),
      'brands.domains.verify': async ({ call, input }) => ({ host: await added(call, input['brandId'], 'app') }),
      'brands.domains.check': async ({ call, input }) => ({ host: await added(call, input['brandId'], 'app') }),
      'brands.links.set': async ({ call, input }) => {
        const host = await added(call, input['brandId'], 'links');
        await call('brands.domains.verify', { brandId: input['brandId'], host });
        return { host };
      },
      'brands.email-domain.set': async ({ call, input }) => {
        const domain = await added(call, input['brandId'], 'email');
        fakes.dns.publish(await brandDomainRecords(call, input['brandId'], domain));
        return { domain };
      },
    };
    return {
      tools: moduleTools('brands'),
      exampleFills,
    };
  },
});
