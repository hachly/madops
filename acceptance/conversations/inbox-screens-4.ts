// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import { CAST_SENDER, funded, sender } from '../_support/email.ts';
import { fake } from '../_support/fakes.ts';
import { script, smsAgent } from '../_support/live-agents.ts';
import { USER, V, channelAccount, fresh, numberOf, smsTo, textIn, texted, waitFor, type Conversation } from '../_support/messaging.ts';
import { ADMIN, done, poll, rest } from '../_support/steps.ts';
import { triggerLink } from '../marketing/trigger-links-support.ts';
import { person } from './people.ts';

const WAIT = 20_000;
const MINUTE = 60_000;
type Locator = ReturnType<BrowserPage['locator']>;

async function opened(h: Harness, who: string, where: string, before?: (page: BrowserPage) => Promise<void>): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: 'Acme' });
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.clock.setFixedTime(h.clock.now());
  if (before) await before(page);
  await page.goto(browser.path('Acme', where));
  return page;
}

async function closing(...pages: (BrowserPage | undefined)[]): Promise<void> {
  for (const page of pages) {
    await page?.unrouteAll({ behavior: 'ignoreErrors' }).catch(() => undefined);
    await page?.context().close().catch(() => undefined);
  }
}

async function holdingStaff(page: BrowserPage): Promise<{ open: () => void; asked: () => number }> {
  let open = (): void => undefined;
  const gate = new Promise<void>((resolve) => {
    open = resolve;
  });
  let asked = 0;
  await page.route(
    (url) => url.pathname === '/api/users/list',
    async (route) => {
      asked++;
      await gate;
      await route.continue();
    },
  );
  return { open: () => open(), asked: () => asked };
}

const WATCH_PLACEHOLDER = `(() => {
  const seen = [];
  globalThis.__placeholderSeen = seen;
  const look = () => {
    const table = document.querySelector('[data-testid="analytics-responders"]');
    const text = table ? (table.textContent || '') : '';
    if (text.includes('Another User') && !seen.includes(text)) seen.push(text);
  };
  new MutationObserver(look).observe(document, { subtree: true, childList: true, characterData: true });
})();`;

const visible = (l: Locator, ms = WAIT): Promise<boolean> => l.waitFor({ state: 'visible', timeout: ms }).then(() => true, () => false);

async function pageText(page: BrowserPage): Promise<string> {
  return JSON.stringify((await page.locator('body').innerText().catch(() => '')).replace(/\s+/g, ' ').slice(0, 900));
}

function rowOf(page: BrowserPage, conversationId: string): Locator {
  return page.locator('li').filter({ has: page.locator(`a[data-testid="conversation-row"][href$="/conversations/${conversationId}"]`) });
}

async function raw<T>(h: Harness, expect: Expect, who: string, tool: string, input: Record<string, unknown>, what: string): Promise<T> {
  return expect.done<T>(await rest(h, who).call(tool, input), what);
}

async function figure(page: BrowserPage, label: string): Promise<string> {
  return page.getByText(label, { exact: true }).first().evaluate((el) => {
    let node = el as unknown as { textContent: string | null; parentElement: unknown } | null;
    const own = (node?.textContent ?? '').trim();
    while (node && (node.textContent ?? '').trim() === own) node = node.parentElement as typeof node;
    return (node?.textContent ?? '').replace(/\s+/g, ' ').trim();
  });
}

interface Report {
  targetMinutes: number | null;
  waits: number;
  answered: number;
  stillWaiting: number;
  withinTarget: number;
  breached: number;
  medianSeconds: number | null;
  averageSeconds: number | null;
  byResponder: { authorKind: string; authorId: string; answered: number }[];
  byChannel: { channel: string; waits: number }[];
  byDay: { day: string; waits: number }[];
}

function report(h: Harness, expect: Expect, days: number): Promise<Report> {
  const now = h.clock.now();
  return raw<Report>(h, expect, USER, 'conversations.response-report', { from: new Date(now - days * 86_400_000).toISOString(), to: new Date(now).toISOString() }, 'the response report');
}

