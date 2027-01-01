// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { ADDRESS, apiKeyOf, type Place } from '../core/api.ts';
import { checkUpload, reachOf, subAccountIdIn, subAccounts, type SubAccount, type SubAccountPage } from '../core/connect.ts';
import { distinct, extensionOf, sizeInWords, stemOf, tooLarge } from '../core/files.ts';
import { FORMATS, MAX_FRAMES, SCALES, type Connection, type Exported, type Format, type FromFigma, type Output, type ToFigma } from '../core/messages.ts';
import { Batch, type BatchFile } from '../core/send.ts';
import { h, icon, put } from './dom.ts';
import { transport } from './transport.ts';

const app = document.getElementById('app')!;
const said = document.getElementById('said')!;

let connection: Connection | null = null;
let output: Output = { format: 'PNG', scale: 2 };
let run = 0;
let collecting: { run: number; output: Output; total: number; done: number; frames: Exported[]; problems: string[]; progress: (done: number) => void } | null = null;
let pictures: string[] = [];
let screen = 0;

const figmaSide = (message: ToFigma): void => parent.postMessage({ pluginMessage: message }, '*');
const say = (words: string): void => put(said, words);
const messageOf = (error: unknown): string => (error instanceof Error ? error.message : String(error));
const files = (count: number): string => `${count} ${count === 1 ? 'file' : 'files'}`;

const INKS = 8;
function colourOf(id: string): number {
  let sum = 0;
  for (const c of id) sum = (sum * 31 + c.charCodeAt(0)) >>> 0;
  return sum % INKS;
}

function show(name: string, ...children: Parameters<typeof put>[1][]): void {
  app.className = name;
  document.body.dataset['colour'] = connection ? String(colourOf(connection.subAccountId)) : 'none';
  put(app, ...children);
  window.scrollTo(0, 0);
  screen++;
  focusOn(app.querySelector<HTMLElement>('h2') ?? app.querySelector<HTMLElement>('h1'));
}

function focusOn(heading: HTMLElement | null): void {
  heading?.setAttribute('tabindex', '-1');
  heading?.focus();
}

function picture(bytes: Uint8Array | null): HTMLElement {
  if (!bytes) return h('span', { class: 'picture' });
  const url = URL.createObjectURL(new Blob([bytes as Uint8Array<ArrayBuffer>], { type: 'image/png' }));
  pictures.push(url);
  return h('span', { class: 'picture' }, h('img', { src: url, alt: '' }));
}

function dropPictures(): void {
  for (const url of pictures) URL.revokeObjectURL(url);
  pictures = [];
}

function problem(words: string | null): HTMLElement | null {
  return words === null ? null : h('p', { class: 'problem', role: 'alert' }, words);
}

function mark(): HTMLElement {
  return h('div', { class: 'cards', 'aria-hidden': 'true' }, h('i'), h('i'), h('i'));
}

function connectScreen(given: { problem?: string | null; askId?: boolean; apiKey?: string; back?: Connection } = {}): void {
  connection = null;
  const apiKey = h('input', { id: 'key', type: 'password', placeholder: 'psk_…', value: given.apiKey ?? '', autocomplete: 'off' });
  const id = h('input', { id: 'sub-account', type: 'text', spellcheck: 'false', autocomplete: 'off' });
  const button = h('button', { class: 'main', type: 'button', click: () => void connect() }, 'Connect');
  const trouble = h('div');
  put(trouble, problem(given.problem ?? null));
  let busy = false;

  const connect = async (): Promise<void> => {
    if (busy) return;
    let place: Place;
    try {
      place = { address: ADDRESS, apiKey: apiKeyOf(apiKey.value), subAccountId: given.askId ? subAccountIdIn(id.value) : undefined };
      if (given.askId && !place.subAccountId) throw new Error('Open the Sub-account in madOps, then paste that page’s whole address here.');
    } catch (error) {
      put(trouble, problem(messageOf(error)));
      return;
    }
    busy = true;
    const asked = screen;
    button.setAttribute('aria-busy', 'true');
    put(button, 'Connecting…');
    put(trouble);
    try {
      const reach = await reachOf(transport, place);
      if (asked !== screen) return;
      if (reach.kind === 'one') await use(place, reach.subAccount, given.askId ? 'named' : 'none');
      else if (reach.kind === 'several') chooseScreen(place, reach.page);
      else connectScreen({ apiKey: place.apiKey, askId: true });
    } catch (error) {
      busy = false;
      button.removeAttribute('aria-busy');
      put(button, 'Connect');
      put(trouble, problem(messageOf(error)));
    }
  };

  show(
    'connect',
    mark(),
    h('h1', {}, given.askId ? 'Which Sub-account?' : 'Send frames to madOps'),
    h('p', { class: 'lead' }, given.askId ? 'This key works in more than one. Open the one you want in madOps and copy its page’s address.' : 'Straight into the right media library. You need a madOps account.'),
    h(
      'div',
      { class: 'form', keydown: (event) => (event as KeyboardEvent).key === 'Enter' && event.target instanceof HTMLInputElement && void connect() },
      ...(given.askId
        ? [h('label', { for: 'sub-account' }, 'Address of its page in madOps'), id]
        : [
            h('label', { for: 'key' }, 'API key'),
            apiKey,
            h('p', { class: 'hint' }, 'In madOps: Settings, API keys. It stays on this computer, not in the Figma file.'),
          ]),
      trouble,
      button,
      given.askId ? h('button', { type: 'button', class: 'second', click: () => {
        if (given.back) {
          connection = given.back;
          homeScreen();
        } else connectScreen();
      } }, 'Back') : null,
    ),
  );
  (given.askId ? id : apiKey).focus();
}

