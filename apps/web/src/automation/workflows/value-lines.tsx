// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { displayPhone } from '@mados/shared/phone';
import { TOOL_TITLES } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { Formatters } from '../../i18n/format.ts';
import type { MessageKey, Translate } from '../../i18n/translator.ts';
import { PersonName } from '../../shared/people.tsx';
import { plainKey } from '../../shared/plain-key.ts';
import { stepOutputs } from './forms/conditions.tsx';
import type { Step } from './types.ts';

const FIELD_WORDS: Readonly<Record<string, MessageKey>> = {
  name: 'automation.panel.name',
  disabled: 'automation.panel.switchedOff',
  channel: 'automation.panel.send.channel',
  from: 'automation.panel.send.from',
  fromName: 'automation.panel.fromName',
  subject: 'automation.panel.subject',
  previewText: 'automation.panel.send.previewText',
  cc: 'automation.panel.send.cc',
  bcc: 'automation.panel.send.bcc',
  mediaFileIds: 'automation.panel.send.files',
  body: 'automation.panel.message',
  message: 'automation.panel.message',
  'note.body': 'automation.panel.noteBody',
  'webhook.body': 'automation.panel.webhook.body',
  'task.title': 'automation.panel.taskTitle',
  'notify.title': 'automation.panel.notifyTitle',
  'notify.to': 'automation.panel.notify.to',
  description: 'automation.panel.description',
  assignee: 'automation.panel.manualAssignee',
  tags: 'automation.panel.tags',
  field: 'automation.panel.field',
  value: 'automation.panel.value',
  op: 'automation.panel.conditionOp',
  for: 'automation.panel.waitTime',
  next: 'automation.panel.nextStep',
  branches: 'automation.panel.branches',
  'branches.name': 'automation.panel.branchName',
  percent: 'automation.panel.percent',
  'goto.target': 'automation.panel.gotoTarget',
  whenUnmet: 'automation.panel.whenUnmet',
  method: 'automation.panel.method',
  url: 'automation.panel.url',
  headers: 'automation.panel.webhook.headers',
  credentialId: 'automation.panel.webhook.credential',
  safeToRepeat: 'automation.panel.webhook.safeToRepeat',
  'code.source': 'automation.panel.source',
  'ai.source': 'automation.panel.aiSource',
  'opportunity.source': 'automation.panel.opportunitySource',
  inputs: 'automation.panel.inputs',
  'formatter.inputs': 'automation.panel.formatterInputs',
  'formatter.op': 'automation.panel.formatterOp',
  'formatter.output': 'automation.panel.formatterOutput',
  allowHosts: 'automation.panel.allowHosts',
  userIds: 'automation.panel.assignTo',
  turns: 'automation.panel.assign.turns',
  keepExisting: 'automation.panel.assign.keep',
  pipelineId: 'automation.panel.pipeline',
  stageId: 'automation.panel.stage',
  calendarId: 'automation.panel.calendar',
  opportunityName: 'automation.panel.opportunityName',
  ownerId: 'automation.panel.dealOwner',
  allowSeveral: 'automation.panel.allowSeveral',
  tool: 'automation.panel.toolName',
};

export type Words = (path: readonly string[]) => string;

const OWN_NAMES: ReadonlySet<string> = new Set(['headers', 'body', 'inputs']);

const plain = (path: readonly string[], known: MessageKey | undefined, t: Translate): string => {
  const key = path.at(-1) ?? '';
  if (path.slice(0, -1).some((part) => OWN_NAMES.has(part))) return key;
  return known ? t(known) : (/^[a-z][A-Za-z]*$/.test(key) ? plainKey(key) : key);
};

export const fieldWords = (kind: string, t: Translate): Words => (path) => {
  const key = path.at(-1) ?? '';
  return plain(path, FIELD_WORDS[`${path.length > 1 ? path[0] : kind}.${key}`] ?? FIELD_WORDS[key], t);
};

export const outputWords = (step: Step | undefined, t: Translate): Words => {
  const known = new Map((step ? stepOutputs(step) : []).map((kept) => [kept.name, kept.label]));
  return (path) => (step?.kind === 'code' ? (path.at(-1) ?? '') : plain(path, known.get(path.join('.')), t));
};

const PEOPLE = /^(userIds?|ownerId|assigneeId|approverIds|followerIds|mentionIds|turns)$/;
const ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const INSTANT = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d+)?)?(Z|[+-]\d{2}:\d{2})$/;

export interface ValueLine {
  path: string;
  label: string;
  text: string;
  people: string[];
}

const isId = (value: unknown): value is string => typeof value === 'string' && ID.test(value);

