// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac } from 'node:crypto';
import type { Harness } from './boot.ts';
import type { GeneratedClientModule } from './client.ts';
import { restDriver, type Driver } from './drivers.ts';

export const HISTORY_DAYS = 90;

const MINUTE = 60_000;
const DAY = 24 * 60 * MINUTE;
const WINDOW_MINUTES = 150;
const SEED = 20_261_116;

const OWNER = 'Owner of Harbor';
const ADMIN = 'Acme Admin';
const SUB = 'Acme';
const NUMBER = '+12025550177';
const NUMBER_NAME = 'Acme office line';
const DOMAIN = 'acme.example';
const SENDER = `hello@${DOMAIN}`;
const ADDRESS = { lines: ['1 Main Street'], city: 'Washington', region: 'DC', postalCode: '20001', country: 'US' };
const FAKE_SECRET = 'whsec_fake_provider_for_tests_only';
const USD = (units: number) => ({ amountMicros: Math.round(units * 100) * 10_000, currency: 'USD' });

export function historyClock(days = HISTORY_DAYS): () => number {
  const behind = days * DAY;
  return () => Date.now() - behind;
}

export interface HistorySummary {
  days: number;
  from: string;
  to: string;
  seconds: number;
  timeZone: string;
  made: Record<string, number>;
  clockMoves: number;
  refused: { what: string; times: number; reason: string }[];
  notes: string[];
}

type Random = () => number;

function generator(seed: number): Random {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4_294_967_296;
  };
}

function pick<T>(random: Random, list: readonly T[]): T {
  const found = list[Math.floor(random() * list.length)];
  if (found === undefined) throw new Error('pick from an empty list');
  return found;
}

function weighted<T>(random: Random, list: readonly (readonly [T, number])[]): T {
  const total = list.reduce((sum, [, w]) => sum + w, 0);
  let roll = random() * total;
  for (const [value, w] of list) {
    roll -= w;
    if (roll < 0) return value;
  }
  const last = list.at(-1);
  if (!last) throw new Error('weighted pick from an empty list');
  return last[0];
}

function poisson(random: Random, mean: number): number {
  const limit = Math.exp(-mean);
  let k = 0;
  let p = random();
  while (p > limit) {
    k++;
    p *= random();
  }
  return k;
}

function between(random: Random, low: number, high: number): number {
  return low + random() * (high - low);
}

