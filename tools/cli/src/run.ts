// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { parseArgs } from 'node:util';
import { readable, safe } from './print.ts';
import { siteFolder } from './upload.ts';

const UPLOAD = 'sites.projects.upload';

export interface CliFlag {
  name: string;
  property: string;
  type: 'string' | 'number' | 'integer' | 'boolean' | 'json';
  multiple: boolean;
  required: boolean;
  description?: string;
  acceptsBareString?: true;
  choices?: string[];
}

export interface CliCommand {
  tool: string;
  words: string[];
  title: string;
  description: string;
  changes: boolean;
  flags: CliFlag[];
}

export interface CliManifest {
  commands: CliCommand[];
}

export interface CliCallOptions {
  operationId?: string;
  approvalId?: string;
  subAccountId?: string;
}

export type CliCall = (
  tool: string,
  input: unknown,
  options: CliCallOptions,
) => Promise<{ data: unknown; operation: { id: string; replayed: boolean; note?: string; entryId?: string } | null }>;

export interface CliIo {
  stdout(text: string): void;
  stderr(text: string): void;
  columns?: number;
}

export async function runCli(argv: readonly string[], deps: { manifest: CliManifest; call: CliCall; io: CliIo; stdin?: () => Promise<string> }): Promise<number> {
  const { manifest, call, io } = deps;
  const firstFlag = argv.findIndex((arg) => arg.startsWith('-'));
  const words = firstFlag === -1 ? [...argv] : argv.slice(0, firstFlag);
  const rest = firstFlag === -1 ? [] : argv.slice(firstFlag);
  const command = manifest.commands.find((candidate) => candidate.words.join(' ') === words.join(' '));

  if (!command) {
    if (words.length) io.stderr(`Unknown command "${words.join(' ')}".`);
    io.stderr(`Commands:\n${manifest.commands.map((entry) => `  ${entry.words.join(' ')}  ${entry.title}`).join('\n')}`);
    return 2;
  }

  let values: Record<string, unknown>;
  try {
    values = parseArgs({
      args: [...rest],
      strict: true,
      allowPositionals: false,
      allowNegative: true,
      options: {
        ...(command.tool === UPLOAD ? { path: { type: 'string' as const } } : {}),
        json: { type: 'boolean' },
        help: { type: 'boolean', short: 'h' },
        input: { type: 'string' },
        'operation-id': { type: 'string' },
        'approval-id': { type: 'string' },
        'sub-account': { type: 'string' },
        ...Object.fromEntries(
          command.flags.map((flag) => [flag.name, { type: flag.type === 'boolean' ? 'boolean' : 'string', multiple: flag.multiple }]),
        ),
      },
    }).values;
  } catch (error) {
    io.stderr(`${(error as Error).message}\n${usage(command)}`);
    return 2;
  }
  if (values['help'] === true) {
    io.stdout(usage(command));
    return 0;
  }

  let input: Record<string, unknown> = {};
  try {
    if (typeof values['input'] === 'string') input = wholeInput(values['input'] === '-' && deps.stdin ? await deps.stdin() : values['input']);
    for (const flag of command.flags) {
      const value = values[flag.name];
      if (value === undefined) continue;
      input[flag.property] = Array.isArray(value) ? value.map((item) => convert(flag, item)) : convert(flag, value);
    }
    if (command.tool === UPLOAD && typeof values['path'] === 'string') {
      if (['files', 'html', 'zipBase64', 'fileId'].some((key) => input[key] !== undefined)) throw new Error('Choose --path or another upload source.');
      input['files'] = await siteFolder(values['path']);
    }
  } catch (error) {
    io.stderr(`${(error as Error).message}\n${usage(command)}`);
    return 2;
  }

  const json = values['json'] === true;
  const options: CliCallOptions = {};
  if (typeof values['operation-id'] === 'string') options.operationId = values['operation-id'];
  if (typeof values['approval-id'] === 'string') options.approvalId = values['approval-id'];
  if (typeof values['sub-account'] === 'string') options.subAccountId = values['sub-account'];
  try {
    const result = await call(command.tool, input, options);
    io.stdout(json ? JSON.stringify(result.data, null, 2) : readable(result.data, io.columns));
    if (result.operation?.note) io.stderr(result.operation.note);
    if (result.operation?.entryId) io.stderr(`Activity log entry: ${result.operation.entryId}`);
    return 0;
  } catch (error) {
    const body = errorBody(error);
    io.stderr(json ? JSON.stringify({ error: body }, null, 2) : plainError(body));
    return 1;
  }
}

