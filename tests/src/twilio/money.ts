// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { notFound, ok, refuse, type TwilioAsk } from './fake.ts';
import { TwilioPorting } from './porting.ts';

export interface TwilioUsage {
  readonly category: string;
  readonly count: string;
  readonly price: string;
  readonly start_date: string;
  readonly price_unit?: string;
  readonly as_of?: string;
}

export class TwilioMoney extends TwilioPorting {
  readonly prices = new Map<string, unknown>();
  readonly usage = new Map<string, TwilioUsage[]>();

  constructor() {
    super();
    const listed = (ask: TwilioAsk) => {
      const found = this.prices.get(`${ask.account} ${ask.path}`) ?? this.prices.get(ask.path);
      return found === undefined ? notFound(ask) : typeof found === 'number' ? refuse(20500, 'An internal server error has occurred', found) : ok(found);
    };
    this.serve({
      'GET pricing /v1/Messaging/Countries/{IsoCountry}': listed,
      'GET pricing /v1/PhoneNumbers/Countries/{IsoCountry}': listed,
      'GET pricing /v2/Voice/Countries': (ask) => this.paged(ask, 'countries', [...this.prices].flatMap(([path, of]) => (path.startsWith('/v2/Voice/Countries/') ? [{ country: (of as { country: string }).country, iso_country: path.slice(-2), url: `https://pricing.twilio.com${path}` }] : []))),
      'GET pricing /v2/Voice/Countries/{IsoCountry}': listed,
      'GET api /2010-04-01/Accounts/{AccountSid}/Usage/Records/Daily.json': (ask) => {
        const [from, to, category] = [ask.query.get('StartDate') ?? '', ask.query.get('EndDate') ?? '9999', ask.query.get('Category')];
        const under = ask.query.get('IncludeSubaccounts') === 'false' ? [] : [...this.accounts.values()].filter((a) => a.parent === ask.account).map((a) => a.sid);
        const records = [ask.account, ...under].flatMap((account) => (this.usage.get(account) ?? []).filter((u) => u.start_date >= from && u.start_date <= to && (category === null || u.category === category)));
        return this.listed(ask, 'usage_records', records.map((u) => ({
          account_sid: ask.account, api_version: '2010-04-01', as_of: `${new Date(this.now()).toISOString().slice(0, 19)}+00:00`, count_unit: 'messages', description: u.category, end_date: u.start_date, price_unit: 'usd', usage: u.count, usage_unit: 'messages',
          subresource_uris: {}, uri: `${ask.path}?Category=${u.category}&StartDate=${u.start_date}&EndDate=${u.start_date}`, ...u,
        })));
      },
    });
  }
}