async function analyticsEmpty(h: Harness, expect: Expect): Promise<void> {
  const r = await report(h, expect, 7);
  expect.equal({ target: r.targetMinutes, waits: r.waits }, { target: null, waits: 0 }, 'the harness starts with no SLA target and no wait');
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, 'conversations/analytics');
    expect.ok(await visible(page.getByTestId('inbox-analytics')), `Conversations › Analytics opens: ${await pageText(page)}`);
    const notice = page.getByTestId('analytics-no-target');
    expect.ok(await visible(notice, 10_000), `with no target set it says so: ${await pageText(page)}`);
    expect.ok(await visible(page.getByTestId('analytics-empty'), 5_000), 'with no wait it shows its empty state');
    for (const p of [30, 90, 7]) {
      await page.getByTestId(`analytics-period-${String(p)}`).click();
      expect.equal(await page.getByTestId(`analytics-period-${String(p)}`).getAttribute('aria-pressed'), 'true', `the ${String(p)} days period is chosen`);
    }
    await notice.getByRole('link').click();
    await page.waitForURL(/\/settings\/ticket-sla$/, { timeout: 15_000 }).catch(() => undefined);
    expect.ok(/\/settings\/ticket-sla$/.test(new URL(page.url()).pathname), `the notice's link opens Settings › Ticket SLA: ${page.url()}`);
    expect.ok(await visible(page.getByTestId('sla-conversation'), 10_000), 'where the target is set');
    const tab = page.getByTestId('module-tab-money-conversation-report');
    await page.goto((await h.browser()).path('Acme', 'reporting'));
    const shown = await visible(tab, 5_000) || (await page.getByTestId('module-tab-more').click().then(() => visible(page?.getByTestId('module-page-money-conversation-report') as Locator, 5_000), () => false));
    expect.ok(shown, `Reporting's tab row offers the Conversation report: '${await page.getByTestId('module-header').innerText().catch(() => '')}'`);
    await page.goto((await h.browser()).path('Acme', 'conversations'));
    expect.ok(!(await visible(page.getByTestId('module-tab-conversations-analytics'), 2_000)), `the Conversations tab row keeps to conversation work: '${await page.getByTestId('module-header').innerText().catch(() => '')}'`);
  } finally {
    await closing(page);
  }
}

interface Timeline {
  ada: Conversation;
  bob: Conversation;
  cy: Conversation;
  answered: Conversation;
}
const timelines = new WeakMap<Harness, Timeline>();

async function slaSettings(h: Harness, expect: Expect): Promise<void> {
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, ADMIN, 'settings/ticket-sla');
    const overdue = page.getByTestId('sla-conversation');
    expect.ok(await visible(overdue), `Settings › Ticket SLA shows the conversation target: ${await pageText(page)}`);
    await overdue.fill('60');
    await page.getByTestId('sla-due-soon').fill('10');
    await page.getByTestId('sla-channel-sms').fill('30');
    const automation = page.getByTestId('sla-count-automation');
    const ai = page.getByTestId('sla-count-ai');
    const before = { automation: await automation.getAttribute('aria-checked'), ai: await ai.getAttribute('aria-checked') };
    expect.equal(before, { automation: 'false', ai: 'true' }, 'by default a workflow\'s message does not stop the clock and an AI agent\'s does');
    await automation.click();
    await page.getByTestId('sla-save').click();
    await page.waitForTimeout(1_000);
    expect.equal(await page.getByTestId('sla-problem').count(), 0, `the save is taken: ${await pageText(page)}`);
    await page.reload();
    await overdue.waitFor({ state: 'visible', timeout: WAIT });
    expect.equal(
      { overdue: await overdue.inputValue(), dueSoon: await page.getByTestId('sla-due-soon').inputValue(), sms: await page.getByTestId('sla-channel-sms').inputValue(), automation: await automation.getAttribute('aria-checked'), ai: await ai.getAttribute('aria-checked') },
      { overdue: '60', dueSoon: '10', sms: '30', automation: 'true', ai: 'true' },
      'after a reload the targets and switches are as saved',
    );
  } finally {
    await closing(page);
  }
  const policy = await raw<Record<string, unknown>>(h, expect, ADMIN, 'sla-policies.get', {}, 'reading the SLA policy');
  expect.equal(
    { overdue: policy['conversationResponseMinutes'], dueSoon: policy['conversationDueSoonMinutes'], channels: policy['conversationChannelMinutes'], automation: policy['countAutomation'], ai: policy['countAi'] },
    { overdue: 60, dueSoon: 10, channels: { sms: 30 }, automation: true, ai: true },
    'sla-policies.get answers what the form saved',
  );
}

