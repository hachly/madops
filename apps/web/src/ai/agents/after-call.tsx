// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Combobox, Icon, Input, Tag } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { Plus, X } from 'lucide-react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { ListedPicker, useListed, WORKFLOWS } from '../../shared/listed-picker.tsx';
import { Field } from '../common.tsx';
import type { AfterCall, LiveAgent } from '../types.ts';
import { standardFieldWords } from './options.ts';
import { SectionCard, useSection } from './section.tsx';

const NOTHING: AfterCall = { fields: [], workflowId: null };
const SELF_EXPLANATORY = ['name', 'phone', 'email'];
const STANDARD = [...SELF_EXPLANATORY, 'address', 'city', 'companyName', 'dateOfBirth'];
const MOST_FIELDS = 30;
const HINT_MAX = 300;
const NEVER_SPOKEN = ['file', 'calculated', 'users'];
const offline = (workflow: { status: string } | undefined) => workflow?.status === 'draft' || workflow?.status === 'unpublished';

export function AfterCallSection({ agent, subAccountId }: { agent: LiveAgent; subAccountId: string }) {
  const { t } = useApp();
  const custom = useToolQuery('custom-fields.list', { kind: 'contact' });
  const s = useSection(
    agent,
    'after-call',
    (a) => a.afterCall ?? NOTHING,
    (afterCall) => ({ afterCall }),
  );
  const { fields, workflowId } = s.draft;
  const unpublished = offline(useListed(WORKFLOWS, workflowId === null ? [] : [workflowId]).row(workflowId ?? ''));
  const setFields = (next: AfterCall['fields']) => s.setDraft({ ...s.draft, fields: next });
  const all = [...STANDARD.map((key) => ({ id: key, label: standardFieldWords(key, t) })), ...(custom.data?.fields ?? []).map((f) => ({ id: f.key, label: f.name }))];
  const unsaved = (custom.data?.fields ?? []).filter((f) => NEVER_SPOKEN.includes(f.type)).map((f) => f.key);
  const label = (key: string) => all.find((f) => f.id === key)?.label ?? t(custom.data ? 'shared.record.gone' : 'shared.loading');
  const remove = (key: string) => setFields(fields.filter((f) => f.key !== key));
  const problem = (key: string) => s.problem(`afterCall.fields.${fields.findIndex((f) => f.key === key)}.key`);
  const plain = fields.filter((f) => f.hint === null && SELF_EXPLANATORY.includes(f.key));
  const hinted = fields.filter((f) => !plain.includes(f));
  return (
    <SectionCard id="after-call" title={t('ai.agent.section.afterCall')} fixed state={s}>
      <Field label={t('ai.agent.after.save')} error={hinted.some((f) => problem(f.key)) ? null : s.problem('afterCall.fields')}>
        <div className="flex flex-wrap items-center gap-1 py-1">
          {plain.map(({ key }) => (
            <Tag key={key} removeLabel={t('shared.person.remove', { name: label(key) })} onRemove={() => remove(key)}>
              {label(key)}
            </Tag>
          ))}
          {fields.length < MOST_FIELDS ? (
            <Combobox
              options={all.filter((o) => !unsaved.includes(o.id) && !fields.some((f) => f.key === o.id))}
              value={null}
              onValueChange={(key) => (key === null ? undefined : setFields([...fields, { key, hint: null }]))}
              loading={custom.loading}
              text={{ label: t('ai.agent.after.add'), placeholder: '', search: t('ai.agent.after.find'), empty: t('shared.record.empty'), loading: t('shared.loading') }}
              testId="after-call-fields"
              trigger={
                <Button size="sm" data-testid="after-call-add">
                  <Icon icon={Plus} size="sm" />
                  {t('ai.agent.after.add')}
                </Button>
              }
            />
          ) : null}
        </div>
        {hinted.length > 0 ? (
          <ul className="flex flex-col gap-2 pb-1">
            {hinted.map(({ key, hint }) => (
              <li key={key} className="flex flex-wrap items-center gap-x-2 gap-y-1" data-testid="after-call-field">
                <span className="min-w-0 text-body wrap-anywhere text-text max-sm:flex-1 sm:w-28 sm:shrink-0">{label(key)}</span>
                <Input
                  className="max-sm:order-last max-sm:basis-full sm:min-w-0 sm:flex-1"
                  aria-label={`${label(key)}: ${t('ai.agent.after.hint')}`}
                  placeholder={t('ai.agent.after.hint')}
                  maxLength={HINT_MAX}
                  value={hint ?? ''}
                  onChange={(e) => setFields(fields.map((f) => (f.key === key ? { key, hint: e.target.value || null } : f)))}
                />
                <Button size="icon-sm" variant="ghost" aria-label={t('shared.person.remove', { name: label(key) })} onClick={() => remove(key)}>
                  <Icon icon={X} size="sm" />
                </Button>
                {problem(key) ? <p className="order-last basis-full text-small text-danger">{problem(key)}</p> : null}
              </li>
            ))}
          </ul>
        ) : null}
      </Field>
      <Field
        label={t('ai.agent.after.start')}
        htmlFor="after-call-workflow"
        hint={
          unpublished && workflowId !== null ? (
            <>
              {t('ai.agent.after.notPublished')}{' '}
              <Link to="/s/$subAccountId/automation/workflows/$workflowId" params={{ subAccountId, workflowId }} className="text-text-accent hover:underline" data-testid="after-call-workflow-open">
                {t('ai.list.open')}
              </Link>
            </>
          ) : null
        }
        error={s.problem('afterCall.workflowId')}
      >
        <ListedPicker
          of={WORKFLOWS}
          id="after-call-workflow"
          label={t('ai.agent.after.start')}
          value={workflowId}
          onChange={(next) => s.setDraft({ ...s.draft, workflowId: next })}
          none={t('ai.none')}
          hint={(row) => (offline(row) ? t('ai.agent.after.notPublished') : undefined)}
        />
      </Field>
    </SectionCard>
  );
}
