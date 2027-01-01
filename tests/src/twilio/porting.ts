// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { notFound, ok, refuse, rfc2822, sid, type Posted, type TwilioAsk } from './fake.ts';
import { TwilioRegistrations } from './registrations.ts';

type NumberStatus = 'In Review' | 'Waiting for Signature' | 'Port Submitted' | 'Port Pending' | 'Port Rejected' | 'Completed' | 'Canceling' | 'Canceled';

export interface TwilioPort {
  readonly sid: string;
  readonly asker: string;
  readonly account: string;
  readonly asked: Record<string, unknown>;
  readonly numbers: { sid: string; number: string; status: NumberStatus; reason: string | null; code: number | null; moving?: boolean }[];
  readonly made: number;
  status: 'In Review' | 'Waiting for Signature' | 'In Progress' | 'Action Required' | 'Completed' | 'Canceling' | 'Canceled';
}

interface PortAsk {
  account_sid?: string;
  documents?: string[];
  phone_numbers?: { phone_number: string; pin?: string }[];
  losing_carrier_information?: Record<string, unknown>;
}

const LOSING = ['customer_type', 'customer_name', 'account_telephone_number', 'authorized_representative', 'authorized_representative_email'];
const wrong = (message: string) => refuse(400, message);

export class TwilioPorting extends TwilioRegistrations {
  readonly ports = new Map<string, TwilioPort>();
  readonly documents = new Map<string, { account: string; type: string }>();
  readonly codeCalls: { call: string; account: string; number: string; code: string; callback: string | null }[] = [];
  portWebhook: string | null = null;

  constructor() {
    super();
    const mine = (ask: TwilioAsk) => {
      const port = this.ports.get(ask.at[0] ?? '');
      return port && (port.asker === ask.signedInAs || port.account === ask.signedInAs) ? port : undefined;
    };
    this.serve({
      'POST numbers-upload /v1/Documents': (ask) => {
        const type = /name="document_type"\r\n\r\n([a-z_]+)/.exec(ask.raw)?.[1];
        if (type !== 'utility_bill') return refuse(70002, 'Document type not found');
        if (!/name="File"; filename="[^"]+"/.test(ask.raw)) return refuse(70002, 'File is missing');
        const made = sid('RD');
        this.documents.set(made, { account: ask.signedInAs, type });
        return ok({ sid: made, account_sid: ask.signedInAs, document_type: type, version: 1, status: 'DRAFT', friendly_name: 'Utility Bill', mime_type: 'application/pdf', failure_reason: null, created_by: ask.signedInAs }, 201);
      },
      'POST numbers /v1/Porting/Configuration/Webhook': (ask) => {
        const asked = JSON.parse(ask.raw) as { port_in_target_url?: string };
        this.portWebhook = asked.port_in_target_url ?? null;
        return ok({ ...asked, url: 'https://numbers.twilio.com/v1/Porting/Configuration/Webhook' }, 201);
      },
      'POST numbers /v1/Porting/PortIn': (ask) => {
        const asked = JSON.parse(ask.raw) as PortAsk;
        const numbers = asked.phone_numbers ?? [];
        const losing = asked.losing_carrier_information ?? {};
        if (numbers.length < 1 || numbers.length > 1000) return wrong('phoneNumbers: size must be between 1 and 1000');
        if (!(asked.documents ?? []).some((d) => this.documents.get(d)?.type === 'utility_bill')) return wrong('Invalid documents');
        const missing = LOSING.find((name) => typeof losing[name] !== 'string' || losing[name] === '');
        if (missing !== undefined) return wrong(`losingCarrierInformation.${missing}: must not be blank`);
        const account = asked.account_sid ?? ask.signedInAs;
        if (account !== ask.signedInAs && this.accounts.get(account)?.parent !== ask.signedInAs) return refuse(20403, 'Account lacks permission to access the API (possibly suspended or closed)', 403);
        const moving = (number: string) => [...this.ports.values()].some((p) => p.asker === ask.signedInAs && p.status !== 'Canceled' && p.numbers.some((n) => n.number === number && n.status !== 'Canceled'));
        const made: TwilioPort = {
          sid: sid('KW'), asker: ask.signedInAs, account, asked: { ...asked }, made: this.now(), status: numbers.every((n) => moving(n.phone_number)) ? 'Canceled' : 'In Review',
          numbers: numbers.map((n) => ({ sid: sid('PU'), number: n.phone_number, status: moving(n.phone_number) ? 'Canceled' : 'In Review', reason: null, code: null, moving: moving(n.phone_number) })),
        };
        this.ports.set(made.sid, made);
        return ok(this.portJson(made), 201);
      },
      'GET numbers /v1/Porting/PortIn/PortInRequests': (ask) => {
        const after = Date.parse(ask.query.get('CreatedAfter') ?? '1970-01-01');
        const found = [...this.ports.values()].filter((p) => p.asker === ask.signedInAs && p.made > after).reverse();
        const from = Math.max(0, found.findIndex((p) => p.sid === ask.query.get('Token')));
        const size = Number(ask.query.get('Size') ?? 20);
        return ok({
          port_in_requests: found.slice(from, from + size).map((p) => ({
            port_in_request_sid: p.sid, port_in_request_status: p.status, status_last_updated_timestamp: '2026-12-23', phone_numbers_requested: p.numbers.length, phone_numbers_ported: p.numbers.filter((n) => n.status === 'Completed').length, suggested_action: null,
          })),
          meta: { next_token: found[from + size]?.sid ?? null, previous_token: null },
        });
      },
      'GET numbers /v1/Porting/PortIn/{PortInRequestSid}': (ask) => {
        const port = mine(ask);
        return port ? ok(this.portJson(port)) : notFound(ask);
      },
      'DELETE numbers /v1/Porting/PortIn/{PortInRequestSid}': (ask) => {
        const port = mine(ask);
        if (!port) return notFound(ask);
        port.status = 'Canceled';
        for (const n of port.numbers) if (n.status !== 'Completed') n.status = 'Canceled';
        return { status: 204 };
      },
      'GET api /2010-04-01/Accounts/{AccountSid}/OutgoingCallerIds.json': (ask) => {
        const wanted = ask.query.get('PhoneNumber');
        const found = [...this.callerIds.values()].filter((c) => c.account === ask.account && (wanted === null || c.number === wanted));
        return this.listed(ask, 'outgoing_caller_ids', found.map((c) => ({ sid: c.sid, account_sid: c.account, friendly_name: c.number, phone_number: c.number, date_created: rfc2822(this.now()), date_updated: rfc2822(this.now()), uri: `/2010-04-01/Accounts/${c.account}/OutgoingCallerIds/${c.sid}.json` })));
      },
      'POST api /2010-04-01/Accounts/{AccountSid}/OutgoingCallerIds.json': (ask) => {
        const number = ask.form.get('PhoneNumber') ?? '';
        if ([...this.callerIds.values()].some((c) => c.account === ask.account && c.number === number)) return refuse(21450, 'Phone number already validated for your account');
        const made = { call: sid('CA'), account: ask.account, number, code: String(100_000 + this.codeCalls.length), callback: ask.form.get('StatusCallback') };
        this.codeCalls.push(made);
        return ok({ account_sid: ask.account, call_sid: made.call, friendly_name: ask.form.get('FriendlyName') ?? number, phone_number: number, validation_code: made.code });
      },
      'DELETE api /2010-04-01/Accounts/{AccountSid}/OutgoingCallerIds/{Sid}.json': (ask) => {
        const found = this.callerIds.get(ask.at[1] ?? '');
        if (found?.account !== ask.account) return notFound(ask);
        this.callerIds.delete(found.sid);
        return { status: 204 };
      },
    });
  }

