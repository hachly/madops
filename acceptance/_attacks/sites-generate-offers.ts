// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import { FakeAiError, type ModelKind } from '../../tests/src/fakes-ai.ts';
import { AI, ask, callsOf, mark, script, sent } from '../_support/ai-gateway.ts';
import { K, calendar } from '../_support/calendars.ts';
import { funded } from '../_support/email.ts';
import { paymentAccount } from '../_support/payments.ts';
import { ADMIN } from '../_support/steps.ts';
import type { Out } from '../contracts/shared.ts';
import { PL, S, USER, call, done, editorDriver, files, getProject, openEditor, pageFile, poll, refused, rest, type Component, type Project } from '../sites/helpers.ts';

type Generation = Out<typeof S.GenerationGet>;
type Planned = { path: string; title: string; kind: string };
type Section = { block: string } & Record<string, unknown>;
type Money = { amountMicros: number; currency: string };

export interface Booked {
  framed: string | null;
  notes: string[];
}

export interface Quotes {
  two: number;
  three: number;
  ebook: number;
}

const gbp = (units: number): Money => ({ amountMicros: Math.round(units * 1_000_000), currency: 'GBP' });
const json = (value: unknown) => ({ text: JSON.stringify(value) });
const pageOfAnswer = (title: string, sections: readonly Section[]) => json({ title, description: `${title}, in a sentence for search engines.`, sections });
const outlineOf = (business: string, pages: readonly Planned[], picked?: string) => json({ business, ...(picked === undefined ? {} : { calendar: picked }), pages });

const SECTIONS: Record<string, Section[]> = {
  booking: [
    { block: 'hero', headline: 'Book a consultation at Riviere Dental', subheadline: 'Thirty minutes with a dentist, at a time that suits you.', layout: 'split' },
    { block: 'steps', title: 'What to expect', items: [{ title: 'Pick a time', text: 'Choose a slot that suits you.' }, { title: 'Meet your dentist', text: 'A gentle look at your teeth.' }], buttonText: 'Book my visit' },
    { block: 'cta', title: 'Ready to come in?', buttonText: 'Book my visit' },
  ],
  'thank-you': [
    { block: 'hero', headline: 'You are booked', subheadline: 'See you at your visit.', layout: 'centered' },
    { block: 'steps', title: 'Before your visit', items: [{ title: 'Note the time', text: 'Put it in your diary.' }, { title: 'Arrive early', text: 'Five minutes is plenty.' }] },
  ],
  'opt-in': [
    { block: 'hero', headline: 'A healthier smile starts here', subheadline: 'Tell us where to send your welcome pack.', buttonText: 'Send it to me', layout: 'split' },
    { block: 'features', title: 'What you get', items: [{ title: 'A welcome pack', text: 'What to expect at your visit.' }, { title: 'A time that suits', text: 'Pick it on the next step.' }, { title: 'A plan', text: 'Clear advice from a dentist.' }] },
    { block: 'cta', title: 'Ready to start?', buttonText: 'Send it to me' },
  ],
  home: [
    { block: 'hero', headline: 'Plumbing done right in Lyon', subheadline: 'A family plumber since 1998.', buttonText: 'Ask for a quote', layout: 'split', imagePrompt: 'A plumber fixing a kitchen sink.', imageAlt: 'A plumber fixing a kitchen sink' },
    { block: 'features', title: 'What we do', items: [{ title: 'Repairs', text: 'Leaks, taps and toilets.' }, { title: 'Boilers', text: 'Servicing and repair.' }, { title: 'Bathrooms', text: 'Fitted from start to finish.' }] },
    { block: 'feature-row', title: 'Why Lyon families call us', text: 'We turn up when we say.', bullets: ['Fixed prices', 'Clean work'], imagePrompt: 'A plumber talking with a family at their door.', imageAlt: 'A plumber greeting a family at their front door', buttonText: 'Talk to us' },
    { block: 'cta', title: 'Need a plumber?', buttonText: 'Ask for a quote' },
  ],
};

