// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes } from 'node:crypto';
import { TwilioCore, notFound, ok, refuse, rfc2822, sid, type Posted, type TwilioAccount, type TwilioAsk, type TwilioReply } from './fake.ts';

export interface TwilioNumber {
  readonly sid: string;
  readonly number: string;
  account: string;
  type: 'local' | 'mobile' | 'toll free' | 'national';
  fields: Record<string, string>;
  emergencyStatus: string;
  readonly boughtAt: number;
}

export interface TwilioMessage {
  readonly sid: string;
  readonly account: string;
  readonly from: string | null;
  readonly to: string;
  readonly body: string;
  readonly media: string[];
  readonly service: string | null;
  readonly direction: 'inbound' | 'outbound-api';
  readonly made: number;
  readonly callback: string | null;
  status: string;
  sentAs: string | null;
  errorCode: number | null;
}

export interface Offer {
  number: string;
  country: string;
  type: 'Local' | 'Mobile' | 'TollFree';
  region?: string;
  locality?: string;
  sms?: boolean;
  mms?: boolean;
  voice?: boolean;
}

export const dayOf = (at: number): string => new Date(at).toISOString().slice(0, 10);
const E164 = /^\+[1-9][0-9]{6,14}$/;
const COUNTRIES: Record<string, string> = { '+1': 'US', '+44': 'GB', '+33': 'FR', '+49': 'DE', '+34': 'ES', '+61': 'AU', '+995': 'GE' };
export const countryOf = (number: string): string | null => Object.entries(COUNTRIES).find(([code]) => number.startsWith(code))?.[1] ?? null;
const snake = (name: string): string => name.replace(/[A-Z]/g, (letter, at: number) => `${at === 0 ? '' : '_'}${letter.toLowerCase()}`);

export class TwilioNumbers extends TwilioCore {
  readonly numbers = new Map<string, TwilioNumber>();
  readonly offers: Offer[] = [];
  readonly addresses = new Map<string, Record<string, string>>();
  readonly messages: TwilioMessage[] = [];
  readonly media = new Map<string, { type: string; bytes: Buffer }>();
  readonly lines = new Map<string, { type: string | null; carrier: string | null; valid?: boolean }>();
  readonly callerIds = new Map<string, { sid: string; account: string; number: string }>();
  readonly countries = new Map<string, Set<string>>([[this.parent, new Set(['US', 'CA', 'GB'])]]);
  readonly inherits = new Set<string>();
  readonly billed = new Map<string, string>();
  protected serviceSender: (service: string, to: string) => string | null = () => null;

