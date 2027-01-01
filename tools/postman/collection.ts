// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { actionOf, misfits, resolved, type Action, type Api } from './api.ts';
import { ABOUT, ENVIRONMENT, FOLDERS, MCP_FOLDER, NAME, START, VARIABLES, YOURS, type Asked, type Folder, type Json, type McpAsked } from './text.ts';

export type Answers = { [place: string]: { status: number; body: Json } };

interface Header {
  key: string;
  value: string;
  description?: string;
}
interface Wire {
  method: string;
  path: string;
  query?: { key: string; value: string }[];
  headers: Header[];
  body?: Json;
  base: string;
}

const STATUS: { [code: number]: string } = { 200: 'OK', 201: 'Created' };
const pretty = (value: Json): string => JSON.stringify(value, null, 2);
const plain = (value: Json): string => (typeof value === 'string' ? value : JSON.stringify(value));
const attributes = (from: { [key: string]: Json }): Json => Object.entries(from).map(([key, value]) => ({ key, value, type: typeof value }));
const script = (listen: string, lines: string[]): Json => ({ listen, script: { type: 'text/javascript', exec: lines } });

const BEFORE_EACH = [
  "if (pm.request.url.toString().includes('/api/')) {",
  "  if (!pm.variables.get('address') || !pm.variables.get('key')) {",
  `    throw new Error('Choose the ${ENVIRONMENT} environment at the top right, then paste your key into it.');`,
  '  }',
  "  // The app shows its address with /api at the end; both work here.",
  "  pm.variables.set('address', pm.variables.get('address').trim().replace(/\\/+$/, '').replace(/\\/api$/, ''));",
  "  // Left out when empty: a key with one Sub-account needs no id.",
  "  if (!pm.variables.get('subAccountId')) pm.request.headers.remove('Sub-Account-Id');",
  '}',
];

function requestOf(wire: Wire, open: boolean): { [key: string]: Json } {
  const [path = '', query] = wire.path.split('?');
  const pairs = [...(query ? [...new URLSearchParams(query)].map(([key, value]) => ({ key, value })) : []), ...(wire.query ?? [])];
  return {
    ...(open ? { auth: { type: 'noauth' } } : {}),
    method: wire.method,
    header: wire.headers.map((one) => ({ ...one })),
    ...(wire.body === undefined ? {} : { body: { mode: 'raw', raw: pretty(wire.body), options: { raw: { language: 'json' } } } }),
    url: {
      raw: `${wire.base}${path}${pairs.length > 0 ? `?${pairs.map((one) => `${one.key}=${one.value}`).join('&')}` : ''}`,
      host: [wire.base],
      path: path.split('/').filter((part) => part !== ''),
      ...(pairs.length > 0 ? { query: pairs } : {}),
    },
  };
}

function item(place: string, asked: Asked | McpAsked, wire: Wire, description: string, events: Json[], answers: Answers, open = false): Json {
  const request = requestOf(wire, open);
  const answer = answers[place];
  return {
    name: asked.name,
    event: events,
    request: { ...request, description },
    response: answer
      ? [
          {
            name: 'Example answer',
            originalRequest: request,
            status: STATUS[answer.status] ?? '',
            code: answer.status,
            _postman_previewlanguage: 'json',
            header: [{ key: 'Content-Type', value: 'application/json' }],
            cookie: [],
            body: pretty(answer.body),
          },
        ]
      : [],
  };
}

const kept = (keep: { [variable: string]: string } = {}): string[] => Object.entries(keep).map(([name, value]) => `  pm.collectionVariables.set('${name}', ${value} ?? '');`);
const checked = (check: { [says: string]: string } = {}): string[] => Object.entries(check).map(([says, test]) => `  pm.test('${says}', () => ${test});`);

function fieldsOf(api: Api, action: Action, sent: { [key: string]: Json }): string {
  const input = resolved(api, action.input);
  const lines = Object.entries(input.properties ?? {}).flatMap(([name, given]) => {
    const { description, enum: choices } = resolved(api, given);
    const says = description ?? choices?.map((one) => `\`${plain(one)}\``).join(', ');
    return name in sent && says ? [`- \`${name}\`: ${says}`] : [];
  });
  return lines.length > 0 ? `**What it sends**\n\n${lines.join('\n')}` : '';
}

const rights = (scopes: string[]): string => [...new Set(scopes)].sort().map((scope) => `\`${scope}\``).join(', ');