function parts(zone: string, at: number): Record<string, number> {
  const out: Record<string, number> = {};
  const format = new Intl.DateTimeFormat('en-US', { timeZone: zone, hourCycle: 'h23', year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit' });
  for (const p of format.formatToParts(new Date(at))) if (p.type !== 'literal') out[p.type] = Number(p.value);
  return out;
}

function offsetAt(zone: string, at: number): number {
  const p = parts(zone, at);
  const local = Date.UTC(p['year'] ?? 1970, (p['month'] ?? 1) - 1, p['day'] ?? 1, p['hour'] ?? 0, p['minute'] ?? 0, p['second'] ?? 0);
  return local - Math.floor(at / 1000) * 1000;
}

function instant(date: string, minuteOfDay: number, zone: string): number {
  const [y, m, d] = date.split('-').map(Number);
  const naive = Date.UTC(y ?? 1970, (m ?? 1) - 1, d ?? 1, 0, minuteOfDay);
  const first = naive - offsetAt(zone, naive);
  return naive - offsetAt(zone, first);
}

function localDate(at: number, zone: string): string {
  const p = parts(zone, at);
  return `${p['year']}-${String(p['month']).padStart(2, '0')}-${String(p['day']).padStart(2, '0')}`;
}

function minuteOfDay(at: number, zone: string): number {
  const p = parts(zone, at);
  return (p['hour'] ?? 0) * 60 + (p['minute'] ?? 0);
}

function addDays(date: string, days: number): string {
  return new Date(Date.parse(`${date}T12:00:00Z`) + days * DAY).toISOString().slice(0, 10);
}

function weekday(date: string): number {
  return new Date(`${date}T12:00:00Z`).getUTCDay();
}

const FIRST = [
  'Maya', 'Daniel', 'Grace', 'Marcus', 'Olivia', 'Ethan', 'Priya', 'Jamal', 'Sophie', 'Lucas', 'Hannah', 'Omar', 'Chloe', 'Isaac', 'Natalie', 'Andre',
  'Emily', 'Victor', 'Rachel', 'Samuel', 'Leah', 'Gabriel', 'Fatima', 'Henry', 'Claire', 'Diego', 'Nina', 'Thomas', 'Aisha', 'Owen', 'Julia', 'Kofi',
  'Megan', 'Rafael', 'Laura', 'Benjamin', 'Zara', 'Patrick', 'Elena', 'Jonah', 'Tessa', 'Malik', 'Ruth', 'Adrian', 'Ingrid', 'Carlos', 'Mei', 'Simon',
  'Amara', 'Nathan', 'Lucia', 'Peter', 'Yasmin', 'Caleb', 'Rosa', 'Felix', 'Hana', 'Elliot', 'Joy', 'Martin', 'Anya', 'Ross', 'Keisha', 'Paul',
];
const LAST = [
  'Collins', 'Okafor', 'Bennett', 'Reyes', 'Nakamura', 'Fischer', 'Patel', 'Hughes', 'Moreau', 'Silva', 'Brennan', 'Haddad', 'Lindqvist', 'Mensah', 'Russo', 'Carter',
  'Novak', 'Delgado', 'Whitaker', 'Ito', 'Adeyemi', 'Sullivan', 'Kowalski', 'Ferreira', 'Grant', 'Osei', 'Larsen', 'Mitchell', 'Romero', 'Abbott', 'Chen', 'Duarte',
  'Holloway', 'Kaur', 'Morgan', 'Petrov', 'Quinn', 'Rahman', 'Schneider', 'Tanaka', 'Vasquez', 'Walsh', 'Young', 'Zimmerman', 'Barnes', 'Castillo', 'Doyle', 'Ekwueme',
  'Foster', 'Gallagher', 'Ibrahim', 'Jensen', 'Kim', 'Lowe', 'Murphy', 'Nguyen', 'Ortega', 'Parker', 'Rossi', 'Stewart', 'Turner', 'Vance', 'Webb', 'Yilmaz',
];
const CITIES = ['Arlington', 'Alexandria', 'Bethesda', 'Silver Spring', 'Rockville', 'Fairfax', 'Falls Church', 'Takoma Park'];
const AREAS = ['703', '571', '301', '240', '410', '443'];
const MAIL_DOMAINS = ['example.com', 'example.net', 'example.org'];
const SOURCES: readonly (readonly [string, number])[] = [
  ['Web form', 30],
  ['Facebook ad', 24],
  ['Google ad', 20],
  ['Referral', 16],
  ['Walk-in', 10],
];
const SERVICES: readonly { name: string; low: number; high: number; weight: number; quick: boolean }[] = [
  { name: 'kitchen remodel', low: 18_000, high: 42_000, weight: 8, quick: false },
  { name: 'bathroom remodel', low: 9_000, high: 24_000, weight: 11, quick: false },
  { name: 'deck build', low: 6_000, high: 15_000, weight: 7, quick: false },
  { name: 'basement finishing', low: 15_000, high: 35_000, weight: 5, quick: false },
  { name: 'window replacement', low: 4_000, high: 12_000, weight: 7, quick: false },
  { name: 'flooring install', low: 3_000, high: 9_000, weight: 9, quick: false },
  { name: 'interior painting', low: 900, high: 4_500, weight: 14, quick: true },
  { name: 'roof repair', low: 600, high: 3_800, weight: 12, quick: true },
  { name: 'drywall repair', low: 250, high: 1_400, weight: 12, quick: true },
  { name: 'fixture replacement', low: 180, high: 950, weight: 12, quick: true },
];
const STAGES = ['New inquiry', 'Estimate scheduled', 'Proposal sent', 'Negotiation'];
const LOST_REASONS = ['Went with another contractor', 'Over budget', 'Postponed the project', 'No response'];
const TAGS = ['homeowner', 'repeat customer', 'landlord', 'financing'];

const TEXTS_IN = [
  'Hi, is anyone free to look at a leaking shower this week?',
  "Can you send the estimate again? I can't find the email.",
  'Running about 10 minutes late, sorry!',
  'What time does the crew get here tomorrow?',
  'Do you also do deck staining?',
  'Thanks for coming out yesterday. When can we expect the quote?',
  'Is Saturday morning possible for the visit?',
  'We picked the grey tile. Does that change the price?',
  'Quick question about the deposit, can I pay by check?',
  'The paint color looks great, thank you!',
  'Can we move our appointment to next week?',
  'My neighbor recommended you. Do you do basements?',
  'Got the invoice, paying today.',
  'Is there parking info the crew needs?',
];
const TEXTS_OUT = [
  'Thanks for reaching out! We can come by Thursday afternoon. Does 2pm work?',
  'Just sent it again. Let us know if it does not arrive.',
  'No problem at all, see you soon.',
  'The crew should be there around 8:30.',
  'We do! Happy to add it to the quote.',
  'You will have it by end of day tomorrow.',
  'Saturday at 10 works. You are booked in.',
  'It is about the same, we will update the quote.',
  'A check is fine, thank you.',
  'So glad you like it!',
  'Done, we moved you to next Tuesday at the same time.',
  'Yes we do. Want us to come take a look?',
];
const EMAILS_OUT: readonly (readonly [string, string])[] = [
  ['Your estimate from Acme Home Services', 'Thanks again for having us out. Your estimate is attached below, with the scope and timeline we talked about. Reply here with any questions.'],
  ['Following up on your visit', 'It was great meeting you. Do you have any questions about the plan or the materials we discussed?'],
  ['Design options for your project', 'Here are three layouts our designer put together, from the simplest to the most ambitious. Which direction feels right?'],
  ['Scheduling your start date', 'We have openings in the next three weeks. Let us know which week works best and we will lock it in.'],
  ['Thank you for choosing Acme', 'The job is wrapped up. Thank you for trusting us with your home. If anything needs a touch-up, just reply here.'],
];
const EMAILS_IN = [
  'Thanks, this looks good. A couple of questions about the timeline before we sign.',
  'We would like to go ahead. What are the next steps?',
  'Could we push the start by a week? Our trip moved.',
  'Love the second option. Can you price it out?',
  'All looks great, thanks for the quick turnaround.',
  'Can you include the hallway in the painting quote too?',
];
const REVIEWS: Record<number, string[]> = {
  5: [
    'Fantastic crew. Finished on time and left the place spotless.',
    'Our new bathroom is beautiful, and we were kept in the loop the whole way.',
    'Honest pricing and great work. We will use them again.',
    'They turned a dark basement into our favourite room.',
    'Friendly, tidy and fast. Highly recommend.',
  ],
  4: ['Great work overall, a couple of days behind schedule.', 'Very happy with the deck. Cleanup could have been quicker.', 'Good communication and solid work.'],
  3: ['The result is fine, but scheduling took a lot of back and forth.', 'Decent job. A few touch-ups were needed after.'],
  2: ['Took much longer than quoted.'],
  1: ['Missed our second appointment without a call.'],
};

interface Calendar {
  id: string;
  name: string;
  minutes: number;
}

interface Person {
  id: string;
  first: string;
  last: string;
  email: string;
  phone: string;
  owner: string;
}

interface Deal {
  id: string;
  person: Person;
  stage: number;
  value: number;
  service: string;
  quick: boolean;
  owner: string;
  open: boolean;
  restUntil: number;
}

interface Job {
  at: number;
  seq: number;
  what: string;
  run: () => Promise<void>;
}

class History {
  readonly h: Harness;
  readonly random = generator(SEED);
  readonly made: Record<string, number> = {};
  readonly refusals = new Map<string, { what: string; times: number; reason: string }>();
  moves = 0;
  private readonly drivers = new Map<string, Driver>();
  private readonly queue: Job[] = [];
  private seq = 0;
  zone = 'UTC';
  calendars: Calendar[] = [];
  pipeline: { id: string; stages: { id: string; name: string }[] } | null = null;
  channelAccountId: string | null = null;
  canEmail = false;
  canInvoice = false;
  staff: string[] = [];
  people: Person[] = [];
  deals: Deal[] = [];
  payments: { id: string; amount: number }[] = [];
  refunded = false;
  private readonly names = new Set<string>();
  private readonly phones = new Set<string>();

  constructor(h: Harness) {
    this.h = h;
  }

  count(what: string, by = 1): void {
    this.made[what] = (this.made[what] ?? 0) + by;
  }

  driver(who: string, subAccount: string | null = SUB): Driver {
    const key = `${who}\u0000${subAccount ?? ''}`;
    let found = this.drivers.get(key);
    if (!found) {
      const client = this.client;
      if (!client) throw new Error('the history has no generated client yet');
      const session = this.h.as(who, { subAccount });
      const api = this.h.api;
      found = restDriver({
        registry: this.h.registry,
        client,
        fetch: (url, init) => Promise.resolve(api.fetch(new Request(url, init))),
        host: session.host,
        token: () => session.token('rest'),
        subAccountId: session.subAccountId,
      });
      this.drivers.set(key, found);
    }
    return found;
  }

  client: GeneratedClientModule | null = null;

  async call<T = Record<string, unknown>>(who: string, tool: string, input: unknown): Promise<T> {
    const outcome = await this.driver(who).call(tool, input);
    if (!outcome.ok) {
      const fields = outcome.error.fields?.map((f) => `${f.path}: ${f.message}`).join('; ');
      throw new Error(`${tool} refused (${outcome.error.code}): ${outcome.error.message}${fields ? ` [${fields}]` : ''}`);
    }
    return outcome.data as T;
  }

  async accountCall<T = Record<string, unknown>>(tool: string, input: unknown): Promise<T> {
    const outcome = await this.driver(OWNER, null).call(tool, input);
    if (!outcome.ok) throw new Error(`${tool} refused (${outcome.error.code}): ${outcome.error.message}`);
    return outcome.data as T;
  }

  refused(what: string, error: unknown): void {
    let reason = String((error as Error).message ?? error).replaceAll('\n', ' ').slice(0, 300);
    const cause = reason.includes('(internal)') ? this.h.unexpectedErrors.at(-1) : undefined;
    if (cause) reason += ` [${cause.tool}: ${String((cause.error as Error).message ?? cause.error).replaceAll('\n', ' ').slice(0, 300)}]`;
    const key = `${what}\u0000${reason.replace(/[0-9a-f]{8}-[0-9a-f-]{27}/g, '<id>')}`;
    const seen = this.refusals.get(key);
    if (seen) seen.times++;
    else this.refusals.set(key, { what, times: 1, reason });
  }

  at(when: number, what: string, run: () => Promise<void>): void {
    this.queue.push({ at: Math.round(Math.max(when, this.h.clock.now())), seq: this.seq++, what, run });
  }

  async runUntil(until: number): Promise<void> {
    for (;;) {
      this.queue.sort((a, b) => a.at - b.at || a.seq - b.seq);
      const next = this.queue[0];
      if (!next || next.at > until) return;
      const ahead = next.at - this.h.clock.now();
      if (ahead > 0) {
        await this.h.clock.advance(ahead);
        this.moves++;
      }
      const closes = Math.min(next.at + WINDOW_MINUTES * MINUTE, until);
      const due = this.queue.filter((job) => job.at <= closes);
      this.queue.splice(0, this.queue.length, ...this.queue.filter((job) => job.at > closes));
      for (const job of due) {
        try {
          await job.run();
        } catch (error) {
          this.refused(job.what, error);
        }
      }
    }
  }

  businessTime(at: number): number {
    const minute = minuteOfDay(at, this.zone);
    const date = localDate(at, this.zone);
    if (minute < 8 * 60) return instant(date, 8 * 60 + Math.floor(this.random() * 90), this.zone);
    if (minute >= 19 * 60) return instant(addDays(date, 1), 9 * 60 + Math.floor(this.random() * 90), this.zone);
    return at;
  }

  timeIn(date: string): number {
    const hour = weighted(this.random, [
      [8, 4], [9, 9], [10, 11], [11, 10], [12, 7], [13, 9], [14, 10], [15, 9], [16, 8], [17, 5], [18, 3],
    ] as const);
    return instant(date, hour * 60 + Math.floor(this.random() * 60), this.zone);
  }

  async setup(): Promise<void> {
    this.client = this.h.client;
    const zone = await this.call<{ value: unknown }>(ADMIN, 'settings.get', { key: 'general.time-zone' }).catch(() => null);
    if (zone && typeof zone.value === 'string' && zone.value !== '') this.zone = zone.value;
    this.staff = ['Sam', 'Kim', ADMIN].filter((name) => this.h.world.users.some((u) => u.name === name));

    await this.step('Wallet top-up', () => this.topUp());
    await this.step('tags', async () => {
      for (const name of TAGS) await this.call(OWNER, 'tags.create', { name }).catch(() => undefined);
    });
    await this.step('lost reasons', async () => {
      await this.call(OWNER, 'opportunities.lost-reasons.update', { reasons: LOST_REASONS });
    });
    await this.step('pipeline', async () => {
      this.pipeline = await this.call(OWNER, 'pipelines.create', { name: 'Remodeling projects', stages: STAGES.map((name) => ({ name })) });
    });
    await this.step('calendars', async () => {
      const sam = this.h.world.user('Sam').id;
      const kim = this.h.world.user('Kim').id;
      const weekdays = (opens: string, closes: string) => (['mon', 'tue', 'wed', 'thu', 'fri'] as const).map((day) => ({ day, windows: [{ opens, closes }] }));
      const plans = [
        { name: 'Free estimate visit', minutes: 60, assignment: { mode: 'round-robin', userIds: [sam, kim] }, weekly: [...weekdays('09:00', '17:00'), { day: 'sat', windows: [{ opens: '09:00', closes: '13:00' }] }] },
        { name: 'Design consultation', minutes: 45, assignment: { mode: 'one', userIds: [kim] }, weekly: weekdays('10:00', '18:00') },
        { name: 'Phone consultation', minutes: 20, assignment: { mode: 'one', userIds: [sam] }, weekly: weekdays('08:00', '18:00') },
      ];
      for (const plan of plans) {
        const made = await this.call<{ id: string }>(OWNER, 'calendars.create', {
          name: plan.name,
          timeZone: this.zone,
          durationMinutes: plan.minutes,
          assignment: plan.assignment,
          hours: { timeZone: this.zone, weekly: plan.weekly },
        });
        this.calendars.push({ id: made.id, name: plan.name, minutes: plan.minutes });
      }
    });
    await this.step('texting and calling number', async () => {
      const brand = await this.call<{ id: string; status: string }>(ADMIN, 'a2p-brands.create', {
        type: 'standard',
        legalName: 'Acme Home Services LLC',
        taxId: '12-3456780',
        entityType: 'llc',
        address: ADDRESS,
        contact: { name: 'Pat Doe', email: 'pat@acme.example', phone: '+12025550162' },
      });
      if (brand.status !== 'approved') await this.h.fakes.carrier.decide('a2p-brand', 'approved', { subject: 'Acme Home Services LLC' });
      const bought = await this.call<{ id: string; abilities: string[]; emergencyAddress?: { status?: string } | null }>(OWNER, 'phone-numbers.buy', { number: NUMBER, name: NUMBER_NAME, emergencyAddress: ADDRESS });
      if (bought.abilities.includes('voice') && bought.emergencyAddress?.status !== 'approved') {
        await this.call(OWNER, 'phone-numbers.emergency-address.set', { id: bought.id, address: ADDRESS });
      }
      const campaign = await this.call<{ id: string; status: string }>(ADMIN, 'a2p-campaigns.create', { brandId: brand.id, starter: 'appointment-reminders', privacyPolicyUrl: 'https://example.com/privacy', termsUrl: 'https://example.com/terms' });
      if (campaign.status !== 'approved') await this.h.fakes.carrier.decide('a2p-campaign', 'approved');
      await this.call(ADMIN, 'phone-numbers.link-campaign', { id: bought.id, campaignId: campaign.id });
      const accounts = await this.call<{ channelAccounts: { id: string; name: string }[] }>(OWNER, 'channel-accounts.list', {});
      this.channelAccountId = accounts.channelAccounts.find((a) => a.name === NUMBER_NAME)?.id ?? null;
      if (!this.channelAccountId) throw new Error('the number was bought but is not a Channel account');
    });
    await this.step('email sender', async () => {
      let domain = await this.call<{ id: string; canSend: boolean; records: { type: string; host: string; value: string }[] }>(ADMIN, 'email-domains.create', { domain: DOMAIN });
      this.h.fakes.dns.publish(domain.records.map((r) => ({ type: r.type, host: r.host, value: r.value })));
      domain = await this.call(ADMIN, 'email-domains.verify', { id: domain.id });
      if (!domain.canSend) throw new Error(`${DOMAIN} did not verify`);
      await this.call(ADMIN, 'email-senders.create', { address: SENDER, displayName: 'Acme Home Services' });
      this.canEmail = true;
    });
    await this.step('Payment account', async () => {
      const { account } = await this.call<{ account: { id: string } }>(OWNER, 'payments.accounts.connect', { provider: 'fake' });
      const payload = JSON.stringify({ id: `evt_history_${account.id}`, type: 'account.updated', data: { requirements: [], ready: true, lossesCarriedBy: 'provider' } });
      const signature = createHmac('sha256', FAKE_SECRET).update(payload).digest('hex');
      const ready = await this.h.anonymous('Harbor Digital', SUB).driver('rest').call('payments.events.receive', { provider: 'fake', paymentAccountId: account.id, payload, signature });
      if (!ready.ok) throw new Error(`the fake provider's onboarding event was refused: ${ready.error.message}`);
      this.canInvoice = true;
    });
  }

  async topUp(): Promise<void> {
    await this.accountCall('wallet.topups.create', { amount: USD(900) });
    this.count('Wallet top-ups');
  }

  async step(what: string, run: () => Promise<void>): Promise<void> {
    try {
      await run();
      this.count(`setup: ${what}`);
    } catch (error) {
      this.refused(`setup: ${what}`, error);
    }
  }

  planDay(date: string, index: number, days: number): void {
    const day = weekday(date);
    const rhythm = day === 0 ? 0.25 : day === 6 ? 0.45 : day === 1 ? 1.1 : 1;
    const growth = (1 + (0.7 * index) / Math.max(1, days - 1)) * between(this.random, 0.85, 1.15);
    const rate = rhythm * growth;
    for (let n = poisson(this.random, 2.8 * rate); n > 0; n--) this.at(this.timeIn(date), 'contacts.create', () => this.newContact());
    for (let n = poisson(this.random, 0.9 * rate); n > 0; n--) this.at(this.timeIn(date), 'inbound text', () => this.textIn());
    for (let n = poisson(this.random, 0.6 * rate); n > 0; n--) this.at(this.timeIn(date), 'conversations.send email', () => this.emailOut());
    for (let n = poisson(this.random, 0.8 * rate); n > 0; n--) this.at(this.timeIn(date), 'inbound call', () => this.callIn());
    for (let n = poisson(this.random, 0.6 * rate); n > 0; n--) this.at(this.timeIn(date), 'calls.start', () => this.callOut());
    for (let n = poisson(this.random, 0.7 * rate); n > 0; n--) this.at(this.timeIn(date), 'calendars.bookings.create', () => this.consultation());
    if (day !== 0) this.at(this.timeIn(date), 'opportunities', () => this.progress());
  }

  recent(within = 30): Person[] {
    const list = this.people.slice(-within);
    return list.length > 0 ? list : this.people;
  }

  async newContact(): Promise<void> {
    let first = pick(this.random, FIRST);
    let last = pick(this.random, LAST);
    for (let tries = 0; this.names.has(`${first} ${last}`) && tries < 50; tries++) {
      first = pick(this.random, FIRST);
      last = pick(this.random, LAST);
    }
    if (this.names.has(`${first} ${last}`)) return;
    let phone = '';
    for (let tries = 0; (phone === '' || this.phones.has(phone)) && tries < 50; tries++) phone = `+1${pick(this.random, AREAS)}55501${String(Math.floor(this.random() * 100)).padStart(2, '0')}`;
    if (this.phones.has(phone)) return;
    this.names.add(`${first} ${last}`);
    this.phones.add(phone);
    const source = weighted(this.random, SOURCES);
    const owner = weighted(this.random, this.staff.map((name, i) => [name, i === 2 ? 1 : 3] as const));
    const email = `${first}.${last}`.toLowerCase().replace(/[^a-z.]/g, '') + `@${pick(this.random, MAIL_DOMAINS)}`;
    const tags = this.random() < 0.35 ? [pick(this.random, TAGS)] : [];
    const made = await this.call<{ id: string }>(pick(this.random, ['Kim', 'Sam', 'Kim']), 'contacts.create', {
      firstName: first,
      lastName: last,
      email,
      phone,
      city: pick(this.random, CITIES),
      source,
      ownerId: this.h.world.user(owner).id,
      tags,
    });
    const person: Person = { id: made.id, first, last, email, phone, owner };
    this.people.push(person);
    this.count('contacts');
    if (this.random() < 0.6) this.at(this.businessTime(this.h.clock.now() + between(this.random, 20, 600) * MINUTE), 'opportunities.create', () => this.newDeal(person));
    if (this.random() < 0.1) this.at(this.businessTime(this.h.clock.now() + between(this.random, 5, 180) * MINUTE), 'inbound text', () => this.textIn(person));
  }

  async newDeal(person: Person): Promise<void> {
    const pipeline = this.pipeline;
    const stage = pipeline?.stages[0];
    if (!pipeline || !stage) throw new Error('no pipeline');
    const service = weighted(this.random, SERVICES.map((s) => [s, s.weight] as const));
    const value = Math.round(between(this.random, service.low, service.high) / 50) * 50;
    const made = await this.call<{ id: string }>(person.owner, 'opportunities.create', {
      name: `${person.last} ${service.name}`,
      pipelineId: pipeline.id,
      stageId: stage.id,
      value: USD(value),
      contactId: person.id,
      ownerId: this.h.world.user(person.owner).id,
    });
    this.deals.push({ id: made.id, person, stage: 0, value, service: service.name, quick: service.quick, owner: person.owner, open: true, restUntil: this.h.clock.now() + (service.quick ? 0.4 : 1) * DAY });
    this.count('opportunities');
  }

  async progress(): Promise<void> {
    const pipeline = this.pipeline;
    if (!pipeline) return;
    const now = this.h.clock.now();
    for (const deal of this.deals) {
      if (!deal.open || deal.restUntil > now) continue;
      const roll = this.random();
      const closing = deal.quick ? deal.stage >= 1 : deal.stage >= 2;
      const wins = deal.quick ? 0.4 : 0.13;
      const losses = deal.quick ? 0.52 : 0.2;
      try {
        if (closing && roll < wins) {
          await this.call(deal.owner, 'opportunities.status.set', { id: deal.id, status: 'won' });
          deal.open = false;
          this.count('opportunities won');
          await this.won(deal);
        } else if (closing && roll < losses) {
          await this.call(deal.owner, 'opportunities.status.set', { id: deal.id, status: 'lost', lostReason: pick(this.random, LOST_REASONS) });
          deal.open = false;
          this.count('opportunities lost');
        } else if (deal.stage === 0 && roll < 0.04) {
          await this.call(deal.owner, 'opportunities.status.set', { id: deal.id, status: 'lost', lostReason: 'No response' });
          deal.open = false;
          this.count('opportunities lost');
        } else if (deal.stage < STAGES.length - 1 && roll > (deal.quick ? 0.5 : 0.72)) {
          const next = pipeline.stages[deal.stage + 1];
          if (!next) continue;
          await this.call(deal.owner, 'opportunities.move', { id: deal.id, stageId: next.id });
          deal.stage++;
          deal.restUntil = now + (deal.quick ? 0.4 : 1) * DAY;
          this.count('opportunity moves');
          if (deal.stage === 1) await this.book(deal.person, 0, between(this.random, 1, 5));
          if (deal.stage === 2 && this.canEmail) await this.emailOut(deal.person, 0);
        }
      } catch (error) {
        this.refused('opportunities', error);
      }
    }
  }

  async won(deal: Deal): Promise<void> {
    const deposit = deal.value <= 3_500 ? deal.value : Math.round((deal.value * 0.4) / 50) * 50;
    const today = localDate(this.h.clock.now(), this.zone);
    const invoice = await this.call<{ id: string }>(ADMIN, 'payments.invoices.create', {
      contactId: deal.person.id,
      opportunityId: deal.id,
      lines: [{ description: deal.value <= 3_500 ? `${capital(deal.service)}` : `${capital(deal.service)}: deposit`, unitAmount: USD(deposit), quantity: 1 }],
      issuedOn: today,
      dueOn: addDays(today, 14),
    });
    this.count('invoices');
    if (this.canEmail && this.canInvoice) {
      await this.call(ADMIN, 'payments.invoices.send', { ids: [invoice.id], channels: ['email'] }).then(
        () => this.count('invoices sent'),
        (error: unknown) => this.refused('payments.invoices.send', error),
      );
    }
    if (this.random() < 0.9) this.at(this.businessTime(this.h.clock.now() + between(this.random, 0.2, 6) * DAY), 'payments.invoices.record-payment', () => this.pay(invoice.id, deposit));
    if (this.random() < 0.45) this.at(this.businessTime(this.h.clock.now() + between(this.random, 3, 12) * DAY), 'reviews.create', () => this.review(deal.person));
  }

  async pay(invoiceId: string, amount: number): Promise<void> {
    const paid = await this.call<{ payment: { id: string } }>(ADMIN, 'payments.invoices.record-payment', {
      id: invoiceId,
      amount: USD(amount),
      method: weighted(this.random, [['check', 4], ['bank-transfer', 4], ['cash', 1], ['other', 1]] as const),
    });
    this.payments.push({ id: paid.payment.id, amount });
    this.count('invoices paid');
    this.count('payments collected (USD)', amount);
  }

  async refund(): Promise<void> {
    const payment = this.payments.find((p) => p.amount >= 500 && p.amount <= 6_000) ?? this.payments[0];
    if (!payment || this.refunded) return;
    await this.call(ADMIN, 'payments.refunds.create', { paymentId: payment.id, reason: 'The customer called off the job before it started.' });
    this.refunded = true;
    this.count('refunds');
    this.count('refunded (USD)', payment.amount);
  }

  async book(person: Person, calendarIndex: number, daysAhead: number): Promise<void> {
    const calendar = this.calendars[calendarIndex];
    if (!calendar) throw new Error('no calendar');
    const from = localDate(this.h.clock.now() + daysAhead * DAY, this.zone);
    const slots = await this.call<{ slots: { start: string }[] }>(person.owner, 'calendars.slots.list', {
      calendarId: calendar.id,
      from,
      to: addDays(from, 3),
    });
    if (slots.slots.length === 0) throw new Error(`${calendar.name} had no open slot near ${from}`);
    const slot = pick(this.random, slots.slots.slice(0, 12));
    const booking = await this.call<{ id: string; start: string; end: string }>(person.owner, 'calendars.bookings.create', { calendarId: calendar.id, contactId: person.id, start: slot.start });
    this.count('bookings');
    const start = Date.parse(booking.start);
    const end = Date.parse(booking.end);
    const outcome = weighted(this.random, [['showed', 80], ['no-show', 11], ['cancelled', 9]] as const);
    if (outcome === 'cancelled') {
      this.at(this.businessTime(Math.max(this.h.clock.now() + 30 * MINUTE, start - between(this.random, 4, 30) * 60 * MINUTE)), 'calendars.bookings.cancel', async () => {
        await this.call(person.owner, 'calendars.bookings.cancel', { id: booking.id, reason: pick(this.random, ['Something came up at work.', 'We need to reschedule.', 'Going with someone else.']) });
        this.count('bookings cancelled');
      });
      return;
    }
    this.at(end + between(this.random, 10, 120) * MINUTE, 'calendars.bookings.update', async () => {
      await this.call(person.owner, 'calendars.bookings.update', { id: booking.id, status: outcome });
      this.count(outcome === 'showed' ? 'bookings showed' : 'bookings no-show');
      if (outcome === 'showed' && calendarIndex === 1 && this.random() < 0.6) {
        const fee = 150;
        const today = localDate(this.h.clock.now(), this.zone);
        const invoice = await this.call<{ id: string }>(ADMIN, 'payments.invoices.create', { contactId: person.id, lines: [{ description: 'Design consultation', unitAmount: USD(fee), quantity: 1 }], issuedOn: today, dueOn: today });
        this.count('invoices');
        await this.pay(invoice.id, fee);
      }
      if (outcome === 'showed' && this.random() < 0.2) this.at(this.businessTime(this.h.clock.now() + between(this.random, 1, 4) * DAY), 'reviews.create', () => this.review(person));
    });
  }

  async consultation(): Promise<void> {
    if (this.people.length === 0) return;
    const person = pick(this.random, this.recent(40));
    await this.book(person, this.random() < 0.5 ? 1 : 2, between(this.random, 1, 6));
  }

  async textIn(given?: Person): Promise<void> {
    if (!this.channelAccountId || this.people.length === 0) return;
    const person = given ?? pick(this.random, this.recent(60));
    const result = await this.h.fakes.sms.receive({ from: person.phone, to: NUMBER, body: pick(this.random, TEXTS_IN) });
    if (result.status < 200 || result.status >= 300) throw new Error(`the API answered the fake SMS webhook with ${result.status}`);
    this.count('texts received');
    if (this.random() < 0.8) this.at(this.businessTime(this.h.clock.now() + between(this.random, 4, 75) * MINUTE), 'conversations.send sms', () => this.textOut(person));
  }

  async textOut(person: Person): Promise<void> {
    const channelAccountId = this.channelAccountId;
    if (!channelAccountId) return;
    await this.call(person.owner, 'conversations.send', { contactId: person.id, channel: 'sms', channelAccountId, body: pick(this.random, TEXTS_OUT) });
    this.count('texts sent');
  }

  async emailOut(given?: Person, template?: number): Promise<void> {
    if (!this.canEmail || this.people.length === 0) return;
    const person = given ?? pick(this.random, this.recent(50));
    const [subject, body] = EMAILS_OUT[template ?? Math.floor(this.random() * EMAILS_OUT.length)] ?? (['Hello', 'Hello'] as const);
    const sent = await this.call<{ replyTo: string | null }>(person.owner, 'conversations.send', {
      contactId: person.id,
      channel: 'email',
      from: SENDER,
      subject,
      body: `Hi ${person.first},\n\n${body}\n\nAcme Home Services`,
    });
    this.count('emails sent');
    const replyTo = sent.replyTo;
    if (replyTo && this.random() < 0.55) {
      this.at(this.businessTime(this.h.clock.now() + between(this.random, 25, 360) * MINUTE), 'inbound email', async () => {
        const result = await this.h.fakes.email.receive({ from: person.email, to: [replyTo], subject: `Re: ${subject}`, text: pick(this.random, EMAILS_IN) });
        if (result.status < 200 || result.status >= 300) throw new Error(`the API answered the fake email receipt with ${result.status}`);
        this.count('emails received');
      });
    }
  }

  async callIn(): Promise<void> {
    if (!this.channelAccountId || this.people.length === 0) return;
    const person = pick(this.random, this.recent(80));
    const voice = this.h.fakes.voice;
    const rang = await voice.ring({ from: person.phone, to: NUMBER });
    if (rang.status < 200 || rang.status >= 300 || !rang.externalId) throw new Error(`the API answered the ringing call with ${rang.status}`);
    if (this.random() < 0.72) {
      await voice.answer(rang.externalId);
      await voice.talk(rang.externalId, Math.round(between(this.random, 35, 540)));
      await voice.hangup(rang.externalId);
      this.count('calls answered');
    } else {
      await voice.hangup(rang.externalId);
      this.count('calls missed');
    }
  }

  async callOut(): Promise<void> {
    const channelAccountId = this.channelAccountId;
    if (!channelAccountId || this.people.length === 0) return;
    const person = pick(this.random, this.recent(60));
    const voice = this.h.fakes.voice;
    const mark = voice.calls.length;
    const placed = await this.call<{ status: string; blockedReason?: string | null }>(person.owner, 'calls.start', { contactId: person.id, channelAccountId });
    if (placed.status === 'blocked') throw new Error(`calls.start was blocked: ${placed.blockedReason ?? ''}`);
    const carried = voice.calls.slice(mark).find((c) => c.direction === 'outbound' && c.to === person.phone);
    if (!carried) throw new Error('the fake carrier placed no call');
    if (this.random() < 0.8) {
      await voice.answer(carried.id);
      await voice.talk(carried.id, Math.round(between(this.random, 30, 420)));
      await voice.hangup(carried.id);
      this.count('calls out answered');
    } else {
      await voice.noAnswer(carried.id);
      await voice.hangup(carried.id);
      this.count('calls out unanswered');
    }
  }

  async review(person: Person): Promise<void> {
    const rating = weighted(this.random, [[5, 64], [4, 22], [3, 8], [2, 3], [1, 3]] as const);
    await this.call(person.owner, 'reviews.create', {
      rating,
      body: pick(this.random, REVIEWS[rating] ?? REVIEWS[5] ?? ['Great work.']),
      author: `${person.first} ${person.last}`,
      contactId: person.id,
      platform: this.random() < 0.7 ? 'Google' : 'Facebook',
    });
    this.count('reviews');
  }

  summary(started: number, from: number): HistorySummary {
    return {
      days: HISTORY_DAYS,
      from: new Date(from).toISOString(),
      to: new Date(this.h.clock.now()).toISOString(),
      seconds: Math.round((performance.now() - started) / 100) / 10,
      timeZone: this.zone,
      made: this.made,
      clockMoves: this.moves,
      refused: [...this.refusals.values()].sort((a, b) => b.times - a.times),
      notes: [
        "New Contacts counts Contacts by records.created_at, which the database stamps when the row is made: the history's Contacts count on the day it was built, not on their past days.",
        'Bookings by the day booked read bookings.created_at, stamped by the database the same way; by appointment date they fall on their past days.',
      ],
    };
  }
}

function capital(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

export async function seedHistory(h: Harness): Promise<HistorySummary> {
  const started = performance.now();
  const history = new History(h);
  const from = h.clock.now();
  await history.setup();
  const zone = history.zone;
  const first = localDate(from, zone);
  const last = localDate(Date.now(), zone);
  const total = Math.round((Date.parse(`${last}T12:00:00Z`) - Date.parse(`${first}T12:00:00Z`)) / DAY) + 1;
  let refundPlanned = false;
  for (let index = 0, date = first; index < total; index++, date = addDays(date, 1)) {
    history.planDay(date, index, total);
    if (index > 0 && index % 30 === 0) history.at(history.timeIn(date), 'wallet.topups.create', () => history.topUp());
    if (!refundPlanned && index >= Math.floor(total / 2)) {
      refundPlanned = true;
      history.at(history.timeIn(date), 'payments.refunds.create', () => history.refund());
    }
    await history.runUntil(Math.min(instant(addDays(date, 1), 0, zone) - 1, Date.now()));
  }
  const ahead = Date.now() - h.clock.now();
  if (ahead > 0) await h.clock.advance(ahead);
  return history.summary(started, from);
}