  constructor() {
    super();
    const account = (a: TwilioAccount) => ({ sid: a.sid, owner_account_sid: a.parent ?? a.sid, auth_token: a.token, friendly_name: a.name, status: a.status, type: 'Full', date_created: rfc2822(a.made), date_updated: rfc2822(a.made), uri: `/2010-04-01/Accounts/${a.sid}.json` });
    const file = (ask: TwilioAsk): TwilioReply => {
      const kept = this.media.get(ask.path);
      return kept ? { status: 200, body: kept.bytes, headers: { 'content-type': kept.type } } : notFound(ask);
    };
    this.serve({
      'GET api /2010-04-01/Accounts/{AccountSid}/Messages/{MessageSid}/Media/{Sid}': file,
      'GET api /2010-04-01/Accounts/{AccountSid}/Recordings/{Sid}.mp3': file,
      'DELETE api /2010-04-01/Accounts/{AccountSid}/Recordings/{Sid}.json': (ask) => (this.media.delete(ask.path.replace('.json', '.mp3')) ? { status: 204 } : notFound(ask)),
      'GET api /2010-04-01/Accounts.json': (ask) => {
        const [name, status] = [ask.query.get('FriendlyName'), ask.query.get('Status')];
        const mine = [...this.accounts.values()].filter((a) => a.sid === ask.signedInAs || a.parent === ask.signedInAs);
        return this.listed(ask, 'accounts', mine.filter((a) => (name === null || a.name === name) && (status === null || a.status === status)).reverse().map(account));
      },
      'POST api /2010-04-01/Accounts.json': (ask) => {
        if (this.accountOf(ask.signedInAs).parent !== null) return refuse(20003, 'A subaccount cannot create accounts', 401);
        const made: TwilioAccount = { sid: sid('AC'), token: randomBytes(16).toString('hex'), parent: ask.signedInAs, name: ask.form.get('FriendlyName') ?? '', status: 'active', keys: new Map(), made: this.now() };
        this.accounts.set(made.sid, made);
        this.countries.set(made.sid, new Set(['US', 'CA']));
        return ok(account(made), 201);
      },
      'GET api /2010-04-01/Accounts/{Sid}.json': (ask) => {
        const found = this.accounts.get(ask.at[0] ?? '');
        return found && (found.sid === ask.signedInAs || found.parent === ask.signedInAs) ? ok(account(found)) : notFound(ask);
      },
      'POST api /2010-04-01/Accounts/{AccountSid}/Keys.json': (ask) => {
        const key = { sid: sid('SK'), secret: randomBytes(16).toString('hex') };
        this.accountOf(ask.account).keys.set(key.sid, key.secret);
        return ok({ ...key, friendly_name: ask.form.get('FriendlyName'), date_created: rfc2822(this.now()), date_updated: rfc2822(this.now()) }, 201);
      },
      'POST api /2010-04-01/Accounts/{AccountSid}/Addresses.json': (ask) => this.addAddress(ask),
      ...Object.fromEntries((['Local', 'Mobile', 'TollFree'] as const).map((type) => [
        `GET api /2010-04-01/Accounts/{AccountSid}/AvailablePhoneNumbers/{CountryCode}/${type}.json`, (ask: TwilioAsk) => this.available(ask, type),
      ])),
      'GET api /2010-04-01/Accounts/{AccountSid}/IncomingPhoneNumbers.json': (ask) => {
        const wanted = ask.query.get('PhoneNumber');
        return this.listed(ask, 'incoming_phone_numbers', [...this.numbers.values()].filter((n) => n.account === ask.account && (wanted === null || n.number.includes(wanted))).map((n) => this.numberJson(n)));
      },
      'POST api /2010-04-01/Accounts/{AccountSid}/IncomingPhoneNumbers.json': (ask) => this.sell(ask),
      'GET api /2010-04-01/Accounts/{AccountSid}/IncomingPhoneNumbers/{Sid}.json': (ask) => {
        const number = this.numberAt(ask);
        return number ? ok(this.numberJson(number)) : notFound(ask);
      },
      'POST api /2010-04-01/Accounts/{AccountSid}/IncomingPhoneNumbers/{Sid}.json': (ask) => this.changeNumber(ask),
      'DELETE api /2010-04-01/Accounts/{AccountSid}/IncomingPhoneNumbers/{Sid}.json': (ask) => {
        const number = this.numberAt(ask);
        if (!number) return notFound(ask);
        this.numbers.delete(number.sid);
        return { status: 204 };
      },
      'GET lookups /v2/PhoneNumbers/{PhoneNumber}': (ask) => {
        const number = ask.at[0] ?? '';
        const line = this.lines.get(number) ?? { type: 'mobile', carrier: 'T-Mobile USA, Inc.' };
        const valid = (line.valid ?? true) && E164.test(number);
        const wants = (ask.query.get('Fields') ?? '').split(',').includes('line_type_intelligence');
        return ok({
          phone_number: number, valid, validation_errors: valid ? [] : ['INVALID_LENGTH'], country_code: valid ? countryOf(number) : null, calling_country_code: '1', national_format: number, caller_name: null, sim_swap: null, call_forwarding: null,
          line_type_intelligence: wants && valid ? { type: line.type, carrier_name: line.carrier, mobile_country_code: '310', mobile_network_code: '260', error_code: null } : null, url: `https://lookups.twilio.com${ask.path}`,
        });
      },
      'GET api /2010-04-01/Accounts/{AccountSid}/Messages.json': (ask) => {
        const [from, to, day] = [ask.query.get('From'), ask.query.get('To'), ask.query.get('DateSent')];
        const found = this.messages.filter((m) => m.account === ask.account && (from === null || (m.from ?? m.sentAs) === from) && (to === null || m.to === to) && (day === null || dayOf(m.made) === day));
        return this.listed(ask, 'messages', found.sort((a, b) => b.made - a.made).map((m) => this.messageJson(m)));
      },
      'POST api /2010-04-01/Accounts/{AccountSid}/Messages.json': (ask) => this.takeMessage(ask),
      'POST voice /v1/Settings': (ask) => {
        if (ask.form.get('DialingPermissionsInheritance') === 'true') this.inherits.add(ask.account);
        else this.inherits.delete(ask.account);
        return ok({ dialing_permissions_inheritance: this.inherits.has(ask.account), url: 'https://voice.twilio.com/v1/Settings' }, 202);
      },
      'GET voice /v1/DialingPermissions/Countries': (ask) => this.paged(ask, 'content', [...new Set(Object.values(COUNTRIES)), 'CA'].sort().map((iso) => this.countryJson(ask.account, iso))),
      'GET voice /v1/DialingPermissions/Countries/{IsoCode}': (ask) => ok(this.countryJson(ask.account, ask.at[0] ?? '')),
      'POST voice /v1/DialingPermissions/BulkCountryUpdates': (ask) => {
        const updates = JSON.parse(ask.form.get('UpdateRequest') ?? '[]') as { iso_code: string; low_risk_numbers_enabled: string }[];
        if (this.inherits.has(ask.account)) return refuse(21420, 'The account inherits its dialing permissions from its parent');
        const own = this.countries.get(ask.account) ?? new Set();
        for (const u of updates) {
          if (u.low_risk_numbers_enabled === 'true') own.add(u.iso_code);
          else own.delete(u.iso_code);
        }
        this.countries.set(ask.account, own);
        return ok({ update_count: updates.length, update_request: ask.form.get('UpdateRequest') }, 201);
      },
    });
  }