async function use(place: Place, subAccount: SubAccount, others: Connection['others']): Promise<void> {
  const asked = screen;
  await checkUpload(transport, { ...place, subAccountId: subAccount.id }, subAccount.name);
  if (asked !== screen) return;
  connection = { address: place.address, apiKey: place.apiKey, subAccountId: subAccount.id, subAccountName: subAccount.name, others };
  figmaSide({ type: 'connect', connection });
  homeScreen();
  say(`Connected. Files go to ${subAccount.name}.`);
}

function chooseScreen(place: Place, first: SubAccountPage | null): void {
  const back = connection;
  const list = h('ul', { class: 'choices' });
  const trouble = h('div');
  const search = h('input', { type: 'search', placeholder: 'Search', 'aria-label': 'Search Sub-accounts', autocomplete: 'off' });
  const reaching: Place = { address: place.address, apiKey: place.apiKey };
  let asked = 0;
  let timer = 0;
  let choosing = false;

  const choose = async (subAccount: SubAccount, button: HTMLElement): Promise<void> => {
    if (choosing) return;
    choosing = true;
    button.setAttribute('aria-busy', 'true');
    put(trouble);
    try {
      await use(reaching, subAccount, 'listed');
    } catch (error) {
      put(trouble, problem(messageOf(error)));
      button.removeAttribute('aria-busy');
      choosing = false;
    }
  };

  const add = (page: SubAccountPage): void => {
    list.querySelector('.more')?.remove();
    for (const s of page.subAccounts) {
      const button = h('button', { type: 'button', class: 'choice', 'data-colour': colourOf(s.id), 'aria-current': s.id === back?.subAccountId, click: () => void choose(s, button) }, h('i', { 'aria-hidden': 'true' }), h('span', {}, s.name), s.paused ? h('small', {}, 'Paused') : null);
      list.append(h('li', {}, button));
    }
    if (page.cursor !== null) {
      const { cursor } = page;
      list.append(h('li', { class: 'more' }, h('button', { type: 'button', class: 'quiet', click: () => void load(cursor) }, 'Show more')));
    }
    if (!list.childElementCount) list.append(h('li', { class: 'none' }, search.value.trim() ? `No Sub-account matches “${search.value.trim()}”.` : 'This key reaches no Sub-account yet. Add one in madOps first.'));
  };

  const load = async (cursor: string | null): Promise<void> => {
    const mine = ++asked;
    put(trouble);
    if (cursor === null) put(list, ...[1, 2, 3, 4, 5].map(() => h('li', { class: 'coming', 'aria-hidden': 'true' })));
    try {
      const page = await subAccounts(transport, reaching, search.value, cursor);
      if (mine !== asked) return;
      if (cursor === null) put(list);
      add(page);
    } catch (error) {
      if (mine !== asked) return;
      if (cursor === null) put(list);
      put(trouble, problem(messageOf(error)));
    }
  };

  search.addEventListener('input', () => {
    clearTimeout(timer);
    timer = window.setTimeout(() => void load(null), 250);
  });

  show(
    'choose',
    h(
      'header',
      { class: 'bar' },
      h('button', { type: 'button', class: 'round', 'aria-label': 'Back', click: () => {
        asked++;
        if (back) {
          connection = back;
          homeScreen();
        } else connectScreen();
      } }, icon('back')),
      h('h1', {}, 'Where should files go?'),
    ),
    search,
    trouble,
    list,
  );
  if (first) add(first);
  else void load(null);
  search.focus();
}