async function marks(h: Harness, expect: Expect, ids: string[]): Promise<Record<string, unknown>> {
  const list = await raw<{ conversations: { id: string; sla?: string }[] }>(h, expect, USER, 'conversations.list', { limit: 100 }, 'the inbox');
  return Object.fromEntries(ids.map((id) => [id, list.conversations.find((c) => c.id === id)?.sla ?? 'missing']));
}

async function badge(page: BrowserPage, id: string): Promise<{ sla: string | null; text: string } | null> {
  const found = await rowOf(page, id).getByTestId('sla-badge').evaluateAll((els) =>
    els.map((el) => {
      const e = el as unknown as { getAttribute(n: string): string | null; innerText: string };
      return { sla: e.getAttribute('data-sla'), text: e.innerText.trim() };
    }),
  );
  if (found.length > 1) throw new Error(`conversation ${id} shows ${String(found.length)} SLA badges: ${JSON.stringify(found)}`);
  return found[0] ?? null;
}

async function slaBadges(h: Harness, expect: Expect): Promise<void> {
  await slaSettings(h, expect);
  await channelAccount(h, expect, 'Acme main number');
  const a = await person(h, expect, 'Ada Lovelace');
  const b = await person(h, expect, 'Bob');
  const c = await person(h, expect, 'Cy');
  const d = await person(h, expect, 'Ada L.');
  const ada = (await texted(h, expect, a, fresh('Is my sofa delivered today'))).conversation;
  const answered = (await texted(h, expect, d, fresh('Thanks for the quick help'))).conversation;
  await done(expect, rest(h, USER), V.Send, { conversationId: answered.id, body: 'You are welcome!' }, 'Sam answers Ada L. at once');
  await h.clock.advance(12 * MINUTE);
  const bob = (await texted(h, expect, b, fresh('Can I change the colour'))).conversation;
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, 'conversations');
    expect.ok(await visible(rowOf(page, ada.id)), `Ada's conversation is listed: ${await pageText(page)}`);
    await page.waitForTimeout(500);
    expect.equal(await badge(page, ada.id), { sla: 'due-soon', text: 'Due soon · 12m' }, 'after 12 minutes Ada\'s text is due soon');
    expect.equal(await badge(page, bob.id), null, 'Bob, who just wrote, shows no mark');
    expect.equal(await badge(page, answered.id), null, 'Ada L., who was answered, shows no mark');
  } finally {
    await closing(page);
  }
  await h.clock.advance(23 * MINUTE);
  const cy = (await texted(h, expect, c, fresh('Do you sell cushions'))).conversation;
  await h.clock.advance(1 * MINUTE);
  timelines.set(h, { ada, bob, cy, answered });
  expect.equal(await marks(h, expect, [ada.id, bob.id, cy.id, answered.id]), { [ada.id]: 'overdue', [bob.id]: 'due-soon', [cy.id]: 'within', [answered.id]: 'none' }, 'conversations.list marks them: Ada overdue by the texts\' 30 minutes, Bob due soon, Cy within, Ada L. not waiting');
  try {
    page = await opened(h, USER, 'conversations');
    expect.ok(await visible(rowOf(page, ada.id)), 'the list shows');
    await page.waitForTimeout(500);
    expect.equal(
      { ada: await badge(page, ada.id), bob: await badge(page, bob.id), cy: await badge(page, cy.id) },
      { ada: { sla: 'overdue', text: 'Overdue · 36m' }, bob: { sla: 'due-soon', text: 'Due soon · 24m' }, cy: null },
      'at 36 minutes Ada is overdue (texts\' own 30-minute target, not the common 60), Bob due soon at 24, Cy unmarked at 1',
    );
    await rowOf(page, ada.id).locator('a[data-testid="conversation-row"]').click();
    await page.getByTestId('composer-body').fill('Your sofa arrives at 3pm today.');
    await page.getByTestId('composer-send').click({ timeout: 10_000 });
    await waitFor(h, expect, a.id, (m) => m.direction === 'outbound' && m.body.includes('arrives at 3pm'), 'the answer in the conversation');
    const sentAt = Date.now();
    const gone = await poll(async () => ((await badge(page as BrowserPage, ada.id)) === null ? true : null), 'Ada\'s mark to go', 30_000).catch(() => false);
    expect.ok(gone, `once Sam answers, Ada's row shows no mark within 30 s: ${JSON.stringify(await badge(page, ada.id))}`);
    console.log(`SLA mark gone ${String(Date.now() - sentAt)} ms after the answer was sent`);
    expect.equal((await marks(h, expect, [ada.id]))[ada.id], 'none', 'and conversations.list marks her none');
  } finally {
    await closing(page);
  }
}

