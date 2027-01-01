// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Combobox, Icon, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { Plus, Trash2 } from 'lucide-react';
import { useEffect, useId, useState } from 'react';
import { useToolQuery } from '../../../api/api-context.tsx';
import { TOOL_TITLES } from '../../../api/tools.generated.ts';
import { useApp } from '../../../app-context.tsx';
import { useSettingsChange } from '../../../settings/access.tsx';
import { caretAfter, MergeFieldPicker, textBox, withMergeFieldAt } from '../../../shared/merge-fields.tsx';
import { useWalletPassChoices } from '../../../shared/wallet-passes.ts';
import { changeQuestion, filled, useConfirm } from '../confirm.tsx';
import { Choice, Field, fromLines, lines, obj, str, SwitchRow, TextField, type FormProps } from './fields.tsx';

const METHODS = ['GET', 'POST', 'PUT', 'PATCH', 'DELETE'] as const;

const bodyText = (body: unknown): string => (body === undefined ? '' : typeof body === 'string' ? body : JSON.stringify(body, null, 2));
function bodyOf(text: string): unknown {
  if (text.trim() === '') return undefined;
  try {
    return JSON.parse(text) as unknown;
  } catch {
    return text;
  }
}

function Headers({ value, onChange, readOnly }: { value: Record<string, string>; onChange: (headers: Record<string, string>, soon?: boolean) => void; readOnly: boolean }) {
  const { t } = useApp();
  const baseId = useId();
  const [rows, setRows] = useState<[string, string][]>(() => Object.entries(value));
  const saved = JSON.stringify(value);
  useEffect(() => {
    setRows((current) => [...Object.entries(JSON.parse(saved) as Record<string, string>), ...current.filter(([name]) => name.trim() === '')]);
  }, [saved]);
  const write = (next: [string, string][], soon = true) => {
    setRows(next);
    onChange(Object.fromEntries(next.filter(([name]) => name.trim() !== '').map(([name, v]) => [name.trim(), v])), soon);
  };
  return (
    <fieldset className="flex flex-col gap-2" data-testid="webhook-headers">
      <legend className="text-small-medium text-text">{t('automation.panel.webhook.headers')}</legend>
      <p className="text-caption text-text-muted">{t('automation.panel.webhook.headersHint')}</p>
      {rows.map(([name, v], i) => (
        <div key={i} className="flex flex-col gap-1">
          <div className="flex items-center gap-2">
            <Input aria-label={t('automation.panel.webhook.headerName')} placeholder={t('automation.panel.webhook.headerName')} value={name} readOnly={readOnly} onChange={(e) => write(rows.map((r, n) => (n === i ? [e.target.value, r[1]] : r)))} />
            <Input id={`${baseId}-value-${i}`} aria-label={t('automation.panel.webhook.headerValue')} placeholder={t('automation.panel.webhook.headerValue')} value={v} readOnly={readOnly} onChange={(e) => write(rows.map((r, n) => (n === i ? [r[0], e.target.value] : r)))} />
            {!readOnly ? (
              <Button size="icon-sm" variant="ghost" aria-label={t('automation.panel.webhook.removeHeader')} onClick={() => write(rows.filter((_, n) => n !== i), false)}>
                <Icon icon={Trash2} size="sm" />
              </Button>
            ) : null}
          </div>
          {!readOnly ? (
            <MergeFieldPicker
              onPick={(field) => {
                const box = textBox(`${baseId}-value-${i}`);
                const put = withMergeFieldAt(v, field, box);
                write(rows.map((r, n) => (n === i ? [r[0], put.text] : r)), false);
                caretAfter(box, put.caret);
              }}
            />
          ) : null}
        </div>
      ))}
      {!readOnly ? (
        <Button size="sm" variant="ghost" className="self-start" onClick={() => setRows([...rows, ['', '']])} data-testid="webhook-add-header">
          <Icon icon={Plus} size="sm" />
          {t('automation.panel.webhook.addHeader')}
        </Button>
      ) : null}
    </fieldset>
  );
}

const NO_CREDENTIAL = '\u0000none';