  mayCall(account: string, country: string): boolean {
    const parent = this.accountOf(account).parent;
    return (this.countries.get(this.inherits.has(account) && parent !== null ? parent : account) ?? new Set()).has(country);
  }

  private countryJson(account: string, iso: string) {
    return { iso_code: iso, name: iso, continent: '', country_codes: [], low_risk_numbers_enabled: this.mayCall(account, iso), high_risk_special_numbers_enabled: false, high_risk_tollfraud_numbers_enabled: false, url: `https://voice.twilio.com/v1/DialingPermissions/Countries/${iso}`, links: {} };
  }

  offer(...offers: Offer[]): void {
    this.offers.push(...offers);
  }

  private available(ask: TwilioAsk, type: Offer['type']): TwilioReply {
    const [, country = ''] = ask.at;
    const mine = this.offers.filter((o) => o.country === country && o.type === type);
    if (!this.offers.some((o) => o.country === country && o.type === type) && country !== 'US') return notFound(ask);
    const area = ask.query.get('AreaCode');
    const contains = ask.query.get('Contains');
    const like = contains === null ? null : new RegExp(contains.replace(/\+/g, '').replace(/\*/g, '[0-9]').replace(/[^0-9[\]-]/g, ''));
    const held = new Set([...this.numbers.values()].map((n) => n.number));
    const wants = (name: string, has: boolean | undefined) => ask.query.get(name) !== 'true' || has !== false;
    const found = mine.filter((o) => !held.has(o.number) && (area === null || o.number.startsWith(`+1${area}`)) && (like === null || like.test(o.number)) && wants('SmsEnabled', o.sms) && wants('MmsEnabled', o.mms) && wants('VoiceEnabled', o.voice)
      && (ask.query.get('InLocality') === null || o.locality === ask.query.get('InLocality')));
    return ok({
      uri: ask.path,
      available_phone_numbers: found.slice(0, Number(ask.query.get('PageSize') ?? 30)).map((o) => ({
        friendly_name: o.number, phone_number: o.number, lata: null, locality: o.locality ?? null, rate_center: null, latitude: null, longitude: null, region: o.region ?? null, postal_code: null, iso_country: o.country, address_requirements: 'none', beta: false,
        capabilities: { voice: o.voice ?? true, SMS: o.sms ?? true, MMS: o.mms ?? true, fax: false },
      })),
    });
  }

  private numberAt(ask: TwilioAsk): TwilioNumber | undefined {
    const found = this.numbers.get(ask.at[1] ?? '');
    return found?.account === ask.account ? found : undefined;
  }

  private numberJson(n: TwilioNumber) {
    const names = ['SmsUrl', 'SmsMethod', 'SmsFallbackUrl', 'SmsFallbackMethod', 'SmsApplicationSid', 'VoiceUrl', 'VoiceMethod', 'VoiceFallbackUrl', 'VoiceFallbackMethod', 'VoiceApplicationSid', 'StatusCallback', 'StatusCallbackMethod', 'TrunkSid', 'AddressSid', 'BundleSid', 'EmergencyAddressSid', 'IdentitySid'];
    return {
      sid: n.sid, account_sid: n.account, phone_number: n.number, friendly_name: n.fields['FriendlyName'] ?? n.number, address_requirements: 'none', api_version: '2010-04-01', beta: false, capabilities: { voice: true, sms: true, mms: true, fax: false }, origin: 'twilio', status: 'in-use', type: n.type,
      date_created: rfc2822(n.boughtAt), date_updated: rfc2822(n.boughtAt), voice_caller_id_lookup: false, voice_receive_mode: 'voice', emergency_status: 'Active', emergency_address_status: n.emergencyStatus, uri: `/2010-04-01/Accounts/${n.account}/IncomingPhoneNumbers/${n.sid}.json`,
      ...Object.fromEntries(names.map((name) => [snake(name), n.fields[name] || null])),
    };
  }

