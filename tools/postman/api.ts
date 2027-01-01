// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { readFile } from 'node:fs/promises';
import type { Json } from './text.ts';

export interface Schema {
  $ref?: string;
  type?: string | string[];
  description?: string;
  enum?: Json[];
  const?: Json;
  properties?: { [name: string]: Schema };
  required?: string[];
  additionalProperties?: boolean | Schema;
  items?: Schema;
  anyOf?: Schema[];
  oneOf?: Schema[];
  allOf?: Schema[];
}

interface Parameter {
  $ref?: string;
  name: string;
  in: string;
  required?: boolean;
  description?: string;
  schema: Schema;
}

interface Operation {
  operationId: string;
  security?: { oauth2?: string[] }[];
  parameters?: Parameter[];
  requestBody?: { content: { 'application/json': { schema: Schema } } };
  responses: { [status: string]: { content?: { 'application/json': { schema: Schema } } } };
}

export interface Api {
  openapi: string;
  components: { parameters: { [name: string]: Parameter }; schemas: { [name: string]: Schema } };
  paths: { [path: string]: { [method: string]: Operation } };
}

export interface Action {
  name: string;
  path: string;
  method: string;
  headers: Parameter[];
  input: Schema;
  output: Schema;
  scopes: string[];
}

export async function readApi(from: string): Promise<Api> {
  if (!/^https?:/.test(from)) return JSON.parse(await readFile(from, 'utf8')) as Api;
  const address = `${from.replace(/\/+$/, '')}/api/openapi.json`;
  const answer = await fetch(address);
  if (!answer.ok) throw new Error(`${address} answered ${answer.status}.`);
  return (await answer.json()) as Api;
}

export function resolved(api: Api, schema: Schema): Schema {
  if (schema.$ref === undefined) return schema;
  const found = api.components.schemas[schema.$ref.split('/').at(-1) ?? ''];
  if (!found) throw new Error(`The API file has no ${schema.$ref}.`);
  return { ...resolved(api, found), ...(schema.description ? { description: schema.description } : {}) };
}

export function actionOf(api: Api, name: string): Action {
  for (const [path, methods] of Object.entries(api.paths))
    for (const [method, operation] of Object.entries(methods)) {
      if (operation.operationId !== name) continue;
      const parameters = (operation.parameters ?? []).map((one) => (one.$ref ? api.components.parameters[one.$ref.split('/').at(-1) ?? ''] : one)).filter((one) => one !== undefined);
      const query = parameters.filter((one) => one.in === 'query');
      return {
        name,
        path,
        method: method.toUpperCase(),
        headers: parameters.filter((one) => one.in === 'header'),
        input: operation.requestBody?.content['application/json'].schema ?? {
          type: 'object',
          properties: Object.fromEntries(query.map((one) => [one.name, { ...one.schema, ...(one.description ? { description: one.description } : {}) }])),
          required: query.filter((one) => one.required).map((one) => one.name),
          additionalProperties: false,
        },
        output: operation.responses['200']?.content?.['application/json'].schema ?? {},
        scopes: operation.security?.flatMap((one) => one.oauth2 ?? []) ?? [],
      };
    }
  throw new Error(`The API file has no action ${name}.`);
}

const kindOf = (value: Json): string => (value === null ? 'null' : Array.isArray(value) ? 'array' : typeof value);

export function misfits(api: Api, given: Schema, value: Json, sent: boolean, at = ''): string[] {
  const schema = resolved(api, given);
  if (typeof value === 'string' && value.includes('{{')) return [];
  const inner = (one: Schema): string[] => misfits(api, one, value, sent, at);
  const wrong: string[] = (schema.allOf ?? []).flatMap(inner);
  const choices = schema.anyOf ?? schema.oneOf;
  if (choices && !choices.some((one) => inner(one).length === 0)) wrong.push(`${at || 'it'} fits no choice`);
  const kinds = [schema.type ?? []].flat();
  const kind = kindOf(value);
  if (kinds.length > 0 && !kinds.includes(kind) && !(kinds.includes('integer') && Number.isInteger(value))) return [...wrong, `${at || 'it'} is ${kind}, not ${kinds.join(' or ')}`];
  if ((schema.enum && !schema.enum.includes(value)) || (schema.const !== undefined && schema.const !== value)) wrong.push(`${at} cannot be ${JSON.stringify(value)}`);
  if (Array.isArray(value)) {
    const { items } = schema;
    if (items) wrong.push(...value.flatMap((one, index) => misfits(api, items, one, sent, `${at}[${index}]`)));
  } else if (value !== null && typeof value === 'object') {
    const { properties, additionalProperties: more } = schema;
    for (const [name, one] of Object.entries(value)) {
      const place = at ? `${at}.${name}` : name;
      const own = properties?.[name] ?? (typeof more === 'object' ? more : undefined);
      if (own) wrong.push(...misfits(api, own, one, sent, place));
      else if (properties && more !== true) wrong.push(`${place} is unknown`);
    }
    if (sent) for (const name of schema.required ?? []) if (!(name in value)) wrong.push(`${at ? `${at}.` : ''}${name} is missing`);
  }
  return wrong;
}
