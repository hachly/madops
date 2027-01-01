// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { readFileSync, writeFileSync } from 'node:fs';
import { ACTIONS, CONNECTION, EVENT, HEADERS, LISTS, SUBSCRIBE, TRIGGERS, UNSUBSCRIBE, VALIDATOR, type Field, type Json, type Output, type Request } from './app.ts';

interface Vendor {
  id: 'pabbly' | 'albato';
  name: string;
  file: URL;
  words: { validator: string; subscribe: string; unsubscribe: string; list: string };
}

const VENDORS: Vendor[] = [
  {
    id: 'pabbly',
    name: 'Pabbly Connect',
    file: new URL('kit.html', import.meta.url),
    words: { validator: 'App Auth Validator', subscribe: 'Webhook Setup by API Request', unsubscribe: 'Removing the webhook, if the portal offers it', list: 'Inbuilt action' },
  },
  {
    id: 'albato',
    name: 'Albato',
    file: new URL('../albato-app/kit.html', import.meta.url),
    words: { validator: 'Authorization check', subscribe: 'Webhook subscription: subscribe', unsubscribe: 'Webhook subscription: unsubscribe', list: 'Dynamic list' },
  },
];

const html = (text: string): string => text.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;').replaceAll('"', '&quot;');
const copy = (text: string): string => `<button type="button">${html(text)}</button>`;
const block = (value: Json): string => `<button type="button" class="block">${html(JSON.stringify(value, null, 2).replace(/"\{\{(\w+):number\}\}"/g, '{{$1}}'))}</button>`;
const row = (name: string, value: string): string => `<tr><th scope="row">${html(name)}</th><td>${value}</td></tr>`;
const table = (rows: string[]): string => `<table>${rows.join('\n')}</table>`;

function request(asked: Request): string {
  const headers = { ...HEADERS, ...(asked.body ? { 'Content-Type': 'application/json' } : {}), ...asked.headers };
  return table([
    row('Method', asked.method),
    row('URL', copy(asked.url)),
    ...Object.entries(headers).map(([name, value]) => row('Header', `${copy(name)} ${copy(value)}`)),
    ...(asked.body ? [row('JSON body', block(asked.body))] : []),
  ]);
}

function field(f: Field): string {
  const notes = [
    f.required ? 'Required' : 'Optional',
    f.list ? `Dropdown from “${LISTS[f.list].name}”` : f.type,
    ...(f.neverBlank ? ['must be left out of the request when empty'] : []),
  ];
  return table([
    row('Label', copy(f.label)),
    row('Key', copy(f.key)),
    row('Type', html(notes.join(', '))),
    row('Help text', copy(f.help)),
    ...(f.choices ?? []).map((c) => row('Choice', `${copy(c.label)} ${copy(c.value)}`)),
  ]);
}

const output = (paths: Output[]): string => table(paths.map((o) => row(o.label, copy(o.path))));

function kit({ id, name, words }: Vendor): string {
  const own = (asked: Request): string => request(asked).replaceAll('{{vendor}}', id);
  return `<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>madOps for ${name}: build kit</title>
<!-- Copyright (c) 2026 Hachly Limited and contributors. SPDX-License-Identifier: MIT -->
<!-- Made by tools/pabbly-app/kit.ts from app.ts. Change app.ts, then run \`node tools/pabbly-app/kit.ts\`. -->
<style>
  :root { color-scheme: light dark; }
  body { font: 15px/1.5 system-ui, sans-serif; max-width: 60rem; margin: 2rem auto; padding: 0 1rem; }
  h2 { margin-top: 3rem; } h3 { margin-top: 2rem; }
  table { border-collapse: collapse; width: 100%; margin: .75rem 0 1.25rem; }
  th, td { text-align: left; vertical-align: top; padding: .3rem .5rem; border-top: 1px solid #8884; overflow-wrap: anywhere; }
  th { width: 11rem; font-weight: 500; }
  button { font: 13px/1.5 ui-monospace, monospace; text-align: left; padding: .1rem .4rem; border: 1px solid #8886; border-radius: .3rem; background: #8881; color: inherit; cursor: copy; overflow-wrap: anywhere; }
  .block { white-space: pre-wrap; width: 100%; }
  .copied { outline: 2px solid #16a34a; }
</style>
<h1>madOps for ${name}: build kit</h1>
<p>Click any value to copy it. Replace each <code>{{name}}</code> with the portal's own variable for that field.</p>

<h2>1. Connection</h2>
${CONNECTION.map(field).join('\n')}
<h3>${words.validator}</h3>
<p>Good when the status is 200 and <code>data.principal.id</code> is there. A wrong key answers 401.</p>
${own(VALIDATOR)}

<h2>2. Lists</h2>
${Object.values(LISTS)
  .map(
    (list) => `<h3>${words.list}: ${list.name}</h3>
${own(list.request)}
${table([row('Items', copy(list.items)), row('Shown', copy(list.label)), row('Sent', copy(list.value)), ...(list.needs ? [row('Needs first', copy(list.needs))] : [])])}`,
  )
  .join('\n')}

<h2>3. Triggers</h2>
${TRIGGERS.map(
  (t) => `<h3>${copy(t.name)}</h3>
${table([row('Description', copy(t.description)), row('The key needs', html(t.right))])}
<h4>${words.subscribe}</h4>
${own({ ...SUBSCRIBE, body: JSON.parse(JSON.stringify(SUBSCRIBE.body).replace('{{event}}', t.event)) as { [key: string]: Json } })}
${table([row('Webhook ID in the answer', copy('data.id'))])}
<h4>${words.unsubscribe}</h4>
${own(UNSUBSCRIBE)}
<h4>What arrives</h4>
${output([...EVENT, ...t.output])}
${block(t.sample)}`,
).join('\n')}

<h2>4. Actions</h2>
${ACTIONS.map(
  (a) => `<h3>${copy(a.name)}</h3>
${table([row('Description', copy(a.description)), row('The key needs', html(a.right))])}
<h4>Fields</h4>
${a.fields.map(field).join('\n')}
<h4>Request</h4>
${own(a.request)}
<h4>Answer</h4>
${output(a.output)}
${block(a.sample)}`,
).join('\n')}

<script>
  document.addEventListener('click', async ({ target }) => {
    if (!(target instanceof HTMLButtonElement)) return;
    await navigator.clipboard.writeText(target.textContent);
    target.classList.add('copied');
    setTimeout(() => target.classList.remove('copied'), 700);
  });
</script>
</html>
`;
}

const check = process.argv.includes('--check');
for (const vendor of VENDORS) {
  const made = kit(vendor);
  if (!check) writeFileSync(vendor.file, made);
  else if (readFileSync(vendor.file, 'utf8') !== made) {
    console.error(`${vendor.file.pathname} is not what app.ts gives. Run: node tools/pabbly-app/kit.ts`);
    process.exitCode = 1;
  }
}