async function slaFilterAndSort(h: Harness, expect: Expect): Promise<void> {
  const t = timelines.get(h);
  if (!t) throw new Error('the SLA timeline did not run first');
  const ours = [t.ada.id, t.bob.id, t.cy.id, t.answered.id];
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, 'conversations');
    expect.ok(await visible(rowOf(page, t.bob.id)), `the list shows: ${await pageText(page)}`);
    const words = { waiting: 'Waiting on a reply', 'due-soon': 'SLA due soon', overdue: 'SLA overdue' } as const;
    const seen: Record<string, { ui: string[]; api: string[] }> = {};
    for (const sla of ['waiting', 'due-soon', 'overdue'] as const) {
      if (!(await page.getByRole('dialog', { name: 'Filters' }).isVisible().catch(() => false))) await page.getByTestId('inbox-filters').click();
      await page.getByTestId('filter-sla').click();
      await page.getByRole('option', { name: words[sla], exact: true }).click({ timeout: 10_000 });
      await page.keyboard.press('Escape');
      await page.waitForTimeout(1_500);
      const api = (await raw<{ conversations: { id: string }[] }>(h, expect, USER, 'conversations.list', { filter: { sla }, limit: 100 }, `the list filtered ${sla}`)).conversations.map((c) => c.id).filter((id) => ours.includes(id)).sort();
      const ui: string[] = [];
      for (const id of ours) if ((await rowOf(page, id).count()) > 0) ui.push(id);
      seen[sla] = { ui: ui.sort(), api };
    }
    const name = (id: string) => (id === t.ada.id ? 'Ada' : id === t.bob.id ? 'Bob' : id === t.cy.id ? 'Cy' : id === t.answered.id ? 'Ada L.' : id);
    const named = Object.fromEntries(Object.entries(seen).map(([k, v]) => [k, { ui: v.ui.map(name), api: v.api.map(name) }]));
    for (const [sla, v] of Object.entries(seen)) expect.equal(v.ui, v.api, `filtered '${sla}', the list shows exactly what conversations.list answers: ${JSON.stringify(named)}`);
    expect.equal(
      { waiting: (seen['waiting']?.ui ?? []).map(name).sort(), dueSoon: (seen['due-soon']?.ui ?? []).map(name), overdue: (seen['overdue']?.ui ?? []).map(name) },
      { waiting: ['Bob', 'Cy'], dueSoon: ['Bob'], overdue: [] },
      `Waiting on a reply lists Bob and Cy (not the answered Ada and Ada L.), SLA due soon Bob alone, SLA overdue nobody now Ada is answered: ${JSON.stringify(named)}`,
    );

    if (!(await page.getByRole('dialog', { name: 'Filters' }).isVisible().catch(() => false))) await page.getByTestId('inbox-filters').click();
    await page.getByTestId('filter-sla').click();
    await page.getByRole('option').first().click({ timeout: 10_000 });
    await page.keyboard.press('Escape');
    await page.getByTestId('inbox-sort').click();
    await page.getByTestId('sort-waiting').click({ timeout: 10_000 });
    await page.waitForTimeout(1_500);
    const order = await page.locator('a[data-testid="conversation-row"]').evaluateAll((as) => as.map((a) => (a as unknown as { getAttribute(n: string): string | null }).getAttribute('href') ?? ''));
    const at = (id: string) => order.findIndex((href) => href.endsWith(`/conversations/${id}`));
    expect.ok(at(t.bob.id) >= 0 && at(t.cy.id) >= 0 && at(t.bob.id) < at(t.cy.id), `Waiting longest puts Bob (waiting 24m and more) before Cy (1m): places ${at(t.bob.id)} and ${at(t.cy.id)}`);
    const api = (await raw<{ conversations: { id: string }[] }>(h, expect, USER, 'conversations.list', { sort: 'waiting', limit: 100 }, 'the list sorted waiting')).conversations.map((c) => c.id);
    const uiOrder = order.map((href) => href.split('/').pop() ?? '');
    expect.equal(uiOrder.slice(0, api.length), api.slice(0, uiOrder.length), 'the list shows the order conversations.list answers for Waiting longest');
  } finally {
    await closing(page);
  }
}

