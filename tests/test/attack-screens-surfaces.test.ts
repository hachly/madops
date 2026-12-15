// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { RoleAction } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { BrowserPage, HarnessBrowser } from '../src/browser.ts';
import type { Harness } from '../src/index.ts';
import { OWNER, asAssigned, bootConversations, code, connectNumber, contact, fresh, ok, rest, said, stored, type ContactOut } from './attack-conversations.ts';
import { pipeline, type OpportunityOut, type PipelineOut, type TaskOut } from './attack-opportunities.ts';

let h: Harness;
let browser: HarnessBrowser;

beforeAll(async () => {
  h = await bootConversations();
  browser = await h.browser();
  await connectNumber(h, 'Acme');
}, 600_000);
afterAll(async () => {
  await h?.close();
});

async function open(as: string, path: string, subAccount = 'Acme'): Promise<BrowserPage> {
  const page = await browser.page({ as, subAccount });
  await page.goto(browser.path(subAccount, path));
  await page.waitForLoadState('networkidle');
  return page;
}

let roles = 0;
async function asRole<T>(who: string, rights: Record<string, RoleAction[]>, fn: () => Promise<T>): Promise<T> {
  const owner = await h.tenant(OWNER, null);
  const role = await h.roles.create(owner, { name: `Screens surfaces ${++roles} ${fresh('r')}`, rights });
  if (!role.id) throw new Error('the Role has no id');
  await h.roles.assign(owner, h.world.user(who).id, { roleId: role.id });
  try {
    return await fn();
  } finally {
    await h.roles.assign(await h.tenant(OWNER, null), h.world.user(who).id, { builtIn: 'user' });
  }
}

async function textTo(person: ContactOut, body: string, subAccount = 'Acme'): Promise<string> {
  const sent = ok<{ conversationId: string }>(await rest(h, OWNER, subAccount).call('conversations.send', { contactId: person.id, channel: 'sms', body }), `texting ${person.firstName}`);
  return sent.conversationId;
}

async function conversationsOf(contactId: string): Promise<string[]> {
  const out = ok<{ conversations: { id: string }[] }>(await rest(h).call('conversations.list', { filter: { contactId }, limit: 50 }), 'listing their conversations');
  return out.conversations.map((c) => c.id);
}

async function opportunityFor(p: PipelineOut, contactId: string, input: Record<string, unknown> = {}, who = OWNER, subAccount = 'Acme'): Promise<OpportunityOut> {
  return ok<OpportunityOut>(
    await rest(h, who, subAccount).call('opportunities.create', { name: fresh('Deal'), pipelineId: p.id, stageId: p.stages[0]?.id, contactId, ...input }),
    'adding an Opportunity',
  );
}

async function taskOn(contactId: string, input: Record<string, unknown> = {}): Promise<TaskOut> {
  return ok<TaskOut>(await rest(h).call('tasks.create', { title: fresh('Task'), recordIds: [contactId], ...input }), 'adding a Task');
}

async function noteOn(contactId: string, body: string): Promise<void> {
  ok(await rest(h).call('records.notes.create', { recordIds: [contactId], body }), 'adding a note');
}

async function shows(scope: { getByText: BrowserPage['getByText'] }, text: string, timeout = 15_000): Promise<boolean> {
  return scope
    .getByText(text)
    .first()
    .waitFor({ state: 'visible', timeout })
    .then(
      () => true,
      () => false,
    );
}

async function visible(locator: ReturnType<BrowserPage['getByTestId']>, timeout = 10_000): Promise<boolean> {
  return locator
    .first()
    .waitFor({ state: 'visible', timeout })
    .then(
      () => true,
      () => false,
    );
}

