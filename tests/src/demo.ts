// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac } from 'node:crypto';
import type { Harness } from './boot.ts';
import type { Driver } from './drivers.ts';

const OWNER = 'Owner of Harbor';
const ADDRESS = { lines: ['1 Main Street'], city: 'Washington', region: 'DC', postalCode: '20001', country: 'US' };
const ACME_NUMBER = '+12025550100';
const FAKE_SECRET = 'whsec_fake_provider_for_tests_only';
const USD = (units: number) => ({ amountMicros: units * 1_000_000, currency: 'USD' });

export interface DemoPart {
  part: string;
  ok: boolean;
  detail: string;
}

type Data = Record<string, unknown>;

class Demo {
  private readonly drivers = new Map<string, Driver>();
  readonly parts: DemoPart[] = [];

  readonly h: Harness;

  constructor(h: Harness) {
    this.h = h;
  }

  driver(who: string, subAccount: string | null): Driver {
    const key = `${who}\u0000${subAccount ?? ''}`;
    let found = this.drivers.get(key);
    if (!found) {
      found = this.h.as(who, { subAccount, keepSession: true }).driver('rest');
      this.drivers.set(key, found);
    }
    return found;
  }

  async call<T = Data>(who: string, subAccount: string | null, tool: string, input: unknown): Promise<T> {
    const outcome = await this.driver(who, subAccount).call(tool, input);
    if (!outcome.ok) {
      const fields = outcome.error.fields?.map((f) => `${f.path}: ${f.message}`).join('; ');
      throw new Error(`${tool} refused (${outcome.error.code}): ${outcome.error.message}${fields ? ` [${fields}]` : ''}`);
    }
    return outcome.data as T;
  }

  userId(name: string): string {
    return this.h.world.user(name).id;
  }

  async part(name: string, run: () => Promise<string>): Promise<void> {
    try {
      this.parts.push({ part: name, ok: true, detail: await run() });
    } catch (error) {
      this.parts.push({ part: name, ok: false, detail: (error as Error).message.replaceAll('\n', ' ') });
    }
  }
}

interface Person {
  first: string;
  last: string;
  city: string;
  source: string;
  tags: string[];
  type?: 'lead' | 'customer';
  company?: string;
}

const ACME_PEOPLE: Person[] = [
  { first: 'Maya', last: 'Patel', city: 'Austin', source: 'facebook-ad', tags: ['new lead'], company: 'Northwind' },
  { first: 'Jordan', last: 'Reyes', city: 'Denver', source: 'website', tags: ['new lead'] },
  { first: 'Priya', last: 'Shah', city: 'Seattle', source: 'referral', tags: ['vip'], type: 'customer', company: 'Northwind' },
  { first: 'Liam', last: 'O\'Connor', city: 'Boston', source: 'webinar', tags: ['webinar'] },
  { first: 'Sofia', last: 'Rossi', city: 'Chicago', source: 'google-ad', tags: ['new lead'] },
  { first: 'Noah', last: 'Kim', city: 'Portland', source: 'website', tags: ['customer'], type: 'customer', company: 'Fabrikam' },
  { first: 'Emma', last: 'Dubois', city: 'Miami', source: 'referral', tags: ['referral'] },
  { first: 'Lucas', last: 'Silva', city: 'Phoenix', source: 'facebook-ad', tags: ['new lead'] },
  { first: 'Ava', last: 'Novak', city: 'Austin', source: 'webinar', tags: ['webinar', 'vip'], company: 'Fabrikam' },
  { first: 'Ethan', last: 'Brooks', city: 'Nashville', source: 'website', tags: [] },
  { first: 'Chloe', last: 'Martin', city: 'Atlanta', source: 'google-ad', tags: ['customer'], type: 'customer' },
  { first: 'Mateo', last: 'Garcia', city: 'San Diego', source: 'referral', tags: ['referral'] },
  { first: 'Isla', last: 'Murphy', city: 'Denver', source: 'facebook-ad', tags: ['new lead'] },
  { first: 'Oliver', last: 'Chen', city: 'Seattle', source: 'webinar', tags: ['webinar'], company: 'Northwind' },
  { first: 'Zoe', last: 'Adams', city: 'Boston', source: 'website', tags: [] },
  { first: 'Henry', last: 'Okafor', city: 'Houston', source: 'referral', tags: ['vip'], type: 'customer' },
  { first: 'Mia', last: 'Kovacs', city: 'Chicago', source: 'google-ad', tags: ['new lead'] },
  { first: 'Leo', last: 'Ivanov', city: 'Austin', source: 'facebook-ad', tags: [] },
  { first: 'Grace', last: 'Walker', city: 'Raleigh', source: 'website', tags: ['customer'], type: 'customer' },
  { first: 'Elijah', last: 'Moore', city: 'Tampa', source: 'webinar', tags: ['webinar'] },
  { first: 'Hannah', last: 'Lee', city: 'Portland', source: 'referral', tags: ['referral'] },
  { first: 'Daniel', last: 'Wright', city: 'Columbus', source: 'google-ad', tags: [] },
  { first: 'Ella', last: 'Lopez', city: 'Phoenix', source: 'facebook-ad', tags: ['new lead'] },
  { first: 'Samuel', last: 'Turner', city: 'Dallas', source: 'website', tags: ['vip'], type: 'customer' },
];