async function analyticsFigures(h: Harness, expect: Expect): Promise<void> {
  const r = await report(h, expect, 7);
  expect.ok(r.targetMinutes !== null && r.waits >= 3 && r.answered >= 1, `the report has the target and the timeline's waits: ${JSON.stringify(r).slice(0, 400)}`);
  const minutes = (s: number | null) => (s === null ? '—' : s < 60 ? `${String(Math.round(s))}s` : s / 60 < 60 ? `${String(Math.floor(s / 60))}m` : `${String(Math.floor(s / 3600))}h ${String(Math.floor(s / 60) % 60)}m`);
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, 'conversations/analytics');
    expect.ok(await visible(page.getByTestId('analytics-responders')), `Analytics shows its tables: ${await pageText(page)}`);
    expect.equal(await page.getByTestId('analytics-no-target').count(), 0, 'with a target set there is no notice');
    const got = {
      median: await figure(page, 'Median first response'),
      average: await figure(page, 'Average first response'),
      within: await figure(page, 'Answered on time'),
      breached: await figure(page, 'Breached'),
      waiting: await figure(page, 'Still waiting'),
    };
    const pct = r.waits === 0 ? '—' : `${String(Math.round((r.withinTarget / r.waits) * 100))}%`;
    expect.ok(got.median.includes(minutes(r.medianSeconds)), `the median reads ${minutes(r.medianSeconds)}: '${got.median}'`);
    expect.ok(got.average.includes(minutes(r.averageSeconds)), `the average reads ${minutes(r.averageSeconds)}: '${got.average}'`);
    expect.ok(got.within.includes(pct), `answered on time reads ${pct}: '${got.within}'`);
    expect.ok(got.breached.includes(String(r.breached)), `breached reads ${String(r.breached)}: '${got.breached}'`);
    expect.ok(got.waiting.includes(String(r.stillWaiting)), `still waiting reads ${String(r.stillWaiting)}: '${got.waiting}'`);
    const responders = (await page.getByTestId('analytics-responders').innerText()).replace(/\s+/g, ' ');
    expect.ok(/\bYou\b/.test(responders), `the responders table names Sam, to himself "You": '${responders}'`);
    const channels = (await page.getByTestId('analytics-channels').innerText()).replace(/\s+/g, ' ');
    expect.ok(/SMS|Text/.test(channels), `the channels table has the texts: '${channels}'`);
    expect.equal(await page.getByTestId('analytics-days').locator('tbody tr').count(), r.byDay.length, 'one row per day the report has');
  } finally {
    await closing(page);
  }
}