describe("the conversation on a Contact's page", () => {
  it("the Owner and an Admin send from a Contact's page, which stays open, and every message lands in the one conversation the inbox shows", async () => {
    const person = await contact(h, { firstName: fresh('Paige') });
    const first = fresh('from the page');
    const second = fresh('from the page as Admin');
    const third = fresh('from the inbox');

    const owner = await open(OWNER, `contacts/${person.id}`);
    const card = owner.getByTestId('contact-conversation');
    await card.getByTestId('contact-conversation-new').click();
    const dialog = owner.getByTestId('new-message');
    await dialog.getByTestId('new-message-body').fill(first);
    await dialog.getByTestId('new-message-send').click();
    const shownOnPage = await shows(card, first);
    const stayed = owner.url().includes(`/contacts/${person.id}`);

    const admin = await open('Acme Admin', `contacts/${person.id}`);
    const adminCard = admin.getByTestId('contact-conversation');
    await adminCard.getByTestId('composer-body').fill(second);
    await adminCard.getByTestId('composer-send').click();
    const adminShown = await shows(adminCard, second);

    const conversations = await conversationsOf(person.id);
    const inbox = await open(OWNER, `conversations/${conversations[0] ?? 'none'}`);
    await inbox.getByTestId('composer-body').first().fill(third);
    await inbox.getByTestId('composer-send').first().click();
    const inboxShown = await shows(inbox, third);

    const landedOf = () => Promise.all([first, second, third].map(async (body) => [...new Set((await stored(h, body)).map((m) => m.conversation_id))]));
    let landed = await landedOf();
    for (let waited = 0; waited < 15_000 && landed.some((ids) => ids.length === 0); waited += 500) {
      await inbox.waitForTimeout(500);
      landed = await landedOf();
    }
    const after = await conversationsOf(person.id);
    expect({ shownOnPage, stayed, adminShown, inboxShown, conversations: after.length, landed }, owner.url()).toEqual({
      shownOnPage: true,
      stayed: true,
      adminShown: true,
      inboxShown: true,
      conversations: 1,
      landed: [after, after, after],
    });
    const again = await open(OWNER, `contacts/${person.id}`);
    for (const body of [first, second, third]) expect(await shows(again.getByTestId('contact-conversation'), body), body).toBe(true);
  });

  it("a User whose Role has Conversations without send is refused by the server, over the tool and from the Contact's page, and nothing is sent", async () => {
    const person = await contact(h, { firstName: fresh('Nosend') });
    const conversationId = await textTo(person, fresh('hello first'));
    const byTool = fresh('by the tool');
    const byPage = fresh('by the page');
    await asRole('Sam', { contacts: ['view', 'create', 'edit'], conversations: ['view', 'create', 'edit'] }, async () => {
      const sam = rest(h, 'Sam');
      const asked = [
        await sam.call('conversations.send', { contactId: person.id, channel: 'sms', body: byTool }),
        await sam.call('conversations.send', { conversationId, body: byTool }),
      ];
      expect(asked.map(code), asked.map(said).join(' | ')).toEqual(['forbidden', 'forbidden']);
      const page = await open('Sam', `contacts/${person.id}`);
      const card = page.getByTestId('contact-conversation');
      await card.getByTestId('composer-body').fill(byPage);
      await card.getByTestId('composer-send').click();
      expect(await visible(card.getByTestId('send-refused')), 'the page says it was not sent').toBe(true);
    });
    expect({ byTool: (await stored(h, byTool)).length, byPage: (await stored(h, byPage)).length }).toEqual({ byTool: 0, byPage: 0 });
  });

  it("Kim, on \"assigned to me only\", is refused a send to a Contact not hers by the server, and her page of them shows nothing; her own Contact's page sends", async () => {
    const hidden = await contact(h, { firstName: fresh('Notkims') });
    const mine = await contact(h, { firstName: fresh('Kims'), ownerId: h.world.user('Kim').id });
    const hiddenConversation = await textTo(hidden, fresh('to the hidden one'));
    const refused = fresh('Kim to the hidden one');
    const sent = fresh('Kim to her own');
    await asAssigned(h, 'Kim', async () => {
      const kim = rest(h, 'Kim');
      const asked = [
        await kim.call('conversations.send', { contactId: hidden.id, channel: 'sms', body: refused }),
        await kim.call('conversations.send', { conversationId: hiddenConversation, body: refused }),
        await kim.call('conversations.list', { filter: { contactId: hidden.id } }),
      ];
      expect(asked.slice(0, 2).map(code), asked.map(said).join(' | ')).toEqual(['not_found', 'not_found']);
      const listed = asked[2];
      expect(listed?.ok ? (listed.data as { conversations: unknown[] }).conversations.length : -1, listed ? said(listed) : 'not asked').toBe(0);

      const theirs = await open('Kim', `contacts/${hidden.id}`);
      expect(await visible(theirs.getByTestId('record-not-found')), 'the hidden Contact opens as not found').toBe(true);
      expect(await theirs.getByTestId('contact-conversation').count(), 'no conversation card').toBe(0);
      expect(await theirs.locator('body').innerText()).not.toContain('to the hidden one');

      const own = await open('Kim', `contacts/${mine.id}`);
      const card = own.getByTestId('contact-conversation');
      await card.getByTestId('contact-conversation-new').click();
      await own.getByTestId('new-message-body').fill(sent);
      await own.getByTestId('new-message-send').click();
      expect(await shows(card, sent), 'her own Contact gets her message').toBe(true);
    });
    expect({ refused: (await stored(h, refused)).length, sent: (await stored(h, sent)).map((m) => m.contact_id) }).toEqual({ refused: 0, sent: [mine.id] });
  });

  it("another Sub-account's Contact and Opportunity opened by URL in Acme show nothing of them, and the tools send nothing there", async () => {
    const birchPerson = await contact(h, { firstName: fresh('Birchy') }, rest(h, OWNER, 'Birch'));
    const birchPipeline = await pipeline(h, ['New'], 'Birch');
    const birchDeal = await opportunityFor(birchPipeline, birchPerson.id, { name: fresh('Birch deal') }, OWNER, 'Birch');
    const body = fresh('across');
    const page = await browser.page({ as: OWNER, subAccount: 'Acme' });
    const leaked: string[] = [];
    page.on('response', (response) => {
      if (!response.url().includes('/api/') || !response.ok()) return;
      void response.text().then(
        (text) => {
          if (text.includes(birchPerson.id) || text.includes(birchDeal.id)) leaked.push(response.url());
        },
        () => undefined,
      );
    });
    await page.goto(browser.path('Acme', `contacts/${birchPerson.id}`));
    await page.waitForLoadState('networkidle');
    const contactPage = {
      notFound: await visible(page.getByTestId('record-not-found')),
      conversationCard: await page.getByTestId('contact-conversation').count(),
      newMessage: await page.getByTestId('contact-conversation-new').count(),
      named: (await page.locator('body').innerText()).includes(birchPerson.firstName),
    };
    await page.goto(browser.path('Acme', `opportunities/${birchDeal.id}`));
    await page.waitForLoadState('networkidle');
    const dealPage = { notFound: await visible(page.getByTestId('record-not-found')), named: (await page.locator('body').innerText()).includes(birchDeal.name) };
    const acme = rest(h, OWNER, 'Acme');
    const tools = {
      send: code(await acme.call('conversations.send', { contactId: birchPerson.id, channel: 'sms', body })),
      contact: code(await acme.call('contacts.get', { id: birchPerson.id })),
      deal: code(await acme.call('opportunities.get', { id: birchDeal.id })),
    };
    await page.waitForTimeout(500);
    expect({ contactPage, dealPage, tools, leaked, sent: (await stored(h, body)).length }).toEqual({
      contactPage: { notFound: true, conversationCard: 0, newMessage: 0, named: false },
      dealPage: { notFound: true, named: false },
      tools: { send: 'not_found', contact: 'not_found', deal: 'not_found' },
      leaked: [],
      sent: 0,
    });
  });

  it('a Contact with no phone, email or social account: New message offers SMS and Email, a send fails saying what they lack, and nothing is kept', async () => {
    const bare = ok<ContactOut>(await rest(h).call('contacts.create', { firstName: fresh('Bare') }), 'adding a bare Contact');
    const body = fresh('to no one');
    const page = await open(OWNER, `contacts/${bare.id}`);
    await page.getByTestId('contact-conversation-new').click();
    const dialog = page.getByTestId('new-message');
    await dialog.getByTestId('new-message-channel').click();
    const options = await page.getByRole('option').allInnerTexts();
    await page.keyboard.press('Escape');
    await dialog.getByTestId('new-message-body').fill(body);
    await dialog.getByTestId('new-message-send').click();
    const refused = await visible(page.getByTestId('new-message-refused'));
    const refusal = refused ? await page.getByTestId('new-message-refused').innerText() : '(none)';
    const tools = {
      sms: await rest(h).call('conversations.send', { contactId: bare.id, channel: 'sms', body: fresh('sms to no one') }),
      email: await rest(h).call('conversations.send', { contactId: bare.id, channel: 'email', body: fresh('email to no one'), subject: 'Hi' }),
    };
    expect({
      options,
      refusal: /no phone/i.test(refusal) && !/conversations\.|invalid_input|\{/.test(refusal),
      tools: { sms: code(tools.sms), email: code(tools.email) },
      words: [tools.sms, tools.email].map((o) => (o.ok ? '' : o.error.message)).every((m) => /has no (phone|email)/.test(m)),
      kept: (await stored(h, body)).length,
      conversations: (await conversationsOf(bare.id)).length,
    }, refusal).toEqual({ options: ['SMS', 'Email'], refusal: true, tools: { sms: 'invalid_input', email: 'invalid_input' }, words: true, kept: 0, conversations: 0 });
  });
});

describe('an Opportunity opened from the board', () => {
  it('a plain click opens it in a side sheet over the board, which stays at its address', async () => {
    const p = await pipeline(h);
    const person = await contact(h, { firstName: fresh('Sheet') });
    const deal = await opportunityFor(p, person.id, { name: fresh('Sheet deal') });
    const page = await open(OWNER, `opportunities?pipeline=${p.id}`);
    const before = page.url();
    await page.getByTestId('board-card-open').filter({ hasText: deal.name }).click();
    const sheet = page.getByTestId('opportunity-sheet');
    const opened = await sheet.waitFor({ state: 'visible', timeout: 10_000 }).then(
      () => true,
      () => false,
    );
    const named = opened ? await sheet.getByTestId('record-name').innerText({ timeout: 10_000 }) : '';
    expect({ opened, named, url: page.url(), boardBehind: await page.getByTestId('board-card-open').filter({ hasText: deal.name }).count() }).toEqual({
      opened: true,
      named: deal.name,
      url: before,
      boardBehind: 1,
    });
  });

  it('Ctrl or Cmd-click opens its own page in a new tab and no sheet', async () => {
    const p = await pipeline(h);
    const person = await contact(h, { firstName: fresh('Tab') });
    const deal = await opportunityFor(p, person.id, { name: fresh('Tab deal') });
    const page = await open(OWNER, `opportunities?pipeline=${p.id}`);
    const link = page.getByTestId('board-card-open').filter({ hasText: deal.name });
    const tab = page.context().waitForEvent('page', { timeout: 10_000 }).catch(() => null);
    await link.click({ modifiers: ['ControlOrMeta'] });
    const opened = await tab;
    if (opened) await opened.waitForLoadState('networkidle');
    expect({
      tab: opened ? new URL(opened.url()).pathname : null,
      named: opened ? await opened.getByTestId('record-name').innerText({ timeout: 10_000 }) : null,
      sheet: await page.getByTestId('opportunity-sheet').count(),
    }).toEqual({ tab: browser.path('Acme', `opportunities/${deal.id}`), named: deal.name, sheet: 0 });
  });

  it('a name changed in the sheet is saved once and shows on the board behind it; with the sheet closed, Undo puts it back on both', async () => {
    const { page, deal, renamed, undo } = await renameInSheet();
    const onBoard = await visible(page.getByTestId('board-card-open').filter({ hasText: renamed }));
    await page.waitForTimeout(1_000);
    const saves = await updatesOf(deal.id);
    const saved = ok<OpportunityOut>(await rest(h).call('opportunities.get', { id: deal.id }), 'reading it').name;
    await page.keyboard.press('Escape');
    const closed = await page
      .getByTestId('opportunity-sheet')
      .waitFor({ state: 'detached', timeout: 5_000 })
      .then(
        () => true,
        () => false,
      );
    const undone = await undo.click({ timeout: 5_000 }).then(
      () => true,
      (e: Error) => e.message.split('\n')[0] ?? 'refused',
    );
    let back = '';
    for (let waited = 0; waited < 10_000; waited += 250) {
      back = ok<OpportunityOut>(await rest(h).call('opportunities.get', { id: deal.id }), 'reading it').name;
      if (back === deal.name) break;
      await page.waitForTimeout(250);
    }
    const boardBack = await visible(page.getByTestId('board-card-open').filter({ hasText: deal.name }));
    expect({ onBoard, saves, saved, closed, undone, back, boardBack }).toEqual({ onBoard: true, saves: 1, saved: renamed, closed: true, undone: true, back: deal.name, boardBack: true });
  });

  it('regression: the Undo offered for a change made in the sheet lay under the sheet and took no click: pressed while the sheet is open, it undoes the change and the sheet stays open', async () => {
    const { page, deal, undo } = await renameInSheet();
    await undo.click({ timeout: 5_000 });
    let back = '';
    for (let waited = 0; waited < 10_000 && back !== deal.name; waited += 250) {
      back = ok<OpportunityOut>(await rest(h).call('opportunities.get', { id: deal.id }), 'reading it').name;
      if (back !== deal.name) await page.waitForTimeout(250);
    }
    expect({ back, sheetOpen: await page.getByRole('dialog').isVisible() }).toEqual({ back: deal.name, sheetOpen: true });
  });

  it('a User whose Role has no view on Opportunities is refused them by the server, and the board and the Contact page show none', async () => {
    const p = await pipeline(h);
    const person = await contact(h, { firstName: fresh('Noview') });
    const deal = await opportunityFor(p, person.id, { name: fresh('Unseen deal') });
    await asRole('Sam', { contacts: ['view', 'create', 'edit'], conversations: ['view', 'send'] }, async () => {
      const sam = rest(h, 'Sam');
      const tools = { list: code(await sam.call('opportunities.list', { pipelineId: p.id })), get: code(await sam.call('opportunities.get', { id: deal.id })), byContact: code(await sam.call('opportunities.list', { filter: { field: 'contactId', op: 'is', value: person.id } })) };
      const board = await open('Sam', `opportunities?pipeline=${p.id}`);
      await board.waitForTimeout(1_000);
      const boardText = await board.locator('body').innerText();
      const record = await open('Sam', `contacts/${person.id}`);
      await record.waitForTimeout(1_000);
      const recordText = await record.locator('body').innerText();
      const dealPage = await open('Sam', `opportunities/${deal.id}`);
      await dealPage.waitForTimeout(1_000);
      const dealText = await dealPage.locator('body').innerText();
      expect({ tools, onBoard: boardText.includes(deal.name), onContact: recordText.includes(deal.name), onItsPage: dealText.includes(deal.name) }).toEqual({
        tools: { list: 'forbidden', get: 'forbidden', byContact: 'forbidden' },
        onBoard: false,
        onContact: false,
        onItsPage: false,
      });
    });
  });
});

async function renameInSheet(): Promise<{ page: BrowserPage; deal: OpportunityOut; renamed: string; undo: ReturnType<BrowserPage['getByRole']> }> {
  const p = await pipeline(h);
  const person = await contact(h, { firstName: fresh('Edit') });
  const deal = await opportunityFor(p, person.id, { name: fresh('Before') });
  const renamed = fresh('After');
  const page = await open(OWNER, `opportunities?pipeline=${p.id}`);
  await page.getByTestId('board-card-open').filter({ hasText: deal.name }).click();
  const field = page.getByTestId('opportunity-sheet').getByTestId('field-name');
  await field.locator('button').click();
  await field.locator('input').fill(renamed);
  await field.locator('input').press('Enter');
  const undo = page.getByRole('button', { name: 'Undo' });
  await undo.waitFor({ state: 'visible', timeout: 10_000 });
  return { page, deal, renamed, undo };
}

async function updatesOf(id: string): Promise<number> {
  const { rows } = await h.pools.admin.query<{ n: number }>(
    `SELECT count(*)::int AS n FROM activity_log e WHERE e.action = 'opportunities.update'
       AND EXISTS (SELECT 1 FROM activity_log_lines l WHERE l.account_id = e.account_id AND l.entry_id = e.id AND l.record_id = $1)`,
    [id],
  );
  return rows[0]?.n ?? -1;
}

async function tab(page: BrowserPage, name: 'details' | 'opportunities' | 'tasks' | 'activity', arrived?: string): Promise<string> {
  const panel = page.getByTestId('contact-panel');
  await panel.getByTestId(`contact-tab-${name}`).click();
  if (arrived === undefined) await page.waitForTimeout(1_500);
  else await shows(panel, arrived);
  return panel.innerText();
}

describe('the Contact tabs beside the thread', () => {
  it("each tab lists this Contact's Opportunities, Tasks and notes, and never another Contact's", async () => {
    const p = await pipeline(h);
    const [x, y] = [await contact(h, { firstName: fresh('Xavi') }), await contact(h, { firstName: fresh('Yara') })];
    const [dealX, dealY] = [await opportunityFor(p, x.id, { name: fresh('X deal') }), await opportunityFor(p, y.id, { name: fresh('Y deal') })];
    const [taskX, taskY] = [await taskOn(x.id, { title: fresh('X task') }), await taskOn(y.id, { title: fresh('Y task') })];
    const [noteX, noteY] = [fresh('X note'), fresh('Y note')];
    await noteOn(x.id, noteX);
    await noteOn(y.id, noteY);
    const conversation = await textTo(x, fresh('hi Xavi'));
    const page = await open(OWNER, `conversations/${conversation}`);
    const seen = { opportunities: await tab(page, 'opportunities', dealX.name), tasks: await tab(page, 'tasks', taskX.title), activity: await tab(page, 'activity', noteX) };
    expect({
      opportunities: [seen.opportunities.includes(dealX.name), seen.opportunities.includes(dealY.name)],
      tasks: [seen.tasks.includes(taskX.title), seen.tasks.includes(taskY.title)],
      activity: [seen.activity.includes(noteX), seen.activity.includes(noteY)],
    }).toEqual({ opportunities: [true, false], tasks: [true, false], activity: [true, false] });
  });

  it("Kim, on \"assigned to me only\", sees in her Contact's tabs only the Opportunities and Tasks that are hers, and the server lists her no other", async () => {
    const kimId = h.world.user('Kim').id;
    const samId = h.world.user('Sam').id;
    const [p1, p2] = [await pipeline(h), await pipeline(h)];
    const k = await contact(h, { firstName: fresh('Kimmy'), ownerId: kimId });
    const [mine, sams] = [await opportunityFor(p1, k.id, { name: fresh('Kims deal'), ownerId: kimId }), await opportunityFor(p2, k.id, { name: fresh('Sams deal'), ownerId: samId })];
    const [myTask, samsTask] = [await taskOn(k.id, { title: fresh('Kims task'), assigneeIds: [kimId] }), await taskOn(k.id, { title: fresh('Sams task'), assigneeIds: [samId] })];
    const conversation = await textTo(k, fresh('hi Kimmy'));
    await asAssigned(h, 'Kim', async () => {
      const kim = rest(h, 'Kim');
      const listed = ok<{ opportunities: { id: string }[] }>(await kim.call('opportunities.list', { filter: { field: 'contactId', op: 'is', value: k.id } }), 'Kim listing');
      const tasks = ok<{ tasks: { id: string }[] }>(await kim.call('tasks.list', { filter: { field: 'recordIds', op: 'is', value: k.id } }), 'Kim listing tasks');
      const page = await open('Kim', `conversations/${conversation}`);
      const seen = { opportunities: await tab(page, 'opportunities', mine.name), tasks: await tab(page, 'tasks', myTask.title) };
      expect({
        server: { opportunities: listed.opportunities.map((o) => o.id), tasks: tasks.tasks.map((t) => t.id) },
        opportunities: [seen.opportunities.includes(mine.name), seen.opportunities.includes(sams.name)],
        tasks: [seen.tasks.includes(myTask.title), seen.tasks.includes(samsTask.title)],
      }).toEqual({ server: { opportunities: [mine.id], tasks: [myTask.id] }, opportunities: [true, false], tasks: [true, false] });
    });
  });

  it("the Activity tab's note box writes the note on this Contact, and on no other", async () => {
    const x = await contact(h, { firstName: fresh('Noted') });
    const conversation = await textTo(x, fresh('hi Noted'));
    const body = fresh('a note from the tab');
    const page = await open(OWNER, `conversations/${conversation}`);
    await tab(page, 'activity');
    const panel = page.getByTestId('contact-panel');
    await panel.getByTestId('note-input').fill(body);
    await panel.getByRole('button', { name: 'Add note' }).click();
    const on = async () =>
      (
        await h.pools.admin.query<{ record_id: string }>(
          'SELECT l.record_id::text AS record_id FROM record_notes n JOIN record_note_records l ON l.account_id = n.account_id AND l.note_id = n.id WHERE n.body = $1 AND n.deleted_at IS NULL',
          [body],
        )
      ).rows.map((r) => r.record_id);
    let written = await on();
    for (const end = Date.now() + 15_000; written.length === 0 && Date.now() < end; written = await on()) await page.waitForTimeout(250);
    const shown = await shows(panel, body);
    expect({ shown, on: written }).toEqual({ shown: true, on: [x.id] });
  });
});

const GROUP_BUTTONS = '[data-testid^="settings-group-"]';
const groupsDrawn = (page: BrowserPage) => page.locator(GROUP_BUTTONS).first().waitFor({ state: 'visible', timeout: 30_000 });

async function openSettings(as: string, path = 'settings', subAccount = 'Acme'): Promise<BrowserPage> {
  const page = await browser.page({ as, subAccount });
  await page.goto(browser.path(subAccount, path));
  await groupsDrawn(page);
  return page;
}

async function groupsOf(page: BrowserPage): Promise<{ group: string; expanded: boolean; count: number; listed: number }[]> {
  const out: { group: string; expanded: boolean; count: number; listed: number }[] = [];
  await groupsDrawn(page);
  let ids: string[] = [];
  for (let last = '', end = Date.now() + 10_000; Date.now() < end; await page.waitForTimeout(300)) {
    ids = (await Promise.all((await page.locator(GROUP_BUTTONS).all()).map((button) => button.getAttribute('data-testid')))).map((id) => id ?? '');
    if (ids.join(',') === last) break;
    last = ids.join(',');
  }
  for (const id of ids) {
    const button = page.getByTestId(id);
    const group = id.replace('settings-group-', '');
    const expanded = (await button.getAttribute('aria-expanded')) === 'true';
    if (!expanded) await button.click();
    const count = Number(/(\d+)\s*$/.exec(await button.innerText())?.[1] ?? -1);
    const listed = await button.locator('xpath=..').locator('a[data-testid^="settings-nav-"]').count();
    out.push({ group, expanded, count, listed });
  }
  return out;
}

describe('Settings, folded to its groups', () => {
  it("a User opening API keys or Roles by URL is refused their tools by the server, and the page shows none of them", async () => {
    const key = ok<{ id: string; name: string }>(await rest(h, OWNER, 'Acme').call('keys.create', { name: fresh('Secret key'), kind: 'scoped', rights: { contacts: ['view'] } }), 'making a key');
    const sam = rest(h, 'Sam');
    const tools = { keys: code(await sam.call('keys.list', {})), roles: code(await sam.call('roles.list', {})) };
    const keys = await openSettings('Sam', 'settings/api-keys');
    await keys.waitForTimeout(1_000);
    const text = await keys.locator('body').innerText();
    expect({ tools, named: text.includes(key.name) }).toEqual({ tools: { keys: 'forbidden', roles: 'forbidden' }, named: false });
  });

  it("regression: a User is not listed API keys and Roles in Settings, whose tools the server refuses them; the Owner is, and session.get's may agrees with each read's answer", async () => {
    const READS = ['keys.list', 'roles.list', 'users.list', 'contacts.list'] as const;
    const agree: Record<string, unknown> = {};
    for (const who of ['Sam', OWNER]) {
      const caller = rest(h, who);
      const session = ok<{ may: string[] }>(await caller.call('session.get', { tools: [...READS] }), `${who}'s session`);
      for (const tool of READS) {
        const answered = code(await caller.call(tool, {}));
        if (session.may.includes(tool) !== (answered === 'ok')) agree[`${who} ${tool}`] = { may: session.may.includes(tool), answered };
      }
    }
    const listed = async (who: string) => {
      const page = await openSettings(who);
      await page.getByTestId('settings-search').fill('');
      await groupsOf(page);
      return { 'api-keys': (await page.getByTestId('settings-nav-api-keys').count()) > 0, roles: (await page.getByTestId('settings-nav-roles').count()) > 0 };
    };
    expect({ disagree: agree, sam: await listed('Sam'), owner: await listed(OWNER) }).toEqual({ disagree: {}, sam: { 'api-keys': false, roles: false }, owner: { 'api-keys': true, roles: true } });
  });

  it("each group's count is the number of sections it lists, for an agency, a single business and during a search; every group but the open section's starts folded", async () => {
    const seen: Record<string, { group: string; expanded: boolean; count: number; listed: number }[]> = {};
    const agency = await openSettings(OWNER);
    seen['agency'] = await groupsOf(agency);
    const single = await openSettings('Owner of Juniper', 'settings', 'Juniper');
    seen['single'] = await groupsOf(single);
    const searching = await openSettings(OWNER);
    await searching.getByTestId('settings-search').fill('key');
    await searching.waitForTimeout(300);
    seen['search'] = await groupsOf(searching);
    for (const [who, groups] of Object.entries(seen)) {
      expect(groups.length, who).toBeGreaterThan(0);
      expect(
        groups.filter((g) => g.count !== g.listed),
        `${who}: ${JSON.stringify(groups)}`,
      ).toEqual([]);
    }
    expect(seen['agency']?.filter((g) => g.expanded !== (g.group === 'you')), JSON.stringify(seen['agency'])).toEqual([]);
    expect(seen['search']?.filter((g) => !g.expanded), JSON.stringify(seen['search'])).toEqual([]);
  });

  it('a search finds sections inside folded groups and shows them without a click', async () => {
    const page = await openSettings(OWNER);
    const folded = await page.getByTestId('settings-group-integrations').getAttribute('aria-expanded');
    const found: Record<string, boolean> = {};
    for (const [words, section] of [
      ['API keys', 'api-keys'],
      ['webhook', 'webhooks'],
      ['roles', 'roles'],
    ] as const) {
      await page.getByTestId('settings-search').fill(words);
      found[section] = await visible(page.getByTestId(`settings-nav-${section}`), 5_000);
    }
    expect({ folded, found }).toEqual({ folded: 'false', found: { 'api-keys': true, webhooks: true, roles: true } });
  });
});

describe("a Brand's look reaches every signed-in User", () => {
  it("regression: a User on a custom Role with no right in Brands reads their Brand's look and their own menu, is refused the menu as set, and a page they open names their Brand, never madOps or madOS", async () => {
    const brandId = h.world.subAccount('Acme').brandId;
    const name = h.world.brands.find((b) => b.id === brandId)?.name ?? '';
    expect(name, "guard: Acme's Brand has a name of its own").not.toBe('');
    await asRole('Sam', { contacts: ['view'] }, async () => {
      const theme = await rest(h, 'Sam').call('brands.theme.get', {});
      const menu = await rest(h, 'Sam').call('brands.menu.get', {});
      const asSet = await rest(h, 'Sam').call('brands.menu.get', { brandId });
      const keys = menu.ok ? (menu.data as { items: { key: string }[] }).items.map((i) => i.key) : [];
      const page = await open('Sam', 'contacts');
      let title = await page.title();
      for (const end = Date.now() + 5_000; !title.includes(name) && Date.now() < end; title = await page.title()) await page.waitForTimeout(200);
      const body = await page.locator('body').innerText();
      expect({
        theme: theme.ok ? { brandId: (theme.data as { brandId?: string }).brandId ?? null, name: (theme.data as { name: string }).name } : code(theme),
        menu: menu.ok ? { contacts: keys.includes('contacts'), unseen: keys.filter((k) => ['conversations', 'opportunities', 'payments', 'brands'].includes(k)) } : code(menu),
        asSet: code(asSet),
        titled: title.includes(name),
        ours: /madOps|madOS/i.test(`${title}\n${body}`),
      }).toEqual({ theme: { brandId, name }, menu: { contacts: true, unseen: [] }, asSet: 'forbidden', titled: true, ours: false });
    });
  });
});