const SMALL_PEOPLE: Record<string, Person[]> = {
  Birch: [
    { first: 'Aria', last: 'Bennett', city: 'Denver', source: 'website', tags: ['new lead'] },
    { first: 'Caleb', last: 'Hughes', city: 'Boulder', source: 'referral', tags: ['customer'], type: 'customer' },
    { first: 'Nora', last: 'Price', city: 'Denver', source: 'google-ad', tags: [] },
    { first: 'Owen', last: 'Ward', city: 'Aurora', source: 'facebook-ad', tags: ['new lead'] },
    { first: 'Layla', last: 'Foster', city: 'Lakewood', source: 'website', tags: [] },
    { first: 'Wyatt', last: 'Sanders', city: 'Denver', source: 'referral', tags: ['customer'], type: 'customer' },
  ],
  Cedar: [
    { first: 'Ruby', last: 'Coleman', city: 'Austin', source: 'website', tags: ['new lead'] },
    { first: 'Felix', last: 'Barnes', city: 'Round Rock', source: 'google-ad', tags: [] },
    { first: 'Ivy', last: 'Russell', city: 'Austin', source: 'referral', tags: ['customer'], type: 'customer' },
    { first: 'Jack', last: 'Griffin', city: 'Pflugerville', source: 'facebook-ad', tags: ['new lead'] },
  ],
};

const COMPANIES = [
  { name: 'Northwind', domain: 'northwind.example', city: 'Seattle' },
  { name: 'Fabrikam', domain: 'fabrikam.example', city: 'Austin' },
];

function phoneOf(area: string, i: number): string {
  return `+1${area}55501${String(10 + i).padStart(2, '0')}`;
}

function emailOf(p: Person, domain?: string): string {
  return `${p.first}.${p.last}`.toLowerCase().replace(/[^a-z.]/g, '') + `@${domain ?? 'example.com'}`;
}

function dayFromNow(days: number, hourUtc = 15): string {
  const d = new Date();
  d.setUTCDate(d.getUTCDate() + days);
  d.setUTCHours(hourUtc, 0, 0, 0);
  return d.toISOString().replace(/\.\d{3}Z$/, 'Z');
}

function dateFromNow(days: number): string {
  return dayFromNow(days).slice(0, 10);
}

interface Contact {
  id: string;
  phone: string | null;
}