function wholeInput(text: string): Record<string, unknown> {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    value = undefined;
  }
  if (value === null || typeof value !== 'object' || Array.isArray(value)) throw new Error('--input must be a JSON object, such as {"limit": 5}.');
  return value as Record<string, unknown>;
}

function convert(flag: CliFlag, value: unknown): unknown {
  if (typeof value !== 'string') return value;
  if (flag.type === 'number' || flag.type === 'integer') {
    const number = Number(value);
    if (Number.isNaN(number) || (flag.type === 'integer' && !Number.isInteger(number))) {
      throw new Error(`--${flag.name} must be ${flag.type === 'integer' ? 'a whole number' : 'a number'}.`);
    }
    return number;
  }
  if (flag.type === 'json') {
    if (flag.acceptsBareString && !value.trimStart().startsWith('"')) return value;
    try {
      return JSON.parse(value) as unknown;
    } catch {
      if (flag.acceptsBareString) return value;
      throw new Error(`--${flag.name} must be JSON.`);
    }
  }
  if (flag.choices && !flag.choices.includes(value)) {
    throw new Error(`--${flag.name} must be one of: ${flag.choices.join(', ')}.`);
  }
  return value;
}

function usage(command: CliCommand): string {
  const flags = command.flags.map((flag) => {
    const kind = flag.type === 'boolean' ? '' : ` <${flag.choices ? flag.choices.join('|') : flag.acceptsBareString ? 'string' : flag.type}>`;
    const notes = [flag.required ? 'required' : '', flag.multiple ? 'repeatable' : ''].filter(Boolean).join(', ');
    return `  --${flag.type === 'boolean' ? `[no-]${flag.name}` : flag.name}${kind}${notes ? `  (${notes})` : ''}${flag.description ? `  ${flag.description}` : ''}`;
  });
  if (command.tool === UPLOAD) flags.unshift('  --path <folder>  read built Site files locally, including index.html');
  const common = ['  --input <json>  the whole input as JSON, or - to read it from stdin', '  --sub-account <id>  the Sub-account to act in', '  --json  print JSON'];
  if (command.changes) common.push('  --operation-id <id>  reuse to retry safely');
  return [`${command.words.join(' ')}: ${command.title}`, command.description, ...flags, ...common].join('\n');
}

interface ErrorBody {
  code: string;
  message: string;
  fields?: { path: string; message: string }[];
  suggestions?: string[];
  approval?: { id: string; url?: string };
  next?: string;
}

function errorBody(error: unknown): ErrorBody {
  if (error && typeof error === 'object' && 'error' in error) {
    const body = (error).error;
    if (body && typeof body === 'object' && 'code' in body && 'message' in body) return body as ErrorBody;
  }
  return { code: 'network', message: error instanceof Error ? error.message : String(error) };
}

function plainError(body: ErrorBody): string {
  const lines = [`Error (${body.code}): ${body.message}`];
  for (const field of body.fields ?? []) lines.push(`  ${field.path}: ${field.message}`);
  if (body.suggestions?.length) lines.push(`  Did you mean: ${body.suggestions.join(', ')}`);
  if (body.approval) lines.push(`  Approval id: ${body.approval.id}${body.approval.url ? ` (${body.approval.url})` : ''}`);
  if (body.next) lines.push(`  Next: ${body.next}`);
  return safe(lines.join('\n'));
}