  hold(number: string, account: string, fields: Record<string, string> = {}, type: TwilioNumber['type'] = 'local'): TwilioNumber {
    const made: TwilioNumber = { sid: sid('PN'), number, account, type, fields, emergencyStatus: 'unregistered', boughtAt: this.now() };
    this.numbers.set(made.sid, made);
    return made;
  }

  private sell(ask: TwilioAsk): TwilioReply {
    const number = ask.form.get('PhoneNumber') ?? '';
    if (!E164.test(number)) return refuse(21421, `PhoneNumber ${number} is invalid`);
    const offer = this.offers.find((o) => o.number === number);
    if ([...this.numbers.values()].some((n) => n.number === number) || !offer) return refuse(21422, `${number} is not available`);
    const made = this.hold(number, ask.account, Object.fromEntries(ask.form), offer.type === 'TollFree' ? 'toll free' : offer.type === 'Mobile' ? 'mobile' : 'local');
    return ok(this.numberJson(made), 201);
  }

  private changeNumber(ask: TwilioAsk): TwilioReply {
    const number = this.numberAt(ask);
    if (!number) return notFound(ask);
    const fields = Object.fromEntries(ask.form);
    const moved = fields['AccountSid'];
    if (moved !== undefined) {
      if (this.accounts.get(moved)?.parent !== this.accountOf(ask.signedInAs).sid && moved !== ask.signedInAs) return refuse(20404, `The requested resource /2010-04-01/Accounts/${moved} was not found`, 404);
      number.account = moved;
    }
    const emergency = fields['EmergencyAddressSid'];
    if (emergency !== undefined) {
      const changing = ['pending-registration', 'pending-unregistration'].includes(number.emergencyStatus);
      if (emergency !== '' && (changing || (number.fields['EmergencyAddressSid'] ?? '') !== '')) return { status: 400, body: { message: 'Take the emergency address off and wait until emergency_address_status is unregistered', status: 400 } };
      if (emergency !== '' && !this.addresses.has(emergency)) return refuse(21628, `Address ${emergency} was not found`);
      number.emergencyStatus = emergency === '' ? (number.fields['EmergencyAddressSid'] ? 'pending-unregistration' : 'unregistered') : 'pending-registration';
    }
    number.fields = { ...number.fields, ...fields };
    return ok(this.numberJson(number));
  }

  emergency(number: string, status: 'registered' | 'registration-failure' | 'unregistered'): void {
    const found = [...this.numbers.values()].find((n) => n.number === number);
    if (!found) throw new Error(`the test Twilio holds no ${number}`);
    found.emergencyStatus = status;
  }

  private addAddress(ask: TwilioAsk): TwilioReply {
    for (const name of ['CustomerName', 'Street', 'City', 'Region', 'PostalCode', 'IsoCountry']) if ((ask.form.get(name) ?? '').trim() === '') return refuse(21631, `${name} is required`);
    const made = sid('AD');
    const fields = Object.fromEntries(ask.form);
    this.addresses.set(made, { ...fields, account: ask.account });
    return ok({
      sid: made, account_sid: ask.account, customer_name: fields['CustomerName'], street: fields['Street'], street_secondary: fields['StreetSecondary'] ?? null, city: fields['City'], region: fields['Region'], postal_code: fields['PostalCode'], iso_country: fields['IsoCountry'],
      emergency_enabled: fields['EmergencyEnabled'] === 'true', validated: true, verified: false, friendly_name: null, date_created: rfc2822(this.now()), date_updated: rfc2822(this.now()), uri: `${ask.path.replace('.json', '')}/${made}.json`,
    }, 201);
  }

  private messageJson(m: TwilioMessage) {
    return {
      sid: m.sid, account_sid: m.account, api_version: '2010-04-01', body: m.body, date_created: rfc2822(m.made), date_updated: rfc2822(m.made), date_sent: m.status === 'queued' || m.status === 'accepted' ? null : rfc2822(m.made), direction: m.direction, error_code: m.errorCode, error_message: null,
      from: m.sentAs ?? m.from, messaging_service_sid: m.service, num_media: String(m.media.length), num_segments: m.service === null ? '1' : '0', price: this.billed.get(m.sid) ?? null, price_unit: 'USD', status: m.status, to: m.to, uri: `/2010-04-01/Accounts/${m.account}/Messages/${m.sid}.json`, subresource_uris: { media: `/2010-04-01/Accounts/${m.account}/Messages/${m.sid}/Media.json` },
    };
  }