const TWO: readonly Planned[] = [
  { path: '/', title: 'Book your consultation', kind: 'booking' },
  { path: '/thank-you', title: 'You are booked', kind: 'thank-you' },
];
const THREE: readonly Planned[] = [
  { path: '/', title: 'Start here', kind: 'opt-in' },
  { path: '/book', title: 'Pick a time', kind: 'booking' },
  { path: '/thank-you', title: 'You are booked', kind: 'thank-you' },
];

function answers(h: Harness, business: string, pages: readonly Planned[], picked?: string): void {
  const page = (p: Planned) => pageOfAnswer(p.title, SECTIONS[p.kind] ?? SECTIONS['booking'] ?? []);
  script(h, [outlineOf(business, pages, picked), ...pages.flatMap((p) => [page(p), page(p)])]);
}

function everyNode(body: readonly Component[]): Component[] {
  const out: Component[] = [];
  const walk = (list: readonly Component[]) => {
    for (const one of list) {
      out.push(one);
      walk(one.children ?? []);
    }
  };
  walk(body);
  return out;
}

async function bodies(h: Harness, expect: Expect, p: Project): Promise<Map<string, Component[]>> {
  const read = await files(h, expect, p);
  return new Map(p.pages.map((page) => [page.path, pageFile(read, page.id).json.body]));
}