async function triggerLinks(h: Harness, expect: Expect): Promise<void> {
  const link = await triggerLink(h, expect, 'Spring menu');
  await channelAccount(h, expect, 'Acme main number');
  const a = await person(h, expect, 'Bob');
  const sms = (await texted(h, expect, a, fresh('Do you have a menu'))).conversation;
  await sender(h, expect);
  const e = await person(h, expect, 'Cy', true);
  const emailed = await done(expect, rest(h, USER), V.Send, { contactId: e.id, channel: 'email', from: CAST_SENDER, subject: fresh('Our menu'), body: 'Thanks for asking.' }, 'Sam emails Cy');
  const pages: BrowserPage[] = [];
  try {
    const list = await opened(h, USER, 'conversations/trigger-links');
    pages.push(list);
    const shown = list.getByTestId('trigger-links');
    expect.ok(await visible(shown), `Conversations › Trigger Links opens the list: ${await pageText(list)}`);
    expect.ok(await visible(shown.getByText(link.name).first(), 10_000), `it lists '${link.name}': ${JSON.stringify(await shown.innerText())}`);

    const page = await opened(h, USER, `conversations/${sms.id}`);
    pages.push(page);
    const box = page.getByTestId('composer-body');
    expect.ok(await visible(box), 'the SMS reply box shows');
    await page.getByTestId('trigger-link-open').click({ timeout: 10_000 });
    await page.getByTestId('trigger-link-option').filter({ hasText: link.name }).click({ timeout: 10_000 });
    expect.equal(await box.inputValue(), `${link.name}: ${link.shortUrl}`, 'in a text the link goes in as "Name: address"');
    const mark = h.fakes.sms.sent.length;
    await page.getByTestId('composer-send').click({ timeout: 10_000 });
    const got = await poll(async () => smsTo(h, mark, a.phone ?? '')[0] ?? null, 'the text at the fake provider', 30_000);
    const code = new URL(link.shortUrl).pathname;
    const own = got.body.split(/\s+/).find((w) => w.includes(code)) ?? '';
    expect.ok(own.startsWith(link.shortUrl) && own !== link.shortUrl, `the text holds Bob's own /go/ address, not the shared one: ${got.body}`);

    const mail = await opened(h, USER, `conversations/${emailed.conversationId}`);
    pages.push(mail);
    const editor = mail.locator('[data-testid="composer-body"][data-editor="email"]');
    expect.ok(await visible(editor), 'the email editor shows');
    await editor.click();
    await mail.keyboard.type('See our ');
    await mail.getByTestId('trigger-link-open').click({ timeout: 10_000 });
    await mail.getByTestId('trigger-link-option').filter({ hasText: link.name }).click({ timeout: 10_000 });
    const anchors = await editor.locator('a').evaluateAll((as) => as.map((x) => ({ href: (x as unknown as { getAttribute(n: string): string | null }).getAttribute('href') ?? '', text: (x as unknown as { textContent: string | null }).textContent ?? '' })));
    expect.equal(anchors, [{ href: link.shortUrl, text: link.name }], 'in an email the name links to the link');
    await mail.getByPlaceholder('Subject').fill('Our spring menu');
    const emark = fake(h, 'email').sent.length;
    await mail.getByTestId('composer-send').click({ timeout: 10_000 });
    const sent = await poll(async () => fake(h, 'email').sent.slice(emark).find((m) => m.to.includes(e.email ?? '')) ?? null, 'the email at the fake provider', 30_000);
    const hrefs = [...(sent.html ?? '').matchAll(/href="([^"]+)"/g)].map((m) => m[1] ?? '');
    const mine = hrefs.find((u) => u.includes(code)) ?? '';
    expect.ok(mine.startsWith(link.shortUrl) && mine !== link.shortUrl, `the email links Cy's own /go/ address, not the shared one: ${JSON.stringify(hrefs)}`);
    expect.ok((sent.html ?? '').includes(`>${link.name}</a>`), 'under the link\'s name');
  } finally {
    await closing(...pages);
  }
}