function said(key: string, value: unknown, t: Translate, format: Formatters): string {
  if (typeof value === 'boolean') return t(value ? 'records.value.yes' : 'records.value.no');
  const text = String(value);
  if (INSTANT.test(text)) return format.dateTime(new Date(text));
  if (key === 'outcome') return t(`automation.outcome.${text}` as MessageKey) || text;
  if (key === 'channel') return t(`conversations.channel.${text}` as MessageKey) || text;
  if (key === 'tool') return TOOL_TITLES[text] ?? text;
  return text;
}

export function linesOf(value: unknown, words: Words, t: Translate, format: Formatters, path: readonly string[] = []): ValueLine[] {
  const key = path.findLast((part) => !/^\d+$/.test(part)) ?? '';
  const line = (text: string, people: string[] = []): ValueLine[] => {
    const parts: string[] = [];
    path.forEach((part, i) => {
      if (/^\d+$/.test(part) && parts.length) parts.push(`${parts.pop()} ${Number(part) + 1}`);
      else parts.push(words(path.slice(0, i + 1)));
    });
    return [{ path: path.join('.'), label: parts.join(' · '), text, people }];
  };
  if (value === null || value === undefined || value === '') return [];
  if (isId(value)) return PEOPLE.test(key) ? line('', [value]) : [];
  if (Array.isArray(value)) {
    const items = value as unknown[];
    if (items.some((item) => item !== null && typeof item === 'object')) {
      const each = items.map((item, i) => linesOf(item, words, t, format, [...path, String(i)]));
      if (each.every((lines) => lines.length === 1 && lines[0]?.path.endsWith('.name'))) return line(each.map((lines) => lines[0]?.text ?? '').join(', '));
      return each.flat();
    }
    if (PEOPLE.test(key) && items.some(isId)) return line('', items.filter(isId));
    const shown = items.filter((item) => item !== null && item !== '' && !isId(item)).map((item) => said(key, item, t, format));
    return shown.length ? line(shown.join(', ')) : [];
  }
  if (typeof value === 'object') {
    const held = value as Record<string, unknown>;
    if (typeof held['amountMicros'] === 'number') return line(typeof held['currency'] === 'string' ? format.micros(held['amountMicros'], held['currency']) : format.number(held['amountMicros'] / 1_000_000));
    if (typeof held['amount'] === 'number' && typeof held['unit'] === 'string') {
      const unit = t(`automation.unit.${held['unit']}` as MessageKey, { count: held['amount'] }) || held['unit'];
      return line(t('automation.summary.waitFor', { amount: format.number(held['amount']), unit }));
    }
    return Object.entries(held).flatMap(([name, inner]) => linesOf(inner, words, t, format, [...path, name]));
  }
  return line(said(key, value, t, format));
}

export function LineValue({ line }: { line: ValueLine }) {
  if (line.people.length === 0) return <>{line.text}</>;
  return (
    <>
      {line.people.map((id, i) => (
        <span key={id}>
          {i > 0 ? ', ' : ''}
          <PersonName userId={id} />
        </span>
      ))}
    </>
  );
}

export function ValueLines({ lines }: { lines: readonly ValueLine[] }) {
  return (
    <dl className="flex flex-col gap-1 text-caption">
      {lines.map((line) => (
        <div key={line.path} className="flex flex-wrap gap-x-1.5">
          {line.label ? <dt className="text-text-muted">{line.label}</dt> : null}
          <dd className="min-w-0 whitespace-pre-wrap break-words text-text">
            <LineValue line={line} />
          </dd>
        </div>
      ))}
    </dl>
  );
}

export function StepEffects({ sends, changes }: { sends: readonly { channel: string; to: string; body: string }[]; changes: readonly { tool: string; input: unknown }[] }) {
  const { t } = useApp();
  return (
    <>
      {sends.map((send, i) => (
        <p key={`s-${i}`} className="text-caption text-text-secondary">
          {t('automation.test.send', { channel: t(`conversations.channel.${send.channel}` as MessageKey) || send.channel, to: displayPhone(send.to), body: send.body })}
        </p>
      ))}
      {changes.map((change, i) => (
        <p key={`c-${i}`} className="text-caption text-text-secondary">
          {t('automation.test.change', { tool: TOOL_TITLES[change.tool] ?? plainKey(change.tool.split('.').at(-1) ?? change.tool) })}
        </p>
      ))}
    </>
  );
}

export function PrintedLines({ printed }: { printed: readonly string[] }) {
  const { t } = useApp();
  return (
    <div className="flex flex-col gap-1 text-caption">
      <span className="text-text-muted">{t('automation.history.printed')}</span>
      <pre className="max-h-40 overflow-auto whitespace-pre-wrap break-words font-mono text-mono-small text-text">{printed.join('\n')}</pre>
    </div>
  );
}