function ticket(to: Connection, small: boolean, ...stub: Parameters<typeof put>[1][]): HTMLElement {
  return h(
    'section',
    { class: small ? 'ticket small' : 'ticket', 'aria-label': `Files go to ${to.subAccountName}` },
    h('p', {}, small ? 'To' : 'Sending to'),
    h('div', { class: 'whose' }, h('h1', { title: to.subAccountName, 'data-size': /^\S{1,9}$/.test(to.subAccountName) ? 'huge' : to.subAccountName.length <= 20 ? 'large' : null }, to.subAccountName)),
    small ? null : h('div', { class: 'stub' }, ...stub),
  );
}

function homeScreen(trouble: string | null = null): void {
  const to = connection;
  if (!to) return connectScreen();
  dropPictures();
  collecting = null;
  const scales = h('fieldset', { class: 'segments', hidden: output.format === 'PDF' }, h('legend', {}, 'Scale'), ...SCALES.map((scale) => option('scale', `${scale}x`, scale === output.scale, () => (output = { ...output, scale }))));
  const formats = h(
    'fieldset',
    { class: 'segments' },
    h('legend', {}, 'Format'),
    ...FORMATS.map((format) =>
      option('format', format, format === output.format, () => {
        output = { ...output, format };
        scales.hidden = format === 'PDF';
      }),
    ),
  );
  show(
    'home',
    ticket(
      to,
      false,
      to.others === 'none' ? null : h('button', { type: 'button', click: () => (to.others === 'listed' ? chooseScreen(to, null) : connectScreen({ apiKey: to.apiKey, askId: true, back: to })) }, 'Change'),
      h('button', { type: 'button', click: () => {
        figmaSide({ type: 'disconnect' });
        connectScreen();
      } }, 'Disconnect'),
    ),
    formats,
    scales,
    h('footer', {}, problem(trouble) ?? h('p', { class: 'hint' }, 'Select frames on the canvas, then press Send.'), h('button', { type: 'button', class: 'main', click: collect }, 'Send selection')),
  );
}

function option(group: string, label: string, checked: boolean, pick: () => void): HTMLElement {
  return h('label', {}, h('input', { type: 'radio', name: group, value: label, checked, change: pick }), h('span', {}, label));
}

function collect(): void {
  const to = connection;
  if (!to) return;
  const count = h('h2', {}, 'Getting your frames…');
  const bar = h('progress', { max: 1, 'aria-label': 'Frames ready' });
  const mine = {
    run: ++run,
    output: { ...output },
    total: 0,
    done: 0,
    frames: [] as Exported[],
    problems: [] as string[],
    progress: (done: number) => {
      put(count, `Getting frame ${Math.min(done + 1, mine.total)} of ${mine.total}`);
      bar.max = mine.total;
      bar.value = done;
    },
  };
  collecting = mine;
  show(
    'collect',
    ticket(to, true),
    h('div', { class: 'middle' }, mark(), count, bar),
    h('footer', {}, h('button', { type: 'button', class: 'second', click: () => {
      figmaSide({ type: 'cancel' });
      homeScreen();
    } }, 'Cancel')),
  );
  figmaSide({ type: 'send', run: mine.run, output: mine.output });
}

function fromFigma(message: FromFigma): void {
  if (message.type === 'saved') {
    output = message.saved.output;
    connection = message.saved.connection;
    homeScreen();
    if (connection) void stillGood(connection);
    return;
  }
  if (message.type === 'not-saved') {
    if (!connection) connectScreen({ problem: 'Figma could not delete the saved key. Close the plugin, open it and press Disconnect again.' });
    else if (app.className === 'home') homeScreen('Figma could not save this connection, so you will need to enter it again next time.');
    return;
  }
  const mine = collecting;
  if (message.run !== mine?.run) return;
  switch (message.type) {
    case 'selected':
      if (message.count === 0) return homeScreen('Nothing is selected. Select one or more frames on the canvas, then press Send.');
      if (message.count > MAX_FRAMES) return homeScreen(`You selected ${message.count}. Send up to ${MAX_FRAMES} at a time.`);
      mine.total = message.count;
      mine.progress(0);
      break;
    case 'exported':
      mine.frames.push(message.frame);
      mine.progress(++mine.done);
      break;
    case 'export-failed':
      mine.problems.push(`Figma could not export “${message.name}”: ${message.reason}`);
      mine.progress(++mine.done);
      break;
    case 'export-done':
      collecting = null;
      if (mine.frames.length === 0) homeScreen(mine.problems.join(' '));
      else reviewScreen(mine.frames, mine.output, mine.problems);
      break;
  }
}