async function plainTextLists(h: Harness, expect: Expect): Promise<void> {
  await sender(h, expect);
  const c = await person(h, expect, 'Ada L.', true);
  const emailed = await done(expect, rest(h, USER), V.Send, { contactId: c.id, channel: 'email', from: CAST_SENDER, subject: fresh('Your fitting'), body: 'Thanks for booking.' }, 'Sam emails Ada L.');
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, `conversations/${emailed.conversationId}`);
    const editor = page.locator('[data-testid="composer-body"][data-editor="email"]');
    expect.ok(await visible(editor), `the email editor shows: ${await pageText(page)}`);
    await page.getByPlaceholder('Subject').fill('What to expect');
    await editor.click();
    await page.keyboard.type('Before the fitting:');
    await page.keyboard.press('Enter');
    await page.getByTestId('format-bullets').click();
    await page.keyboard.type('Clear the hallway');
    await page.keyboard.press('Enter');
    await page.keyboard.type('Park off the drive');
    await page.keyboard.press('Enter');
    await page.keyboard.press('Enter');
    await page.keyboard.type('On the day:');
    await page.keyboard.press('Enter');
    await page.getByTestId('format-numbers').click();
    await page.keyboard.type('We measure');
    await page.keyboard.press('Enter');
    await page.keyboard.type('We fit');
    const mark = fake(h, 'email').sent.length;
    await page.getByTestId('composer-send').click({ timeout: 10_000 });
    const mail = await poll(async () => fake(h, 'email').sent.slice(mark).find((m) => m.to.includes(c.email ?? '')) ?? null, 'the email at the fake provider', 30_000);
    const text = (mail.text ?? '').replace(/\r\n/g, '\n');
    expect.ok(text.includes('- Clear the hallway\n- Park off the drive'), `the bulleted items are "- " lines with no blank line between: ${JSON.stringify(text)}`);
    expect.ok(text.includes('1. We measure\n2. We fit'), `the numbered items are "1. " and "2. " lines with no blank line between: ${JSON.stringify(text)}`);
  } finally {
    await closing(page);
  }
}

async function emailsFoldAsTheyArrive(h: Harness, expect: Expect): Promise<void> {
  await sender(h, expect);
  const c = await person(h, expect, 'Bob', true);
  const email = c.email ?? '';
  const subject = fresh('Your new wardrobe');
  const mark = fake(h, 'email').sent.length;
  const first = await done(expect, rest(h, USER), V.Send, { contactId: c.id, channel: 'email', from: CAST_SENDER, subject, body: 'Your wardrobe is ready.' }, 'Sam emails Bob');
  const out = await poll(async () => fake(h, 'email').sent.slice(mark).find((m) => m.to.includes(email)) ?? null, 'the email at the fake provider', 30_000);
  const replyTo = out.replyTo ?? first.replyTo ?? '';
  const answer = async (words: string) => {
    const result = await fake(h, 'email').receive({ from: email, to: [replyTo], subject: `Re: ${subject}`, text: words, html: `<p>${words}</p>` });
    expect.ok(result.status >= 200 && result.status < 300, `the receiver takes Bob's reply (status ${result.status})`);
    await waitFor(h, expect, c.id, (m) => m.direction === 'inbound' && m.body.includes(words), `Bob's reply '${words}'`, 20_000);
  };
  const one = fresh('Great, can you deliver Monday');
  await answer(one);
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, `conversations/${first.conversationId}`);
    const inbound = page.locator('[data-testid="message"][data-direction="inbound"]');
    expect.ok(await visible(inbound.first().getByTestId('email-body'), 15_000), `Bob's one reply, the newest email, is open: ${await pageText(page)}`);
    const two = fresh('Or Tuesday morning');
    await answer(two);
    expect.ok(await visible(inbound.nth(1), 15_000), 'his second reply shows in the open thread');
    expect.ok(await visible(inbound.nth(1).getByTestId('email-body'), 10_000), 'the new reply opens');
    await page.waitForTimeout(500);
    expect.equal({ frame: await inbound.first().getByTestId('email-body').count(), preview: await inbound.first().getByTestId('email-preview').count() }, { frame: 0, preview: 1 }, 'the first reply, no longer the newest, folds to its preview');

    await inbound.first().getByTestId('email-open').click();
    expect.ok(await visible(inbound.first().getByTestId('email-body'), 10_000), 'Sam opens the first reply');
    await answer(fresh('Either works, thanks'));
    expect.ok(await visible(inbound.nth(2), 15_000), 'a third reply shows');
    await page.waitForTimeout(800);
    expect.equal(await inbound.first().getByTestId('email-body').count(), 1, 'the reply Sam opened stays open');
    expect.equal({ frame: await inbound.nth(1).getByTestId('email-body').count(), preview: await inbound.nth(1).getByTestId('email-preview').count() }, { frame: 0, preview: 1 }, 'the second, which Sam did not open, folds');
    await inbound.first().getByTestId('email-fold').first().click();
    await page.waitForTimeout(300);
    expect.equal({ frame: await inbound.first().getByTestId('email-body').count(), preview: await inbound.first().getByTestId('email-preview').count() }, { frame: 0, preview: 1 }, 'Fold folds the opened reply back');
  } finally {
    await closing(page);
  }
}