function Credential({ bindingKey, secret, value, onChange, readOnly }: { bindingKey: string; secret?: string; value: string; onChange: (id: string | undefined) => void; readOnly: boolean }) {
  const { t, format } = useApp();
  const { workflowId } = useParams({ strict: false });
  const workflow = useToolQuery('workflows.get', workflowId ? { id: workflowId } : null).data;
  const unconfirmed = workflow?.bindings.find((b) => b.key === bindingKey && b.value === null);
  const { change } = useSettingsChange();
  const choose = (id: string) => {
    if (workflow && unconfirmed && id === value)
      void change({ tool: 'workflows.update', input: { id: workflow.id, bindings: { [unconfirmed.key]: id } }, manage: false, done: () => t('automation.save.saved'), refresh: ['workflows.get', 'workflows.validate'] });
    else onChange(id === NO_CREDENTIAL ? undefined : id);
  };
  const credentials = useToolQuery('workflows.credentials.list', {}).data?.credentials;
  const label = secret ? `${t('automation.panel.webhook.credential')}: ${secret}` : t('automation.panel.webhook.credential');
  const now = Date.now();
  return (
    <Field label={label}>
      {(id) => (
        <Select value={unconfirmed ? '' : value || NO_CREDENTIAL} disabled={readOnly} onValueChange={choose}>
          <SelectTrigger id={id} aria-label={label} data-testid="webhook-credential">
            <SelectValue placeholder={t('automation.panel.choose')} />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={NO_CREDENTIAL}>{t('automation.panel.webhook.noCredential')}</SelectItem>
            {value && credentials && !credentials.some((c) => c.id === value) ? <SelectItem value={value}>{t('automation.trigger.gone')}</SelectItem> : null}
            {credentials?.map((c) => (
              <SelectItem key={c.id} value={c.id}>
                {c.expiresAt !== null && Date.parse(c.expiresAt) <= now ? t('automation.panel.webhook.expired', { name: c.name, date: format.date(new Date(c.expiresAt)) }) : c.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      )}
    </Field>
  );
}

export function WebhookForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const method = (METHODS as readonly string[]).includes(str(step['method'])) ? (str(step['method']) as (typeof METHODS)[number]) : 'POST';
  const [body, setBody] = useState(() => bodyText(step['body']));
  return (
    <>
      <Choice label={t('automation.panel.method')} value={method} options={METHODS} disabled={readOnly} words={(m) => m} onChange={(m) => set({ method: m, body: m === 'GET' ? undefined : bodyOf(body) }, false)} />
      <TextField label={t('automation.panel.url')} value={str(step['url'])} type="url" readOnly={readOnly} onChange={(url, soon) => set({ url }, soon)} />
      <Headers value={obj(step['headers']) as Record<string, string>} readOnly={readOnly} onChange={(headers, soon) => set({ headers }, soon)} />
      {method !== 'GET' ? (
        <Field label={t('automation.panel.webhook.body')}>
          {(id) => (
            <>
              <Textarea
                id={id}
                rows={6}
                className="font-mono text-mono-small"
                value={body}
                readOnly={readOnly}
                onChange={(e) => {
                  setBody(e.target.value);
                  set({ body: bodyOf(e.target.value) });
                }}
              />
              {!readOnly ? (
                <MergeFieldPicker
                  onPick={(field) => {
                    const box = textBox(id);
                    const put = withMergeFieldAt(body, field, box);
                    setBody(put.text);
                    set({ body: bodyOf(put.text) }, false);
                    caretAfter(box, put.caret);
                  }}
                />
              ) : null}
            </>
          )}
        </Field>
      ) : null}
      <Credential bindingKey={`${step.id}.credentialId`} value={str(step['credentialId'])} readOnly={readOnly} onChange={(credentialId) => set({ credentialId }, false)} />
      <SwitchRow label={t('automation.panel.webhook.safeToRepeat')} hint={t('automation.panel.webhook.safeToRepeatHint')} checked={step['safeToRepeat'] === true} disabled={readOnly} onChange={(on) => set({ safeToRepeat: on }, false)} />
    </>
  );
}

export function CodeForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const inputs = (step['inputs'] as Record<string, string> | undefined) ?? {};
  const secrets = (step['secrets'] as Record<string, string> | undefined) ?? {};
  return (
    <>
      <TextField label={t('automation.panel.source')} value={str(step['source'])} multiline mono merge={false} hint={t('automation.panel.sourceHint')} readOnly={readOnly} onChange={(source, soon) => set({ source }, soon)} />
      <Field label={t('automation.panel.inputs')} hint={t('automation.panel.inputsHint')}>
        {(id) => (
          <Textarea
            id={id}
            rows={3}
            className="font-mono text-mono-small"
            value={Object.entries(inputs).map(([k, v]) => `${k}=${v}`).join('\n')}
            readOnly={readOnly}
            onChange={(e) => set({ inputs: Object.fromEntries(e.target.value.split('\n').filter((l) => l.includes('=')).map((l) => [l.slice(0, l.indexOf('=')).trim(), l.slice(l.indexOf('=') + 1).trim()])) })}
          />
        )}
      </Field>
      <Field label={t('automation.panel.allowHosts')} hint={t('automation.panel.allowHostsHint')}>
        {(id) => <Textarea id={id} rows={3} className="font-mono text-mono-small" value={lines(step['allowHosts'])} readOnly={readOnly} onChange={(e) => set({ allowHosts: fromLines(e.target.value) })} />}
      </Field>
      {Object.entries(secrets).map(([name, id]) => (
        <Credential
          key={name}
          bindingKey={`${step.id}.secrets.${name}`}
          secret={name}
          value={id}
          readOnly={readOnly}
          onChange={(chosen) => set({ secrets: Object.fromEntries(Object.entries({ ...secrets, [name]: chosen }).filter(([, v]) => v)) }, false)}
        />
      ))}
    </>
  );
}

export function ToolForm({ step, definition, set, readOnly }: FormProps) {
  const { t, format } = useApp();
  const listed = useToolQuery('workflows.tools.list', {}).data?.tools;
  const tools = useWalletPassChoices(listed ?? []);
  const name = str(step['tool']);
  const confirm = useConfirm();
  const choose = async (tool: string) => {
    if (tool !== name && filled(step['input']) && !(await confirm.ask(changeQuestion(definition, t('automation.confirm.tool.title'), [], t, format.list)))) return;
    set({ tool, input: tool === name ? step['input'] : {} }, false);
  };
  return (
    <Field label={t('automation.panel.toolName')} hint={t('automation.panel.toolHint')}>
      {(id) => (
        <>
        {confirm.dialog}
        <Combobox
          id={id}
          options={tools.map((tool) => ({ id: tool.name, label: tool.description || tool.name, hint: tool.name, keywords: [tool.name] }))}
          value={name || null}
          {...(TOOL_TITLES[name] || listed ? { valueLabel: TOOL_TITLES[name] ?? t('automation.trigger.gone') } : {})}
          disabled={readOnly}
          onValueChange={(tool) => (tool ? void choose(tool) : undefined)}
          text={{ label: t('automation.panel.toolName'), placeholder: t('automation.panel.toolPick'), search: t('automation.panel.toolSearch'), empty: t('automation.panel.toolNone') }}
        />
        </>
      )}
    </Field>
  );
}