async function stillGood(kept: Connection): Promise<void> {
  try {
    const reach = await reachOf(transport, kept);
    if (connection !== kept || app.className !== 'home' || reach.kind !== 'one' || reach.subAccount.name === kept.subAccountName) return;
    connection = { ...kept, subAccountName: reach.subAccount.name };
    figmaSide({ type: 'connect', connection });
    homeScreen();
  } catch (error) {
    if (connection === kept && app.className === 'home' && (error as { code?: string }).code === 'unauthenticated') connectScreen({ problem: messageOf(error) });
  }
}

function reviewScreen(frames: Exported[], made: Output, problems: string[]): void {
  const to = connection;
  if (!to) return;
  const taken = new Set<string>();
  const rows = frames.map((frame) => {
    const stem = distinct(stemOf(frame.name, made.format) || 'Untitled', taken, made.format);
    taken.add(stem.toLowerCase());
    return { frame, stem, large: tooLarge(frame.bytes.length, made) };
  });
  const list = h('ul', { class: 'files' });
  const button = h('button', { type: 'button', class: 'main' });
  const kept = new Set(rows);
  const good = () => rows.filter((r) => kept.has(r) && r.large === null);
  const count = () => {
    const n = good().length;
    put(button, h('span', {}, n === 0 ? 'Nothing to send' : `Send ${files(n)} to ${to.subAccountName}`));
    button.disabled = n === 0;
  };
  for (const row of rows) {
    const name = h('input', { type: 'text', value: row.stem, 'aria-label': 'File name', maxlength: 251, spellcheck: 'false', disabled: row.large !== null, input: () => (row.stem = name.value) });
    const item = h(
      'li',
      { class: row.large ? 'large' : null },
      picture(row.frame.thumbnail),
      h('div', { class: 'about' }, h('div', { class: 'name' }, name, h('span', {}, extensionOf(made.format))), h('p', {}, row.large ?? sizeInWords(row.frame.bytes.length))),
      h('button', { type: 'button', class: 'round', 'aria-label': `Leave out ${row.stem}`, click: () => {
        const next = (item.nextElementSibling ?? item.previousElementSibling)?.querySelector('button');
        kept.delete(row);
        item.remove();
        if (kept.size === 0) homeScreen();
        else {
          count();
          (next ?? button).focus();
        }
      } }, icon('close')),
    );
    list.append(item);
  }
  button.addEventListener('click', () => {
    const chosen = good();
    const thumbnails = chosen.map((r) => r.frame.thumbnail);
    const batch = new Batch(transport, to, made.format, chosen.map((r) => ({ stem: r.stem, bytes: r.frame.bytes })), (i) => sending.changed(i));
    dropPictures();
    const sending = sendScreen(to, batch, made.format, thumbnails);
    sending.start();
  });
  count();
  show(
    'review',
    ticket(to, true),
    h('h2', {}, 'Check the names'),
    problem(problems.length ? problems.join(' ') : null),
    list,
    h('footer', {}, button, h('button', { type: 'button', class: 'second', click: () => homeScreen() }, 'Cancel')),
  );
  list.querySelector<HTMLInputElement>('input:enabled')?.select();
}