async function analyticsAiAgent(h: Harness, expect: Expect): Promise<void> {
  await funded(h, expect);
  await channelAccount(h, expect, 'Acme main number');
  await smsAgent(h, expect);
  const a = await person(h, expect, 'Cy');
  script(h, [{ text: 'We open at 9am every day.' }]);
  const mark = h.fakes.sms.sent.length;
  await textIn(h, expect, { from: a.phone ?? '', to: numberOf('Acme main number'), body: fresh('When do you open') }, 'Cy texts');
  await poll(async () => (smsTo(h, mark, a.phone ?? '').some((m) => m.body.includes('9am')) ? true : null), "the agent's answer at the fake provider", 60_000);
  const r = await report(h, expect, 7);
  expect.ok(r.byResponder.some((x) => x.authorKind === 'live-ai-agent' || x.authorKind === 'workflow-ai-step'), `the report counts the agent's answer: ${JSON.stringify(r.byResponder)}`);
  let page: BrowserPage | undefined;
  const held: { staff?: { open: () => void; asked: () => number } } = {};
  try {
    page = await opened(h, 'Kim', 'conversations/analytics', async (p) => {
      await p.addInitScript({ content: WATCH_PLACEHOLDER });
      held.staff = await holdingStaff(p);
    });
    const staff = held.staff;
    const responders = page.getByTestId('analytics-responders');
    expect.ok(await visible(responders), `Analytics shows its responders: ${await pageText(page)}`);
    expect.ok(await visible(responders.getByText('AI agent')), `the AI agent's row shows while the names are on their way: ${await pageText(page)}`);
    const waiting = (await responders.innerText()).replace(/\s+/g, ' ');
    expect.ok(!waiting.includes('Another User') && !/\bSam\b/.test(waiting), `while the staff list is on its way (${String(staff?.asked() ?? 0)} read(s) held), the responders table shows no name for Sam, never a placeholder: '${waiting}'`);
    staff?.open();
    expect.ok(await visible(responders.getByText(/\bSam\b/)), `once the staff list answers, the responders table names Sam: '${(await responders.innerText()).replace(/\s+/g, ' ')}'`);
    const text = (await responders.innerText()).replace(/\s+/g, ' ');
    expect.ok(text.includes('AI agent') && text.includes('Sam'), `the responders table lists Sam and the AI agent: '${text}'`);
    const seen = await page.evaluate<string[]>('globalThis.__placeholderSeen ?? []');
    expect.equal(seen, [], 'the responders table never showed "Another User" for someone it then named');
  } finally {
    held.staff?.open();
    await closing(page);
  }
}

export const inboxScreens4 = {
  analyticsEmpty,
  slaBadges,
  slaFilterAndSort,
  analyticsFigures,
  triggerLinks,
  plainTextLists,
  emailsFoldAsTheyArrive,
  analyticsAiAgent,
} satisfies Record<string, (h: Harness, expect: Expect) => Promise<void>>;