  private takeMessage(ask: TwilioAsk): TwilioReply {
    const { form } = ask;
    const [to, from, service, body] = [form.get('To') ?? '', form.get('From'), form.get('MessagingServiceSid'), form.get('Body') ?? ''];
    const media = form.getAll('MediaUrl');
    if (!E164.test(to)) return refuse(21211, `The 'To' number ${to} is not a valid phone number.`);
    if (from === null && service === null) return refuse(21603, "A 'From' phone number is required.");
    if (body === '' && media.length === 0) return refuse(21602, 'Message body is required.');
    if ([...body].length > 1600) return refuse(21617, 'The concatenated message body exceeds the 1600 character limit.');
    if (media.length > 10) return refuse(21623, 'Number of media files exceeds allowed limit.');
    if (service === null && ![...this.numbers.values()].some((n) => n.number === from && n.account === ask.account)) return refuse(21606, `The 'From' phone number provided (${from}) is not a valid message-capable Twilio phone number for this destination.`);
    if (service !== null && this.serviceSender(service, to) === null) return refuse(21701, 'The Messaging Service does not exist.', 404);
    const made: TwilioMessage = { sid: sid(media.length > 0 ? 'MM' : 'SM'), account: ask.account, from, to, body, media, service, direction: 'outbound-api', made: this.now(), callback: form.get('StatusCallback'), status: service === null ? 'queued' : 'accepted', sentAs: from ?? null, errorCode: null };
    this.messages.push(made);
    return ok(this.messageJson(made), 201);
  }

  sent(where: { to?: string; body?: string | RegExp } = {}): TwilioMessage[] {
    return this.messages.filter((m) => m.direction === 'outbound-api' && (where.to === undefined || m.to === where.to) && (where.body === undefined || (typeof where.body === 'string' ? m.body === where.body : where.body.test(m.body))));
  }

  async report(message: TwilioMessage, status: 'sent' | 'delivered' | 'undelivered' | 'failed', errorCode?: number): Promise<Posted | null> {
    message.status = status;
    message.errorCode = errorCode ?? null;
    if (message.callback === null) return null;
    return this.post(message.callback, {
      AccountSid: message.account, ApiVersion: '2010-04-01', From: message.sentAs ?? message.from ?? '', MessageSid: message.sid, MessageStatus: status, SmsSid: message.sid, SmsStatus: status, To: message.to, ...(message.service === null ? {} : { MessagingServiceSid: message.service }),
      ...(status === 'sent' || status === 'delivered' ? { RawDlrDoneDate: '2612232301' } : {}), ...(errorCode === undefined ? {} : { ErrorCode: String(errorCode) }),
    }, message.account);
  }

  numberHeld(number: string): TwilioNumber {
    const found = [...this.numbers.values()].find((n) => n.number === number);
    if (!found) throw new Error(`the test Twilio holds no ${number}`);
    return found;
  }

  async text(from: string, to: string, body: string, more: { media?: { type: string; bytes: Buffer }[]; params?: Record<string, string>; token?: string } = {}): Promise<Posted & { sid: string }> {
    const number = this.numberHeld(to);
    const message = sid(more.media?.length ? 'MM' : 'SM');
    const media = (more.media ?? []).flatMap((file, i) => {
      const at = `/2010-04-01/Accounts/${number.account}/Messages/${message}/Media/${sid('ME')}`;
      this.media.set(at, file);
      return [[`MediaUrl${i}`, `https://api.twilio.com${at}`], [`MediaContentType${i}`, file.type]];
    });
    this.messages.push({ sid: message, account: number.account, from, to, body, media: media.map(([, value]) => value ?? ''), service: null, direction: 'inbound', made: this.now(), callback: null, status: 'received', sentAs: from, errorCode: null });
    const url = number.fields['SmsUrl'];
    if (!url) throw new Error(`${to} has no SmsUrl`);
    const posted = await this.post(url, {
      ToCountry: countryOf(to) ?? '', ToState: 'DC', SmsMessageSid: message, NumMedia: String(more.media?.length ?? 0), ToCity: '', FromZip: '', SmsSid: message, FromState: 'DC', SmsStatus: 'received', FromCity: 'WASHINGTON', Body: body, FromCountry: countryOf(from) ?? '', To: to, ToZip: '', NumSegments: '1', MessageSid: message, AccountSid: number.account, From: from, ApiVersion: '2010-04-01',
      ...Object.fromEntries(media as [string, string][]), ...more.params,
    }, number.account, more.token === undefined ? {} : { token: more.token });
    return { ...posted, sid: message };
  }
}
