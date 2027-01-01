// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac, randomUUID } from 'node:crypto';
import { createServer, request } from 'node:http';
import type { AddressInfo } from 'node:net';
import type { Harness } from './boot.ts';

const SECRET = 'whsec_stand_in';

export async function stripeStandIn() {
  const kept = new Map<string, unknown>([['/v1/country_specs/GB', { id: 'GB', supported_payment_currencies: ['gbp', 'usd'] }]]);
  const refused = new Map<string, { status: number; code: string }>();
  const asked: string[] = [];
  const stand = { kept, refused, asked, slowMs: 0 };
  const invoices = (asks: URLSearchParams) =>
    [...kept]
      .filter(([path]) => path.startsWith('/v1/invoices/'))
      .map(([, invoice]) => invoice as { status: string; created: number; parent: { subscription_details: { subscription: string } } })
      .filter((i) => i.parent.subscription_details.subscription === asks.get('subscription') && i.status === asks.get('status') && i.created >= Number(asks.get('created[gte]')));
  let count = 0;
  const server = createServer((call, response) => {
    const { pathname: path, searchParams } = new URL(call.url ?? '/', 'http://stripe');
    asked.push(path);
    const id = `${path === '/v2/core/accounts' ? 'acct' : path.endsWith('/sessions') ? 'cs' : 'obj'}_${++count}`;
    const no = refused.get(path);
    const answer = no ? { error: { type: 'invalid_request_error', code: no.code } } : call.method === 'GET' ? (kept.get(path) ?? { data: path === '/v1/invoices' ? invoices(searchParams) : [] }) : { id, url: `https://checkout.stripe.example/${id}` };
    const slow = path.startsWith('/v1/accounts/') ? stand.slowMs : 0;
    setTimeout(() => response.writeHead(no?.status ?? 200, { 'content-type': 'application/json' }).end(typeof answer === 'string' ? answer : JSON.stringify(answer)), slow);
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  return Object.assign(stand, {
    env: {
      MADOS_STRIPE_STAND_IN: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
      MADOS_STRIPE_SECRET_KEY: 'sk_test_stand_in',
      MADOS_STRIPE_PUBLISHABLE_KEY: 'pk_test_stand_in',
      MADOS_STRIPE_CONNECT_WEBHOOK_SECRET: SECRET,
      MADOS_HOOK_BASE: 'https://hooks.example',
    },
    notice(h: Harness, account: string, type: string, object: Record<string, unknown>): Promise<number> {
      const t = Math.floor(h.clock.now() / 1000);
      const body = JSON.stringify({ id: `evt_${randomUUID()}`, type, livemode: false, account, created: t, data: { object } });
      const v1 = createHmac('sha256', SECRET).update(`${t}.${body}`).digest('hex');
      const headers = { host: 'hooks.example', 'content-type': 'application/json', 'stripe-signature': `t=${t},v1=${v1}` };
      return new Promise((resolve, reject) => {
        request({ port: h.rust.port, method: 'POST', path: '/hooks/stripe/events/connect', headers }, (answer) => resolve(answer.resume().statusCode ?? 0)).on('error', reject).end(body);
      });
    },
    close: () => server.close(),
  });
}