function apiItem(api: Api, folder: string, asked: Asked, answers: Answers): Json {
  const place = `${folder} / ${asked.name}`;
  const action = actionOf(api, asked.does);
  const sent = asked.send ?? {};
  const wrong = misfits(api, action.input, sent, true);
  const answer = answers[place];
  if (answer) wrong.push(...misfits(api, action.output, answer.body, false).map((one) => `in the example answer, ${one}`));
  if (wrong.length > 0) throw new Error(`"${place}" no longer fits the API file: ${wrong.join('; ')}.`);

  const reads = action.method === 'GET';
  const values: { [name: string]: string } = { 'Sub-Account-Id': '{{subAccountId}}', 'Operation-Id': asked.operationId ?? '{{$guid}}' };
  const headers = action.headers.map((one): Header => {
    const value = values[one.name];
    if (value === undefined) throw new Error(`"${place}" takes the header ${one.name}, which has no value here.`);
    return { key: one.name, value, ...(one.description ? { description: one.description } : {}) };
  });
  const wire: Wire = {
    method: action.method,
    base: '{{address}}',
    path: `/api${action.path}`,
    headers: [...headers, ...(reads ? [] : [{ key: 'Content-Type', value: 'application/json' }])],
    ...(reads ? { query: Object.entries(sent).flatMap(([key, value]) => [value].flat().map((one) => ({ key, value: plain(one) }))) } : { body: sent }),
  };
  const description = [asked.about, ...(action.scopes.length > 0 ? [`**Your key needs** ${rights(action.scopes)}.`] : []), fieldsOf(api, action, sent), `API action: \`${action.name}\``].filter((part) => part !== '').join('\n\n');
  const own = [...kept(asked.keep), ...checked(asked.check)];
  return item(
    place,
    asked,
    wire,
    description,
    [
      ...(asked.before ? [script('prerequest', Object.entries(asked.before).map(([name, value]) => `pm.collectionVariables.set('${name}', ${value});`))] : []),
      script('test', [
        'const answer = pm.response.json();',
        "pm.test('It worked', () => {",
        "  if (answer.error) pm.expect.fail([answer.error.message, ...(answer.error.fields ?? []).map((one) => `${one.path}: ${one.message}`)].join(' '));",
        '});',
        ...(own.length > 0 ? ['if (answer.data) {', ...own, '}'] : []),
      ]),
    ],
    answers,
  );
}

function mcpItem(folder: string, asked: McpAsked, answers: Answers): Json {
  const wire: Wire = { method: 'POST', base: '{{mcpAddress}}', path: asked.path, headers: [{ key: 'Content-Type', value: 'application/json' }, { key: 'Accept', value: 'application/json, text/event-stream' }], body: asked.send };
  const lines = ['const answer = pm.response.json();', ...[...kept(asked.keep), ...checked(asked.check)].map((line) => line.trimStart())];
  return item(`${folder} / ${asked.name}`, asked, wire, asked.about, [script('test', lines)], answers, asked.open);
}

function folderOf(api: Api, folder: Folder<Asked>, answers: Answers): Json {
  const needs = folder.requests.flatMap((asked) => actionOf(api, asked.does).scopes);
  return {
    name: folder.name,
    description: `${folder.about}${folder === START ? '' : `\n\n**Your key needs** ${rights(needs)}.`}`,
    item: folder.requests.map((asked) => apiItem(api, folder.name, asked, answers)),
  };
}

export function collection(api: Api, answers: Answers): Json {
  const folders = [START, ...FOLDERS];
  const places = [...folders, MCP_FOLDER].flatMap((folder) => folder.requests.map((asked) => `${folder.name} / ${asked.name}`));
  const stray = Object.keys(answers).filter((place) => !places.includes(place));
  if (stray.length > 0) throw new Error(`answers.json has answers to no request: ${stray.join(', ')}.`);
  const set = [...folders, MCP_FOLDER].flatMap((folder) => folder.requests.flatMap((asked) => [...Object.keys(asked.keep ?? {}), ...Object.keys('before' in asked ? (asked.before ?? {}) : {})]));
  const passed = [...new Set(set)].filter((key) => !VARIABLES.some((one) => one.key === key));
  return {
    info: { _postman_id: '6f1d2c0a-3b7e-4d58-9a41-c2e85b90d7f3', name: NAME, description: ABOUT, schema: 'https://schema.getpostman.com/json/collection/v2.1.0/collection.json' },
    auth: { type: 'bearer', bearer: attributes({ token: '{{key}}' }) },
    event: [script('prerequest', BEFORE_EACH)],
    variable: [
      ...VARIABLES.map(({ key, value, about }) => ({ key, value, type: 'string', description: about })),
      ...passed.map((key) => ({ key, value: '', type: 'string', description: 'Filled in by the requests.' })),
    ],
    item: [
      ...folders.map((folder) => folderOf(api, folder, answers)),
      {
        name: MCP_FOLDER.name,
        description: MCP_FOLDER.about,
        auth: {
          type: 'oauth2',
          oauth2: attributes({
            tokenName: 'madOps MCP',
            grant_type: 'authorization_code_with_pkce',
            challengeAlgorithm: 'S256',
            authUrl: '{{mcpAddress}}/oauth/v2/authorize',
            accessTokenUrl: '{{mcpAddress}}/oauth/v2/token',
            redirect_uri: 'https://oauth.pstmn.io/v1/callback',
            useBrowser: true,
            clientId: '{{mcpClientId}}',
            client_authentication: 'body',
            scope: 'offline_access',
            accessToken: '{{mcpToken}}',
            addTokenTo: 'header',
          }),
        },
        item: MCP_FOLDER.requests.map((asked) => mcpItem(MCP_FOLDER.name, asked, answers)),
      },
    ],
  };
}

export const environment = (): Json => ({
  id: 'b0c4e7d2-58a9-4f36-8e1b-7d3a9f26c581',
  name: ENVIRONMENT,
  values: YOURS.map(({ key, value, secret }) => ({ key, value, type: secret ? 'secret' : 'default', enabled: true })),
  _postman_variable_scope: 'environment',
});