async function contacts(demo: Demo, subAccount: string, people: Person[], area: string): Promise<Map<string, Contact>> {
  const out = new Map<string, Contact>();
  const who = OWNER;
  for (const tag of ['new lead', 'customer', 'vip', 'webinar', 'referral']) {
    await demo.call(who, subAccount, 'tags.create', { name: tag }).catch(() => undefined);
  }
  for (const [i, p] of people.entries()) {
    const domain = COMPANIES.find((c) => c.name === p.company)?.domain;
    const made = await demo.call<{ id: string; phone: string | null }>(who, subAccount, 'contacts.create', {
      firstName: p.first,
      lastName: p.last,
      email: emailOf(p, domain),
      phone: phoneOf(area, i),
      city: p.city,
      source: p.source,
      type: p.type ?? 'lead',
      ...(p.company ? { companyName: p.company } : {}),
      tags: p.tags,
    });
    out.set(`${p.first} ${p.last}`, { id: made.id, phone: made.phone ?? phoneOf(area, i) });
  }
  return out;
}

interface Pipeline {
  id: string;
  stages: { id: string; name: string }[];
}

async function pipeline(demo: Demo, subAccount: string, name: string, stages: string[]): Promise<Pipeline> {
  return demo.call<Pipeline>(OWNER, subAccount, 'pipelines.create', { name, stages: stages.map((s) => ({ name: s })) });
}

function stageId(p: Pipeline, name: string): string {
  const found = p.stages.find((s) => s.name === name);
  if (!found) throw new Error(`the pipeline has no stage ${name}`);
  return found.id;
}