function sendScreen(to: Connection, batch: Batch, format: Format, thumbnails: (Uint8Array | null)[]): { changed: (index: number) => void; start: () => void } {
  const title = h('h2');
  const bar = h('progress', { max: batch.files.length, value: 0, 'aria-label': 'Files sent' });
  const footer = h('footer');

  const send = (only?: number[]): void => {
    const done = batch.send(only);
    summary();
    void done.then(() => {
      summary();
      say(title.textContent);
    });
  };

  const copy = (link: string, button: HTMLElement, note: HTMLElement): void => {
    if (copied(link)) {
      put(button, icon('check'), 'Copied');
      say('Public link copied.');
      setTimeout(() => put(button, icon('link'), 'Copy public link'), 2000);
    } else {
      const field = h('input', { type: 'text', class: 'link', readonly: true, value: link, 'aria-label': 'Public link' });
      put(note, field);
      field.select();
    }
  };

  const rows = batch.files.map((file, index) => {
    const about = h('div', { class: 'about' });
    const side = h('div', { class: 'side' });
    const item = h('li', {}, picture(thumbnails[index] ?? null), about, side);
    const retry = () => h('button', { type: 'button', class: 'chip', 'aria-label': `Retry ${file.name}`, click: () => {
      send([index]);
      focusOn(title);
    } }, icon('retry'), 'Retry');
    let shown = '';
    const draw = (): void => {
      const { state } = file;
      if (state.kind === 'sending' && shown === 'sending') {
        about.querySelector('progress')!.value = state.part;
        return;
      }
      shown = state.kind;
      item.className = state.kind;
      const name = h('div', { class: 'name still', title: file.name }, file.name);
      const note = h('p');
      put(side);
      switch (state.kind) {
        case 'waiting':
          put(note, 'Waiting');
          put(about, name, note);
          break;
        case 'sending':
          put(about, name, h('progress', { max: 1, value: state.part, 'aria-label': `Sending ${file.name}` }));
          break;
        case 'sent': {
          put(about, name, note);
          if (format === 'PDF') put(note, 'Sent');
          else {
            const button = h('button', { type: 'button', class: 'chip', click: () => copy(state.publicUrl, button, note) }, icon('link'), 'Copy public link');
            put(about, name, button, note);
          }
          put(side, h('span', { class: 'tick', role: 'img', 'aria-label': 'Sent' }, icon('check')));
          break;
        }
        case 'failed':
          put(note, state.reason);
          put(about, name, note, batch.running ? null : retry());
          break;
        case 'not-sent':
          put(note, 'Not sent');
          put(about, name, note, batch.running ? null : retry());
          break;
      }
    };
    draw();
    return { item, draw };
  });

  const having = (kind: BatchFile['state']['kind']): number => batch.files.filter((f) => f.state.kind === kind).length;

  const summary = (): void => {
    const total = batch.files.length;
    const sent = having('sent');
    const left = total - sent;
    app.dataset['sent'] = !batch.running && left === 0 ? 'all' : '';
    bar.value = sent;
    bar.hidden = !batch.running;
    if (batch.running) {
      put(title, batch.stopping ? 'Stopping after this file…' : `${sent} of ${total} sent`);
      put(footer, h('button', { type: 'button', class: 'second', disabled: batch.stopping, click: () => {
        batch.stop();
        summary();
      } }, 'Stop'));
      return;
    }
    put(title, left === 0 ? `${total === 1 ? 'Sent' : `All ${total} sent`}` : sent === 0 ? 'Nothing was sent' : `${sent} sent, ${left} not sent`);
    put(
      footer,
      left > 0 ? h('button', { type: 'button', class: 'main', click: () => send() }, h('span', {}, `Retry ${files(left)}`)) : null,
      h('button', { type: 'button', class: left > 0 ? 'second' : 'main', click: () => homeScreen() }, left > 0 ? 'Done' : 'Send more frames'),
    );
    for (const [i, row] of rows.entries()) if (batch.files[i]?.state.kind !== 'sent') row.draw();
  };

  return {
    changed: (index) => {
      rows[index]?.draw();
      if (batch.files[index]?.state.kind !== 'sending') summary();
    },
    start: () => {
      show('send', ticket(to, true), h('div', { class: 'progress' }, title, bar), h('ul', { class: 'files' }, ...rows.map((r) => r.item)), footer);
      send();
    },
  };
}

function copied(words: string): boolean {
  const field = h('textarea', { class: 'hidden-text', 'aria-hidden': 'true' });
  field.value = words;
  const focused = document.activeElement;
  document.body.append(field);
  field.select();
  let done = false;
  try {
    done = document.execCommand('copy');
  } catch {}
  field.remove();
  if (focused instanceof HTMLElement) focused.focus();
  return done;
}

window.addEventListener('message', (event: MessageEvent<{ pluginMessage?: FromFigma } | null>) => {
  if (event.data?.pluginMessage) fromFigma(event.data.pluginMessage);
});
figmaSide({ type: 'ready' });