  private portJson(p: TwilioPort) {
    return {
      port_in_request_sid: p.sid, url: `https://numbers.twilio.com/v1/Porting/PortIn/${p.sid}`, account_sid: p.account, bundle_sid: null, port_in_request_status: p.status, support_ticket_id: 123456, order_cancellation_reason: null, date_created: new Date(p.made).toISOString(),
      notification_emails: p.asked['notification_emails'] ?? null, target_port_in_date: p.asked['target_port_in_date'] ?? null, losing_carrier_information: p.asked['losing_carrier_information'], documents: p.asked['documents'],
      phone_numbers: p.numbers.map((n) => ({ phone_number: n.number, port_in_phone_number_sid: n.sid, port_in_phone_number_status: n.status, portable: n.moving !== true, not_portability_reason: n.moving === true ? 'ALREADY_IN_THE_TARGET_ACCOUNT' : null, not_portability_reason_code: n.moving === true ? 22131 : null, rejection_reason: n.reason, rejection_reason_code: n.code })),
    };
  }

  portOf(number: string): TwilioPort {
    const found = [...this.ports.values()].reverse().find((p) => p.numbers.some((n) => n.number === number));
    if (!found) throw new Error(`the test Twilio has no port of ${number}`);
    return found;
  }

  complete(port: TwilioPort): void {
    for (const n of port.numbers.filter((one) => one.status !== 'Canceled')) {
      n.status = 'Completed';
      this.hold(n.number, port.account);
    }
    port.status = 'Completed';
  }

  rejectPort(port: TwilioPort, reason: string, code: number): void {
    port.status = 'Action Required';
    for (const n of port.numbers.slice(0, 1)) Object.assign(n, { status: 'Port Rejected', reason, code });
  }

  async notifyPort(port: TwilioPort): Promise<{ status: number }> {
    if (this.portWebhook === null) throw new Error('no porting webhook is set');
    return this.postJson(this.portWebhook, { port_in_request_sid: port.sid, port_in_phone_number_sid: null, last_date_updated: '2026-12-23 00:00:00.000', phone_number: null, status: port.status.toLowerCase().replaceAll(' ', '_'), portable: null, not_portable_reason_code: null, not_portable_reason: null, rejection_reason: null, rejection_reason_code: null }, port.asker);
  }

  async verified(number: string, typed: boolean): Promise<Posted | null> {
    const asked = [...this.codeCalls].reverse().find((v) => v.number === number);
    if (!asked) throw new Error(`no verification call to ${number}`);
    const made = { sid: sid('PN'), account: asked.account, number };
    if (typed) this.callerIds.set(made.sid, made);
    if (asked.callback === null) return null;
    return this.post(asked.callback, { AccountSid: asked.account, CallSid: asked.call, To: number, VerificationStatus: typed ? 'success' : 'failed', ...(typed ? { OutgoingCallerIdSid: made.sid } : {}) }, asked.account);
  }
}