export async function seedDemo(h: Harness): Promise<DemoPart[]> {
  const demo = new Demo(h);
  const sam = demo.userId('Sam');
  const kim = demo.userId('Kim');
  let acme = new Map<string, Contact>();
  let sales: Pipeline | null = null;
  const of = (name: string): Contact => acme.get(name) ?? (() => { throw new Error(`no demo Contact ${name}`); })();

  await demo.part("Harbor's Wallet", async () => {
    await demo.call(OWNER, null, 'wallet.topups.create', { amount: USD(500) });
    return 'topped up by $500';
  });

  await demo.part("Harbor's Client plan", async () => {
    const { account } = await demo.call<{ account: { id: string } }>(OWNER, null, 'payments.accounts.connect', { provider: 'fake' });
    const payload = JSON.stringify({ id: `evt_demo_${account.id}`, type: 'account.updated', data: { requirements: [], ready: true, lossesCarriedBy: 'provider' } });
    const signature = createHmac('sha256', FAKE_SECRET).update(payload).digest('hex');
    const ready = await h.anonymous('Harbor Digital').driver('rest').call('payments.events.receive', { provider: 'fake', paymentAccountId: account.id, payload, signature });
    if (!ready.ok) throw new Error(`the fake provider's onboarding event was refused: ${ready.error.message}`);
    const brandId = h.world.brand('Harbor Digital').id;
    await demo.call(OWNER, null, 'brands.payment-account.set', { brandId, paymentAccountId: account.id });
    const plan = await demo.call<{ id: string }>(OWNER, null, 'client-plans.create', {
      brandId,
      name: 'Pro',
      price: USD(99),
      interval: 'month',
      seats: 3,
      modules: ['contacts', 'conversations', 'opportunities', 'calendars'],
    });
    return `'Pro' at $99 a month, sold through Harbor's Payment account; its sign-up page is /plans/${plan.id}`;
  });

  await demo.part('Acme Contacts', async () => {
    acme = await contacts(demo, 'Acme', ACME_PEOPLE, '415');
    return `${acme.size} Contacts with tags`;
  });

  await demo.part('Acme Companies', async () => {
    for (const c of COMPANIES) {
      await demo.call(OWNER, 'Acme', 'companies.create', c);
      const members = ACME_PEOPLE.filter((p) => p.company === c.name).map((p) => of(`${p.first} ${p.last}`).id);
      if (members.length > 0) await demo.call(OWNER, 'Acme', 'companies.contacts.link', { contactIds: members, domain: c.domain });
    }
    return `${COMPANIES.length} Companies with their Contacts`;
  });

  await demo.part('Acme pipeline and Opportunities', async () => {
    sales = await pipeline(demo, 'Acme', 'Sales pipeline', ['New lead', 'Contacted', 'Proposal sent', 'Negotiation', 'Closing']);
    await pipeline(demo, 'Acme', 'Renewals', ['Renewal due', 'In talks', 'Renewed']);
    const deals: [string, string, number, string, number][] = [
      ['Maya Patel', 'Website redesign', 4_800, 'New lead', 21],
      ['Jordan Reyes', 'Local SEO package', 1_200, 'New lead', 30],
      ['Sofia Rossi', 'Google Ads setup', 2_500, 'Contacted', 14],
      ['Lucas Silva', 'Social media retainer', 1_800, 'Contacted', 18],
      ['Priya Shah', 'Annual marketing plan', 12_000, 'Proposal sent', 10],
      ['Ava Novak', 'Brand refresh', 6_500, 'Proposal sent', 25],
      ['Oliver Chen', 'CRM onboarding', 3_200, 'Negotiation', 7],
      ['Henry Okafor', 'Reputation management', 900, 'Negotiation', 5],
      ['Samuel Turner', 'Funnel build', 7_400, 'Closing', 3],
      ['Isla Murphy', 'Email campaigns', 1_500, 'New lead', 28],
    ];
    const p = sales;
    for (const [person, name, units, stage, closeIn] of deals) {
      await demo.call(OWNER, 'Acme', 'opportunities.create', {
        name,
        pipelineId: p.id,
        stageId: stageId(p, stage),
        value: USD(units),
        contactId: of(person).id,
        ownerId: closeIn % 2 === 0 ? sam : kim,
        expectedCloseDate: dateFromNow(closeIn),
      });
    }
    return `2 pipelines, ${deals.length} Opportunities`;
  });

  await demo.part('Acme Tasks and notes', async () => {
    const tasks: [string, string, number, string, 'low' | 'normal' | 'high' | 'urgent'][] = [
      ['Call Maya about the redesign brief', 'Maya Patel', 0, sam, 'high'],
      ['Send Priya the annual plan proposal', 'Priya Shah', 1, sam, 'normal'],
      ['Follow up on the Google Ads quote', 'Sofia Rossi', -1, sam, 'urgent'],
      ['Book a kickoff with Samuel', 'Samuel Turner', 2, kim, 'normal'],
      ['Collect reviews from Henry', 'Henry Okafor', 4, kim, 'low'],
      ['Check in with Oliver on onboarding', 'Oliver Chen', 0, kim, 'normal'],
    ];
    for (const [title, person, due, assignee, priority] of tasks) {
      await demo.call(OWNER, 'Acme', 'tasks.create', { title, recordIds: [of(person).id], assigneeIds: [assignee], dueAt: dayFromNow(due), priority });
    }
    await demo.call(OWNER, 'Acme', 'projects.create', { name: 'Northwind onboarding', memberIds: [sam, kim], startOn: dateFromNow(0), dueOn: dateFromNow(21) });
    await demo.call(OWNER, 'Acme', 'records.notes.create', { recordIds: [of('Priya Shah').id], body: 'Prefers email. Budget approved for Q1; wants the plan by Friday.' });
    await demo.call(OWNER, 'Acme', 'records.notes.create', { recordIds: [of('Maya Patel').id], body: 'Came in from the spring Facebook ad. Interested in a full redesign.' });
    return `${tasks.length} Tasks, a Project and 2 notes`;
  });

  await demo.part('Acme custom object', async () => {
    const made = await demo.call<{ object: { id: string; nameFieldKey: string; fields: { name: string; key: string }[] } | null }>(OWNER, 'Acme', 'custom-objects.create', {
      singular: 'Property',
      plural: 'Properties',
      nameField: { name: 'Address' },
      fields: [
        { name: 'City', type: 'text' },
        { name: 'Bedrooms', type: 'number' },
      ],
    });
    const object = made.object;
    if (!object) throw new Error('custom-objects.create answered a preview, not an object');
    const key = (name: string) => object.fields.find((f) => f.name === name)?.key ?? name;
    const homes: [string, string, number][] = [
      ['12 Elm Street', 'Austin', 3],
      ['48 Harbor Road', 'Seattle', 4],
      ['7 Willow Lane', 'Denver', 2],
    ];
    for (const [address, city, rooms] of homes) {
      await demo.call(OWNER, 'Acme', 'custom-objects.records.create', { objectId: object.id, fields: { [object.nameFieldKey]: address, [key('City')]: city, [key('Bedrooms')]: rooms } });
    }
    return `Properties with ${homes.length} Records`;
  });

  let number: { id: string } | null = null;
  await demo.part("Acme's texting number", async () => {
    const admin = 'Acme Admin';
    const brand = await demo.call<{ id: string; status: string }>(admin, 'Acme', 'a2p-brands.create', {
      type: 'standard',
      legalName: 'Acme LLC',
      taxId: '12-3456789',
      entityType: 'llc',
      address: ADDRESS,
      contact: { name: 'Pat Doe', email: 'pat@acme.example', phone: '+12025550161' },
    });
    if (brand.status !== 'approved') await h.fakes.carrier.decide('a2p-brand', 'approved', { subject: 'Acme LLC' });
    const bought = await demo.call<{ id: string; abilities: string[]; emergencyAddress?: { status?: string } | null }>(OWNER, 'Acme', 'phone-numbers.buy', {
      number: ACME_NUMBER,
      name: 'Acme main number',
      emergencyAddress: ADDRESS,
    });
    if (bought.abilities.includes('voice') && bought.emergencyAddress?.status !== 'approved') {
      await demo.call(OWNER, 'Acme', 'phone-numbers.emergency-address.set', { id: bought.id, address: ADDRESS });
    }
    const campaign = await demo.call<{ id: string; status: string }>(admin, 'Acme', 'a2p-campaigns.create', { brandId: brand.id, starter: 'appointment-reminders', privacyPolicyUrl: 'https://example.com/privacy', termsUrl: 'https://example.com/terms' });
    if (campaign.status !== 'approved') await h.fakes.carrier.decide('a2p-campaign', 'approved');
    await demo.call(admin, 'Acme', 'phone-numbers.link-campaign', { id: bought.id, campaignId: campaign.id });
    const accounts = await demo.call<{ channelAccounts: { id: string; name: string }[] }>(OWNER, 'Acme', 'channel-accounts.list', {});
    number = accounts.channelAccounts.find((a) => a.name === 'Acme main number') ?? null;
    if (!number) throw new Error('the number was bought but is not a Channel account');
    return `Acme main number ${ACME_NUMBER}, in an approved campaign`;
  });

  await demo.part('Acme conversations', async () => {
    const account = number;
    if (!account) throw new Error('needs the texting number');
    const texts: [string, string][] = [
      ['Maya Patel', 'Hi! Saw your ad. Can you redo our website before the spring launch?'],
      ['Jordan Reyes', 'Do you do local SEO for a dental clinic?'],
      ['Priya Shah', 'Got the draft plan, thanks. Can we move the call to Thursday?'],
      ['Sofia Rossi', 'What would a Google Ads setup cost for a bakery?'],
      ['Henry Okafor', 'Happy to leave a review. Where do I post it?'],
    ];
    for (const [person, body] of texts) {
      const from = of(person).phone;
      if (!from) continue;
      const result = await h.fakes.sms.receive({ from, to: ACME_NUMBER, body });
      if (result.status < 200 || result.status >= 300) throw new Error(`the API answered the fake SMS webhook with ${result.status}`);
    }
    const settle = async (contactId: string) => {
      for (let i = 0; i < 40; i++) {
        const list = await demo.call<{ conversations: { id: string }[] }>('Sam', 'Acme', 'conversations.list', { filter: { contactId } });
        if (list.conversations.length > 0) return;
        await new Promise((resolve) => setTimeout(resolve, 250));
      }
    };
    for (const [person, body] of [
      ['Priya Shah', 'Thursday works. I will send a new invite.'],
      ['Henry Okafor', 'Thank you! Here is the link: reviews.acme.example'],
    ] as const) {
      await settle(of(person).id);
      await demo.call('Sam', 'Acme', 'conversations.send', { contactId: of(person).id, channel: 'sms', channelAccountId: account.id, body });
    }
    return `${texts.length} inbound texts and 2 replies on the fake SMS provider`;
  });

  await demo.part('Acme WhatsApp and a Ticket', async () => {
    const code = h.fakes.whatsapp.signIn({ name: 'Acme WhatsApp', address: '+12025550199' });
    await demo.call(OWNER, 'Acme', 'channel-accounts.connect', { channel: 'whatsapp', name: 'Acme WhatsApp', credentials: { code }, includeLinked: false });
    const maya = of('Maya Patel').phone;
    if (!maya) throw new Error('Maya has no phone');
    const received = await h.fakes.whatsapp.receive({ account: 'Acme WhatsApp', from: maya, name: 'Maya Patel', body: 'Sending the brand guide here on WhatsApp. Can you confirm you got it?' });
    if (received.status < 200 || received.status >= 300) throw new Error(`the API answered the fake WhatsApp webhook with ${received.status}`);
    let conversationId: string | null = null;
    for (let i = 0; i < 40 && conversationId === null; i++) {
      const list = await demo.call<{ conversations: { id: string; channel: string }[] }>('Sam', 'Acme', 'conversations.list', { filter: { contactId: of('Jordan Reyes').id } });
      conversationId = list.conversations[0]?.id ?? null;
      if (conversationId === null) await new Promise((resolve) => setTimeout(resolve, 250));
    }
    if (conversationId === null) throw new Error("Jordan's conversation did not arrive");
    await demo.call('Sam', 'Acme', 'tickets.create', { conversationId, priority: 'high' });
    return 'Acme WhatsApp +12025550199 with a message from Maya, and a high-priority Ticket from Jordan';
  });

  await demo.part('Acme workflow', async () => {
    const definition = {
      format: 1,
      triggers: [{ id: 'tag-new-lead', kind: 'tag.added', options: { tag: 'new lead' }, filter: null, start: 'task' }],
      steps: [
        { id: 'task', kind: 'task', title: 'Call the new lead', assignee: 'owner', otherwise: demo.userId('Sam'), dueIn: { amount: 1, unit: 'days' }, next: 'wait' },
        { id: 'wait', kind: 'wait', for: { amount: 1, unit: 'days' }, next: 'note' },
        { id: 'note', kind: 'note', body: 'Followed up by the New lead follow-up workflow.', next: 'tag' },
        { id: 'tag', kind: 'tags', action: 'add', tags: ['contacted'], next: null },
      ],
      settings: {},
    };
    const made = await demo.call<{ id: string }>(OWNER, 'Acme', 'workflows.create', { name: 'New lead follow-up', type: 'marketing', from: definition });
    await demo.call(OWNER, 'Acme', 'workflows.publish', { id: made.id });
    await demo.call(OWNER, 'Acme', 'workflows.create', { name: 'Review request (draft)', type: 'marketing' });
    for (const person of ['Ethan Brooks', 'Zoe Adams']) await demo.call(OWNER, 'Acme', 'records.tags.add', { recordId: of(person).id, tags: ['new lead'] });
    let enrolled = 0;
    for (let i = 0; i < 40 && enrolled < 2; i++) {
      await new Promise((resolve) => setTimeout(resolve, 250));
      enrolled = (await demo.call<{ enrollments: unknown[] }>(OWNER, 'Acme', 'workflows.enrollments.list', { workflowId: made.id })).enrollments.length;
    }
    return `New lead follow-up published with ${enrolled} Contacts enrolled, and a draft`;
  });

  await demo.part("Acme's email sender", async () => {
    const admin = 'Acme Admin';
    let domain = await demo.call<{ id: string; canSend: boolean; records: { type: string; host: string; value: string }[] }>(admin, 'Acme', 'email-domains.create', { domain: 'acme.example' });
    demo.h.fakes.dns.publish(domain.records.map((r) => ({ type: r.type, host: r.host, value: r.value })));
    domain = await demo.call(admin, 'Acme', 'email-domains.verify', { id: domain.id });
    if (!domain.canSend) throw new Error('acme.example did not verify');
    await demo.call(admin, 'Acme', 'email-senders.create', { address: 'hello@acme.example', displayName: 'Acme' });
    return 'hello@acme.example on a verified acme.example';
  });

  await demo.part('Acme calendar and bookings', async () => {
    const calendar = await demo.call<{ id: string }>(OWNER, 'Acme', 'calendars.create', {
      name: 'Discovery call',
      timeZone: 'America/New_York',
      durationMinutes: 30,
      assignment: { mode: 'one', userIds: [sam] },
    });
    const bookings: [string, number, number][] = [
      ['Maya Patel', 1, 15],
      ['Jordan Reyes', 2, 17],
      ['Priya Shah', 3, 18],
    ];
    let made = 0;
    const problems: string[] = [];
    for (const [person, day, hour] of bookings) {
      try {
        await demo.call(OWNER, 'Acme', 'calendars.bookings.create', { calendarId: calendar.id, contactId: of(person).id, start: dayFromNow(day, hour) });
        made++;
      } catch (error) {
        problems.push((error as Error).message);
      }
    }
    if (made === 0) throw new Error(`the calendar was made but no booking was: ${problems[0] ?? ''}`);
    return `Discovery call with ${made} bookings`;
  });

  await demo.part('Acme product and invoice', async () => {
    const product = await demo.call<{ id: string; prices: { id: string }[] }>(OWNER, 'Acme', 'payments.products.create', {
      name: 'Monthly SEO retainer',
      description: 'Local SEO, reporting and one blog post a week.',
      prices: [{ amount: USD(499), recurring: { interval: 'month' } }],
    });
    await demo.call(OWNER, 'Acme', 'payments.products.create', { name: 'Website audit', prices: [{ amount: USD(250) }] });
    const price = product.prices[0];
    await demo.call(OWNER, 'Acme', 'payments.invoices.create', {
      contactId: of('Noah Kim').id,
      lines: price ? [{ priceId: price.id, quantity: 1 }] : [{ description: 'Monthly SEO retainer', unitAmount: USD(499), quantity: 1 }],
      issuedOn: dateFromNow(0),
      dueOn: dateFromNow(14),
    });
    return '2 products and a draft invoice';
  });

  await demo.part('Acme help article', async () => {
    await demo.call(OWNER, 'Acme', 'help-articles.create', {
      title: 'How to book your discovery call',
      body: 'Pick a time on our booking page. You get a reminder by text the day before.',
      category: 'Getting started',
      status: 'published',
    });
    return 'one published article';
  });

  for (const [subAccount, people] of Object.entries(SMALL_PEOPLE)) {
    await demo.part(`${subAccount} Contacts and pipeline`, async () => {
      const made = await contacts(demo, subAccount, people, subAccount === 'Birch' ? '303' : '512');
      const p = await pipeline(demo, subAccount, 'Sales pipeline', ['New lead', 'Quoted', 'Booked']);
      let i = 0;
      for (const [name, contact] of made) {
        if (i++ % 2 === 1) continue;
        await demo.call(OWNER, subAccount, 'opportunities.create', { name: `${name.split(' ')[0] ?? name}'s project`, pipelineId: p.id, stageId: stageId(p, i % 3 === 1 ? 'New lead' : 'Quoted'), value: USD(800 + i * 150), contactId: contact.id });
      }
      return `${made.size} Contacts, a pipeline with Opportunities`;
    });
  }

  return demo.parts;
}