const bookingPath = (link: string): string => (/^https?:\/\//.test(link) ? new URL(link).pathname : link);

const calendarsOf = async (h: Harness, expect: Expect) => (await done(expect, rest(h, USER), K.CalendarList, {}, 'listing the Calendars')).calendars;

async function framedBy(h: Harness, expect: Expect, project: Project): Promise<Map<string, string[]>> {
  const calendars = await calendarsOf(h, expect);
  const out = new Map<string, string[]>();
  for (const [path, body] of await bodies(h, expect, project)) {
    const links = everyNode(body).filter((n) => n.type === 'calendar').map((n) => (typeof n.props?.['link'] === 'string' ? n.props['link'] : ''));
    out.set(path, links.map((link) => calendars.find((c) => bookingPath(c.link) === bookingPath(link))?.name ?? link));
  }
  return out;
}

const outlinePrompt = (h: Harness, since: number): string => sent(h, since).find((c) => c.kind === 'text' && /Plan a \d+-page /.test(c.prompt))?.prompt ?? '';

async function drafted(h: Harness, expect: Expect, input: { prompt: string; pages?: number; calendarId?: string }, what: string): Promise<{ project: Project; notes: string[]; outline: string }> {
  const since = mark(h);
  const made = await done(expect, rest(h, USER), S.ProjectGenerate, { type: 'funnel' as const, ...input, confirm: true }, what);
  if (!made.project) throw new Error(`${what}: no draft appeared: ${JSON.stringify(made.generation)}`);
  return { project: made.project, notes: made.generation?.notes ?? [], outline: outlinePrompt(h, since) };
}

async function paidCalendar(h: Harness, expect: Expect, name: string, price: Money): Promise<{ id: string; name: string }> {
  const account = await paymentAccount(h, expect, 'Acme');
  return calendar(h, expect, name, { payment: { price, deposit: null, paymentAccountId: account.id, holdSeconds: 600, refundFullHoursBefore: null, chargeRestHoursBefore: null } });
}

const FREE_NOTE = /offer it free/;

function drain(h: Harness): void {
  if (h.fakes.ai.pending() > 0) h.fakes.ai.reset();
}

const PROVIDER_SAID = 'Resource exhausted (RESOURCE_EXHAUSTED): quota exceeded for aiplatform.googleapis.com/generate_content_requests_per_minute_per_project_per_base_model. See https://cloud.google.com/vertex-ai/generative-ai/docs/error-code-429 for more.';
const PROVIDER_WORDS = [/resource.exhausted/i, /googleapis/i, /https?:\/\//i, /quota exceeded/i, /error-code/i, /per_minute/i];
const leaked = (words: string): string[] => PROVIDER_WORDS.filter((p) => p.test(words)).map(String);

function providerFails(h: Harness, kinds: readonly ModelKind[], code: 'unavailable' | 'rejected'): () => void {
  const port = h.fakes.ai.provider;
  const real = port.generate;
  port.generate = (request) => (kinds.includes(request.kind ?? 'text') ? Promise.reject(new FakeAiError(code, PROVIDER_SAID)) : real.call(port, request));
  return () => {
    port.generate = real;
  };
}

function searchFails(h: Harness): () => void {
  const port = h.fakes.search.provider;
  const real = port.search;
  port.search = () => Promise.reject(new FakeAiError('unavailable', PROVIDER_SAID));
  return () => {
    port.search = real;
  };
}

const shownBy = (g: Generation | null | undefined): string => (g ? [g.name, g.doing, g.error ?? '', ...g.notes].join(' | ') : '');

const read = (h: Harness, expect: Expect, id: string) => done(expect, rest(h, USER), S.GenerationGet, { id }, 'Sam reading the draft');

async function ended(h: Harness, expect: Expect, id: string, what: string): Promise<Generation> {
  for (let minute = 0; minute < 12; minute++) {
    const g = await read(h, expect, id);
    if (g.status !== 'running') return g;
    await h.clock.advance(60_000);
  }
  throw new Error(`${what}: still being written after 12 minutes`);
}

function notifiedOf(h: Harness, expect: Expect, words: readonly string[], what: string) {
  return poll(async () => {
    const list = await done(expect, rest(h, USER), PL.NotificationList, {}, `${what}: reading Sam's Notifications`);
    return list.notifications.find((n) => words.every((w) => n.title.toLowerCase().includes(w.toLowerCase()))) ?? null;
  }, `${what}: a Notification saying ${JSON.stringify(words)}`, 60_000);
}

const NO_ANSWER = 'AI could not answer just now. Nothing was charged; please try again in a moment.';
const TURNED_DOWN = 'The AI model turned this request down, so it was not answered and nothing was charged. Try rewording it, or send less at once.';
const SEARCH_FAILED = 'The web search failed just now. Nothing was charged; try again in a moment.';

export default {
  'with only Calendars that charge, a free offer keeps the best match and its note names the Calendar and its price': async ({ h, expect }) => {
    await funded(h, expect);
    const account = await paymentAccount(h, expect, 'Acme');
    for (const c of await calendarsOf(h, expect)) {
      if (c.payment?.price != null || c.payment?.deposit != null) continue;
      await done(expect, rest(h, ADMIN), K.CalendarUpdate, { id: c.id, payment: { price: gbp(30), deposit: null, paymentAccountId: account.id, holdSeconds: 600, refundFullHoursBefore: null, chargeRestHoursBefore: null } }, `'${c.name}' takes payment`);
    }
    const smile = await paidCalendar(h, expect, 'Smile consultation', gbp(45));
    await paidCalendar(h, expect, 'Whitening session', gbp(120));
    const listed = await calendarsOf(h, expect);
    expect.equal(listed.filter((c) => c.payment?.price == null && c.payment?.deposit == null).map((c) => c.name), [], 'given only Calendars that charge');
    try {
      answers(h, 'Riviere Dental', TWO, smile.name);
      const free = await drafted(h, expect, { prompt: 'A 2-step funnel booking a free smile consultation at Riviere Dental, a dental practice in Lyon', pages: 2 }, 'Sam asking for a funnel booking a free consultation');
      expect.equal(free.project.pages.map((p) => p.path), ['/', '/thank-you'], 'the 2 steps asked for are the 2 made');
      expect.equal((await framedBy(h, expect, free.project)).get('/'), [smile.name], "the booking step frames the best match, 'Smile consultation', though it charges");
      const note = free.notes.find((n) => FREE_NOTE.test(n)) ?? '';
      expect.ok(note.includes(`"${smile.name}"`) && note.includes('£45.00'), `a note names the Calendar and what it charges: ${JSON.stringify(free.notes)}`);
      expect.ok(/"Smile consultation" \(30 min, £45\.00\)/.test(free.outline) && /"Whitening session" \(30 min, £120\.00\)/.test(free.outline), `the outline was told each Calendar's price: ${free.outline.slice(0, 900)}`);

      answers(h, 'Riviere Dental', TWO, smile.name);
      const calm = await drafted(h, expect, { prompt: 'A 2-step funnel booking a stress-free smile consultation at Riviere Dental, a dental practice in Lyon', pages: 2 }, 'Sam asking for a funnel booking a stress-free consultation');
      expect.equal((await framedBy(h, expect, calm.project)).get('/'), [smile.name], 'a stress-free consultation frames the same Calendar');
      expect.equal(calm.notes.filter((n) => FREE_NOTE.test(n)), [], '"stress-free" is no free offer: no note says the pages offer it free');

      answers(h, 'Riviere Dental', TWO);
      const chosen = await drafted(h, expect, { prompt: 'A 2-step funnel booking a complimentary smile consultation at Riviere Dental', pages: 2, calendarId: smile.id }, 'Sam choosing the Calendar that charges for a complimentary consultation');
      expect.equal((await framedBy(h, expect, chosen.project)).get('/'), [smile.name], 'the Calendar Sam chose is framed');
      expect.ok(chosen.notes.some((n) => FREE_NOTE.test(n) && n.includes(`"${smile.name}"`) && n.includes('£45.00')), `and "complimentary" is a free offer, noted with its price: ${JSON.stringify(chosen.notes)}`);
    } finally {
      drain(h);
    }
  },

  "with a free Calendar too, a free offer frames a free one whatever the model picked, and another Sub-account's Calendars are never offered": async ({ h, expect }) => {
    await funded(h, expect);
    const checkUp = await calendar(h, expect, 'Dental check-up');
    const orchard = await calendar(h, expect, 'Orchard tour', {}, { subAccount: 'Birch' });
    const listed = await calendarsOf(h, expect);
    expect.equal(listed.filter((c) => c.payment?.price == null && c.payment?.deposit == null).map((c) => c.name), [checkUp.name], "given one free Calendar among Acme's, the rest charging");
    expect.ok(listed.some((c) => c.name === 'Smile consultation'), "and 'Smile consultation', which charges");
    try {
      answers(h, 'Riviere Dental', TWO, 'Smile consultation');
      const free = await drafted(h, expect, { prompt: 'A 2-step funnel booking a free check-up at Riviere Dental, a dental practice in Lyon', pages: 2 }, 'Sam asking for a funnel booking a free check-up');
      expect.equal((await framedBy(h, expect, free.project)).get('/'), [checkUp.name], 'the booking step frames the free Calendar, not the one the model picked');
      expect.equal(free.notes.filter((n) => FREE_NOTE.test(n)), [], 'and no note says it charges');
      expect.ok(/"Dental check-up" \(30 min, free\)/.test(free.outline), `the outline was told which Calendar is free: ${free.outline.slice(0, 900)}`);
      expect.ok(!free.outline.includes(orchard.name), "the outline was never told Birch's Calendar");
      const since = mark(h);
      refused(expect, await call(rest(h, USER), S.ProjectGenerate, { type: 'funnel', prompt: 'A 2-step funnel booking a free tour', pages: 2, calendarId: orchard.id, confirm: true }), 'invalid_input', "drafting on Birch's Calendar from Acme");
      expect.equal(sent(h, since).length, 0, 'and the AI is asked nothing for it');
    } finally {
      drain(h);
    }
  },

  'a paid session whose description only holds the word free keeps the Calendar the model picked': async ({ h, expect }): Promise<Booked> => {
    await funded(h, expect);
    const listed = await calendarsOf(h, expect);
    expect.ok(listed.some((c) => c.name === 'Dental check-up' && c.payment?.price == null) && listed.some((c) => c.name === 'Whitening session' && c.payment?.price != null), "given Acme's free 'Dental check-up' and its 'Whitening session', which charges");
    try {
      answers(h, 'Riviere Dental', TWO, 'Whitening session');
      const made = await drafted(h, expect, { prompt: 'A 2-step funnel booking a paid whitening session at Riviere Dental; visitors should feel free to ask questions first', pages: 2 }, 'Sam asking for a funnel booking a paid whitening session');
      const framed = (await framedBy(h, expect, made.project)).get('/') ?? [];
      expect.equal(framed.length, 1, `the booking step frames one Calendar (${JSON.stringify(framed)})`);
      return { framed: framed[0] ?? null, notes: made.notes };
    } finally {
      drain(h);
    }
  },

  'a funnel that books plans 3 steps unless told, the booking on a step of its own; an explicit count is kept': async ({ h, expect }): Promise<Quotes> => {
    await funded(h, expect);
    const quote = async (prompt: string, pages?: number) => {
      const since = mark(h);
      const answered = await done(expect, rest(h, USER), S.ProjectGenerate, { type: 'funnel' as const, prompt, ...(pages === undefined ? {} : { pages }) }, `the most "${prompt}" costs`);
      expect.equal([answered.project, answered.generation, sent(h, since).length], [null, null, 0], 'the cost alone makes nothing and asks the AI nothing');
      return answered.cost.amountMicros;
    };
    const BOOKS = 'A funnel booking a free check-up at Riviere Dental, a dental practice in Lyon';
    const GUIDE = 'A funnel giving away a guide, "10 ways to cut your energy bill", from Verdant Energy Advice';
    const two = await quote(GUIDE, 2);
    const three = await quote(GUIDE, 3);
    expect.ok(three > two, `given 3 steps cost more than 2 (${two}, ${three})`);
    expect.equal(await quote(GUIDE), two, 'a funnel that books nothing plans 2 steps');
    expect.equal(await quote(BOOKS), three, 'a funnel that books plans 3 steps');
    expect.equal([await quote(BOOKS, 2), await quote(BOOKS, 4)], [two, await quote(GUIDE, 4)], 'and an explicit count is what is planned, booking or not');

    const checkUp = (await calendarsOf(h, expect)).find((c) => c.name === 'Dental check-up');
    if (!checkUp) throw new Error("Acme's 'Dental check-up' Calendar is gone");
    try {
      answers(h, 'Riviere Dental', THREE);
      const made = await drafted(h, expect, { prompt: BOOKS, calendarId: checkUp.id }, 'Sam asking for a booking funnel, naming no count');
      expect.ok(/Plan a 3-page funnel/.test(made.outline) && /exactly 3 pages/.test(made.outline) && /booking on a step of its own/.test(made.outline), `the outline is asked for 3 steps, the booking on its own: ${made.outline.slice(0, 700)}`);
      expect.equal(made.project.pages.map((p) => p.path), ['/', '/book', '/thank-you'], 'the funnel has the 3 steps planned');
      const framed = await framedBy(h, expect, made.project);
      expect.equal([framed.get('/'), framed.get('/book'), framed.get('/thank-you')], [[], [checkUp.name], []], 'the Calendar is framed on the booking step alone');
      const first = (await bodies(h, expect, made.project)).get('/') ?? [];
      expect.ok(everyNode(first).some((n) => n.type === 'form'), 'and the first step, the opt-in, holds its form');

      answers(h, 'Riviere Dental', TWO);
      const kept = await drafted(h, expect, { prompt: BOOKS, pages: 2, calendarId: checkUp.id }, 'Sam asking for a 2-step booking funnel');
      expect.ok(/Plan a 2-page funnel/.test(kept.outline) && /exactly 2 pages/.test(kept.outline), `asked for 2, the outline plans 2: ${kept.outline.slice(0, 300)}`);
      expect.equal(kept.project.pages.map((p) => p.path), ['/', '/thank-you'], 'and the funnel has 2 steps');
    } finally {
      drain(h);
    }
    return { two, three, ebook: await quote('A funnel giving away a free e-book on sourdough baking from Levain Bakery') };
  },

  "a provider's own words reach no refusal: a model with no answer, a request turned down and a failed web search say it in ours": async ({ h, expect }) => {
    await funded(h, expect);
    const draft = () => call(rest(h, USER), AI.TextDraft, { action: 'draft', brief: 'A short welcome for new patients of Riviere Dental.' });
    let restore = providerFails(h, ['text'], 'unavailable');
    try {
      const none = await draft();
      expect.equal(none.ok ? null : [none.error.code, none.error.message], ['internal', NO_ANSWER], 'a model that answers in no region is refused in our words alone');
      expect.equal(leaked(JSON.stringify(none)), [], "and nothing of the refusal holds the provider's words");
    } finally {
      restore();
    }
    restore = providerFails(h, ['text'], 'rejected');
    try {
      const down = await draft();
      expect.equal(down.ok ? null : [down.error.code, down.error.message], ['invalid_input', TURNED_DOWN], 'a request the provider turns down is refused in our words alone');
      expect.equal(leaked(JSON.stringify(down)), [], "and nothing of the refusal holds the provider's words");
    } finally {
      restore();
    }
    restore = searchFails(h);
    try {
      script(h, [{ tool: AI.WebSearch.name, input: { query: 'dentists in Lyon open on Saturdays' } }, { text: 'The search failed; please try again later.' }]);
      const asked = await ask(h, expect, 'Which dentists in Lyon open on Saturdays?');
      const tried = callsOf(asked, AI.WebSearch.name)[0];
      expect.equal([tried?.ok, tried?.error?.code, tried?.error?.message], [false, 'internal', SEARCH_FAILED], 'a failed web search is refused in our words alone');
      expect.equal(leaked(JSON.stringify(tried ?? null)), [], "and nothing of the search's refusal holds the provider's words");
    } finally {
      restore();
    }
    script(h, [{ text: 'Welcome to Riviere Dental.' }]);
    expect.ok((await draft()).ok, 'and a draft is answered once the provider answers');
  },

  "a draft the provider fails says so in our words: its stopped words, its Notification and its note of pictures not made hold none of the provider's": async ({ h, expect }) => {
    await funded(h, expect);
    const website = (business: string, pages: number) => ({ type: 'website' as const, prompt: `A ${pages}-page website for ${business}, a family plumber in Lyon`, pages, confirm: true });

    let restore = providerFails(h, ['text'], 'unavailable');
    try {
      const asked = await done(expect, rest(h, USER), S.ProjectGenerate, website('Lefebvre Plumbing', 2), "Sam drafting Lefebvre Plumbing's website");
      const id = asked.generation?.id ?? '';
      expect.equal(asked.generation?.status, 'running', 'given a draft whose first ask failed, going on in the background');
      const stopped = await ended(h, expect, id, 'the draft the provider fails each time');
      try {
        expect.equal(stopped.status, 'failed', 'it stops once its tries are used');
        expect.ok(/could not answer/.test(stopped.error ?? ''), `saying in our words that AI could not answer: ${stopped.error ?? ''}`);
        expect.equal(leaked(shownBy(stopped)), [], `nothing the stopped draft shows holds the provider's words: ${shownBy(stopped)}`);
        const told = await notifiedOf(h, expect, ['Lefebvre Plumbing', 'stopped'], 'the draft stopping');
        expect.equal(leaked(`${told.title} ${told.body}`), [], `nor does Sam's Notification: ${told.title}: ${told.body}`);
      } finally {
        await call(rest(h, USER), S.GenerationDiscard, { id }).catch(() => undefined);
      }
    } finally {
      restore();
    }

    restore = providerFails(h, ['text'], 'rejected');
    try {
      const outcome = await call(rest(h, USER), S.ProjectGenerate, website('Girard Plumbing', 2));
      if (outcome.ok) {
        const g = (outcome.data as Out<typeof S.ProjectGenerate>).generation;
        const end = g === null ? null : g.status === 'running' ? await ended(h, expect, g.id, 'the draft the provider turns down') : g;
        expect.equal(end?.status, 'failed', 'a draft the provider turns down stops');
        expect.equal(leaked(shownBy(end)), [], `nothing the stopped draft shows holds the provider's words: ${shownBy(end)}`);
        if (g !== null) await call(rest(h, USER), S.GenerationDiscard, { id: g.id }).catch(() => undefined);
      } else {
        expect.equal(leaked(outcome.error.message), [], `the refusal of a draft the provider turns down holds none of its words: ${outcome.error.message}`);
      }
    } finally {
      restore();
    }

    restore = providerFails(h, ['image'], 'unavailable');
    try {
      const home: Planned = { path: '/', title: 'Home', kind: 'home' };
      answers(h, 'Colin Plumbing', [home]);
      const asked = await done(expect, rest(h, USER), S.ProjectGenerate, { ...website('Colin Plumbing', 1), prompt: 'A 1-page website for Colin Plumbing, a family plumber in Lyon, with photos' }, "Sam drafting Colin Plumbing's pictured website");
      const g = asked.generation;
      if (g === null) throw new Error(`the pictured draft answered no generation: ${JSON.stringify(asked)}`);
      const end = g.status === 'running' ? await ended(h, expect, g.id, 'the pictured draft whose pictures fail') : g;
      expect.equal([end.status, end.error], ['done', null], 'the draft is delivered without its pictures');
      expect.equal(end.notes.filter((n) => /[Pp]icture/.test(n)), ['2 of 2 pictures could not be made: the picture service was busy. Add one in the editor or retry.'], 'its note says how many pictures were not made, in plain words');
      expect.equal(leaked(shownBy(end)), [], `nothing the delivered draft shows holds the provider's words: ${shownBy(end)}`);
      const told = await notifiedOf(h, expect, ['Colin Plumbing', 'needs your input'], 'the draft being done with pictures to add');
      expect.equal(leaked(`${told.title} ${told.body}`), [], `nor does Sam's Notification: ${told.title}: ${told.body}`);

      const PLAIN = "Pictures couldn't be made just now (2 of 4); add one in the editor or retry.";
      const BLANKS = 'Fill the 1 placeholder in square brackets (a phone number, a date) before you publish.';
      const old = [`2 of 4 pictures could not be made (AI could not answer just now (${PROVIDER_SAID})); their sections show without one. Add a picture in the editor.`, BLANKS];
      const rewritten = await h.pools.admin.query("UPDATE sites_generations SET state = jsonb_set(state, '{notes}', $2::jsonb) WHERE id = $1", [end.id, JSON.stringify(old)]);
      expect.equal(rewritten.rowCount, 1, "given the draft's row holding the old note, the provider's error inside it");
      if (end.projectId === null) throw new Error('the delivered draft has no project');
      const got = await read(h, expect, end.id);
      const inList = (await done(expect, rest(h, USER), S.GenerationList, {}, 'Sam opening the projects list')).generations.find((x) => x.id === end.id);
      const editor = await openEditor(h, expect, await getProject(h, expect, end.projectId));
      try {
        const followed = (await done(expect, editorDriver(h, editor.token), S.EditorGeneration, { projectId: end.projectId }, "the editor following its project's draft")).generation;
        expect.equal([got.notes, inList?.notes, followed?.id === end.id ? followed.notes : null], [[PLAIN, BLANKS], [PLAIN, BLANKS], [PLAIN, BLANKS]], 'read, listed and followed in the editor, the old note reads in plain words and the other note as it was');
        expect.equal(leaked([shownBy(got), shownBy(inList), shownBy(followed)].join(' ')), [], "and none of the three holds the provider's words");
      } finally {
        await call(rest(h, USER), S.EditorClose, { token: editor.token }).catch(() => undefined);
      }
      const kept = (await h.pools.admin.query<{ notes: string[] }>("SELECT state->'notes' AS notes FROM sites_generations WHERE id = $1", [end.id])).rows[0]?.notes;
      expect.equal(kept, old, 'while the row keeps what it held: reading rewrites nothing');
    } finally {
      restore();
      drain(h);
    }
  },
} satisfies AttackChecks;
