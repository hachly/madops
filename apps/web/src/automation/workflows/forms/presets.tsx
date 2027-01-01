// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Input, Notice } from '@mados/ui';
import { useContext, useState } from 'react';
import { useToolQuery } from '../../../api/api-context.tsx';
import { useOwnCurrency } from '../../../api/boot.ts';
import { useApp } from '../../../app-context.tsx';
import type { MessageKey } from '../../../i18n/translator.ts';
import { useKindConfigs } from '../../../records/page/links.tsx';
import { MoneyInput } from '../../../shared/money-input.tsx';
import { LinearIssueDetails, LinearIssuePlace, linearIssueOf } from '../../../shared/linear-issue.tsx';
import { PeoplePicker, PersonPicker } from '../../../shared/people.tsx';
import { RecordPicker } from '../../../shared/record-picker.tsx';
import { CONTACT, ENROLLED, foundBy, isContact, kindWords, RECORD } from '../steps.ts';
import type { Definition } from '../types.ts';
import { OpportunityPipelineFields, Choice, Field, ids, Named, num, NumberField, omit, obj, str, StepPlace, SwitchRow, TextField, useBusinessCurrency, type FormProps } from './fields.tsx';
import { earlierSteps } from './conditions.tsx';
import { useKindItems } from './target.tsx';

const enrolsOpportunity = (definition: Definition): boolean =>
  definition.triggers.length === 0 || definition.triggers.some((tr) => tr.kind.startsWith('opportunity.') || ['kind', 'fromKind', 'toKind'].some((option) => tr.options[option] === 'opportunity'));

function OpportunityChoice({ stepId, value, definition, onChange, readOnly }: { stepId: string; value: string; definition: Definition; onChange: (recordId: string) => void; readOnly: boolean }) {
  const { t } = useApp();
  const here = useContext(StepPlace);
  const finds = earlierSteps(definition, stepId).filter((s) => s.kind === 'find-opportunity');
  const items = [{ id: ENROLLED, name: t('automation.panel.presets.enrolledOpportunity') }, ...finds.map((s) => ({ id: foundBy(s.id), name: t('automation.panel.presets.foundBy', { step: s.name || t('automation.picker.action.find-opportunity') }) }))];
  const needsFind = (value === '' || value === ENROLLED) && !enrolsOpportunity(definition);
  return (
    <>
      <Named
        label={t('automation.panel.presets.whichOpportunity')}
        value={value}
        items={items}
        readOnly={readOnly}
        onChange={(recordId) => onChange(recordId ?? '')}
      />
      {needsFind ? (
        <Notice
          tone="warning"
          title={t('automation.panel.presets.needsFind')}
          {...(finds.length > 0 ? { description: t('automation.panel.presets.chooseFound') } : {})}
          data-testid="needs-find-opportunity"
          {...(finds.length === 0 && here && !readOnly
            ? {
                action: (
                  <Button
                    size="sm"
                    variant="secondary"
                    data-testid="add-find-opportunity"
                    onClick={() => {
                      const id = here.insertBefore('find-opportunity');
                      if (id !== null) onChange(foundBy(id));
                    }}
                  >
                    {t('automation.panel.presets.addFind')}
                  </Button>
                ),
              }
            : {})}
        />
      ) : null}
    </>
  );
}

export function OpportunityOwnerForm({ step, definition, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  const write = (change: Record<string, unknown>) => set({ input: { ...input, ...change } }, false);
  const clears = input['ownerId'] === null;
  return (
    <>
      <OpportunityChoice stepId={step.id} value={str(input['recordId'])} definition={definition} readOnly={readOnly} onChange={(recordId) => write({ recordId })} />
      {clears ? null : (
        <Field label={t('automation.panel.presets.owner')}>
          {(id) => <PersonPicker id={id} label={t('automation.panel.presets.owner')} value={str(input['ownerId']) || null} disabled={readOnly} onChange={(ownerId) => write({ ownerId: ownerId ?? '' })} />}
        </Field>
      )}
    </>
  );
}

export function OpportunityFollowersForm({ step, definition, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  const write = (change: Record<string, unknown>) => set({ input: { ...input, ...change } }, false);
  return (
    <>
      <OpportunityChoice stepId={step.id} value={str(input['recordId'])} definition={definition} readOnly={readOnly} onChange={(recordId) => write({ recordId })} />
      <Field label={t('automation.panel.presets.followers')}>{(id) => <PeoplePicker id={id} label={t('automation.panel.presets.followers')} value={ids(input['userIds'])} disabled={readOnly} onChange={(userIds) => write({ userIds })} />}</Field>
    </>
  );
}

export function OpportunityUpdateForm({ step, definition, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  const write = (next: Record<string, unknown>) => set({ input: next }, false);
  const saved = num(obj(input['value'])['amountMicros']);
  const currency = useBusinessCurrency();
  return (
    <>
      <OpportunityChoice stepId={step.id} value={str(input['id'])} definition={definition} readOnly={readOnly} onChange={(id) => write({ ...input, id })} />
      <TextField
        label={t('automation.panel.presets.opportunityName')}
        value={str(input['name'])}
        readOnly={readOnly}
        onChange={(name, soon) => set({ input: name === '' ? omit(input, 'name') : { ...input, name } }, soon)}
      />
      <Field label={t('automation.panel.dealValue')}>
        {(id) => (
          <MoneyInput id={id} value={saved ?? null} {...(currency ? { currency } : {})} disabled={readOnly} onChange={(micros) => set({ input: micros === null ? omit(input, 'value') : { ...input, value: { amountMicros: micros } } }, true)} />
        )}
      </Field>
      <TextField label={t('automation.panel.presets.opportunitySource')} value={str(input['source'])} readOnly={readOnly} onChange={(source, soon) => set({ input: source === '' ? omit(input, 'source') : { ...input, source } }, soon)} />
    </>
  );
}

export function OpportunityMoveForm({ step, definition, set, readOnly }: FormProps) {
  const input = obj(step['input']);
  const write = (next: Record<string, unknown>) => set({ input: next }, false);
  return (
    <>
      <OpportunityChoice stepId={step.id} value={str(input['id'])} definition={definition} readOnly={readOnly} onChange={(id) => write({ ...input, id })} />
      <OpportunityPipelineFields
        pipelineId={str(input['pipelineId'])}
        stageId={str(input['stageId'])}
        onPipeline={(pipelineId) => write({ ...omit(input, 'stageId'), pipelineId })}
        onStage={(stageId) => write(stageId === null ? omit(input, 'stageId') : { ...input, stageId })}
        readOnly={readOnly}
      />
    </>
  );
}

const OPPORTUNITY_STATUSES = ['open', 'won', 'lost', 'abandoned'] as const;

export function OpportunityStatusForm({ step, definition, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  const write = (next: Record<string, unknown>) => set({ input: next }, false);
  const status = (OPPORTUNITY_STATUSES as readonly string[]).includes(str(input['status'])) ? (str(input['status']) as (typeof OPPORTUNITY_STATUSES)[number]) : 'won';
  const reasons = useToolQuery('opportunities.lost-reasons.list', status === 'lost' ? {} : null);
  const reasonLabel = t('automation.panel.presets.lostReason');
  return (
    <>
      <OpportunityChoice stepId={step.id} value={str(input['id'])} definition={definition} readOnly={readOnly} onChange={(id) => write({ ...input, id })} />
      <Choice
        label={t('automation.panel.opportunityStatus')}
        value={status}
        options={OPPORTUNITY_STATUSES}
        disabled={readOnly}
        words={(v) => t(`records.opportunity.status.${v}` as MessageKey)}
        onChange={(v) => write(v === 'lost' ? { ...input, status: v } : { ...omit(input, 'lostReason'), status: v })}
      />
      {status === 'lost' && !reasons.data ? (
        <Field label={reasonLabel} hint={reasons.error?.message ?? t('shared.loading')}>
          {(id) => <Input id={id} value={str(input['lostReason'])} disabled aria-busy={reasons.loading} />}
        </Field>
      ) : null}
      {status === 'lost' && reasons.data ? (
        <Named
          label={reasonLabel}
          value={str(input['lostReason'])}
          items={reasons.data.reasons.map((r) => ({ id: r, name: r }))}
          none={t('automation.panel.presets.noLostReason')}
          readOnly={readOnly}
          onChange={(lostReason) => write(lostReason === undefined ? omit(input, 'lostReason') : { ...input, lostReason })}
        />
      ) : null}
    </>
  );
}

export function OpportunityRemoveForm({ step, definition, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  return (
    <>
      <OpportunityChoice stepId={step.id} value={str(input['id'])} definition={definition} readOnly={readOnly} onChange={(id) => set({ input: { ...input, id } }, false)} />
      <p className="text-caption text-text-muted">{t('automation.panel.presets.removeOpportunityHint')}</p>
    </>
  );
}

export function CertificateForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  const templates = useToolQuery('memberships.certificates.templates.list', {}).data?.templates;
  return (
    <Named
      label={t('automation.panel.presets.certificate')}
      value={str(input['templateId'])}
      items={templates?.map((tpl) => ({ id: tpl.id, name: tpl.name || tpl.title }))}
      readOnly={readOnly}
      onChange={(templateId) => set({ input: { ...input, templateId: templateId ?? '' } }, false)}
    />
  );
}

const LINK_TO = ['found', 'record'] as const;

const pickedKind = (label: { fromKind: string; toKind: string } | undefined): string => (label ? (label.toKind !== 'contact' ? label.toKind : label.fromKind) : 'contact');

export function LinkRecordsForm({ step, definition, set, readOnly }: FormProps) {
  const { t } = useApp();
  const removes = step['tool'] === 'records.links.between.remove';
  const input = obj(step['input']);
  const write = (change: Record<string, unknown>) => set({ input: { ...input, ...change } }, false);
  const labels = useToolQuery('records.link-labels.list', {}).data?.labels;
  const kindOf = useKindConfigs();
  const toId = str(input['toId']);
  const [to, setTo] = useState<(typeof LINK_TO)[number]>(toId !== '' && !toId.startsWith('{{') ? 'record' : 'found');
  const [kind, setKind] = useState<string | null>(null);
  const shownKind = kind ?? pickedKind(labels?.find((l) => l.id === str(input['labelId'])));
  const kinds = useKindItems(shownKind);
  const config = kindOf(shownKind);
  const finders = earlierSteps(definition, step.id).filter((s) => s.kind === 'find-create' || s.kind === 'find-opportunity');
  return (
    <>
      <Named
        label={t('automation.panel.presets.linkLabel')}
        value={str(input['labelId'])}
        items={labels?.map((l) => ({ id: l.id, name: l.otherName && l.otherName !== l.name ? `${l.name} / ${l.otherName}` : l.name }))}
        readOnly={readOnly}
        onChange={(labelId) => {
          setKind(null);
          write({ labelId: labelId ?? '' });
        }}
      />
      <Choice
        label={t(removes ? 'automation.panel.presets.linkedTo' : 'automation.panel.presets.linkTo')}
        value={to}
        options={LINK_TO}
        disabled={readOnly}
        words={(v) => t(`automation.panel.presets.linkTo.${v}` as MessageKey)}
        onChange={(v) => {
          setTo(v);
          write({ toId: '' });
        }}
      />
      {to === 'found' ? (
        <Named
          label={t('automation.panel.presets.foundRecord')}
          value={toId}
          items={finders.map((s) => ({ id: foundBy(s.id), name: s.name || t(kindWords(s)) }))}
          readOnly={readOnly}
          onChange={(id) => write({ toId: id ?? '' })}
        />
      ) : (
        <>
          <Named
            label={t('automation.panel.target.kind')}
            value={shownKind}
            items={kinds}
            readOnly={readOnly}
            onChange={(k) => {
              setKind(k ?? 'contact');
              write({ toId: '' });
            }}
          />
          {config ? (
            <Field label={t('automation.panel.presets.record')}>
              {(id) => <RecordPicker id={id} kind={config} label={t('automation.panel.presets.record')} value={toId || null} disabled={readOnly} onChange={(recordId) => write({ toId: recordId ?? '' })} />}
            </Field>
          ) : null}
        </>
      )}
    </>
  );
}

const MERGE_WITH = ['found', 'record'] as const;
const MERGE_KEEPS = ['enrolled', 'other'] as const;

export function MergeContactsForm({ step, definition, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  const kindOf = useKindConfigs();
  const config = kindOf('contact');
  const keepId = str(input['keepId']);
  const mergeId = str(input['mergeId']);
  const keeps: (typeof MERGE_KEEPS)[number] = !isContact(keepId) && isContact(mergeId) ? 'other' : 'enrolled';
  const enrolled = keeps === 'enrolled' ? keepId || CONTACT : mergeId;
  const other = keeps === 'enrolled' ? mergeId : keepId;
  const write = (side: (typeof MERGE_KEEPS)[number], otherId: string) =>
    set({ input: { ...input, ...(side === 'enrolled' ? { keepId: enrolled, mergeId: otherId } : { keepId: otherId, mergeId: enrolled }) } }, false);
  const [withWhom, setWithWhom] = useState<(typeof MERGE_WITH)[number]>(other !== '' && !other.startsWith('{{') ? 'record' : 'found');
  const finders = earlierSteps(definition, step.id).filter((s) => s.kind === 'find-create' && (s['recordKind'] ?? 'contact') === 'contact');
  return (
    <>
      <Choice
        label={t('automation.panel.presets.mergeWith')}
        value={withWhom}
        options={MERGE_WITH}
        disabled={readOnly}
        words={(v) => t(`automation.panel.presets.mergeWith.${v}` as MessageKey)}
        onChange={(v) => {
          setWithWhom(v);
          write(keeps, '');
        }}
      />
      {withWhom === 'found' ? (
        <Named
          label={t('automation.panel.presets.foundRecord')}
          value={other}
          items={finders.map((s) => ({ id: foundBy(s.id), name: s.name || t(kindWords(s)) }))}
          readOnly={readOnly}
          onChange={(id) => write(keeps, id ?? '')}
        />
      ) : config ? (
        <Field label={t('automation.panel.presets.mergeContact')}>
          {(id) => <RecordPicker id={id} kind={config} label={t('automation.panel.presets.mergeContact')} value={other || null} disabled={readOnly} onChange={(recordId) => write(keeps, recordId ?? '')} />}
        </Field>
      ) : null}
      <Choice
        label={t('automation.panel.presets.mergeKeeps')}
        value={keeps}
        options={MERGE_KEEPS}
        disabled={readOnly}
        words={(v) => t(`automation.panel.presets.mergeKeeps.${v}` as MessageKey)}
        hint={t('automation.panel.presets.mergeKeepsHint')}
        onChange={(v) => write(v, other)}
      />
    </>
  );
}

export function AdConversionForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const own = useOwnCurrency();
  const input = obj(step['input']);
  const accounts = useToolQuery('ad-accounts.list', {}).data?.adAccounts;
  const currency = str(input['currency']) || own;
  const valueless = omit(input, 'valueMicros', 'currency');
  return (
    <>
      <Named
        label={t('automation.panel.presets.adAccount')}
        value={str(input['adAccountId'])}
        items={accounts?.map((a) => ({ id: a.id, name: `${a.name} (${a.networkLabel})` }))}
        readOnly={readOnly}
        onChange={(adAccountId) => set({ input: { ...input, adAccountId: adAccountId ?? '' } }, false)}
      />
      <TextField label={t('automation.panel.presets.conversionName')} value={str(input['name'])} merge={false} placeholder={t('automation.panel.presets.conversionNameHint')} readOnly={readOnly} onChange={(name, soon) => set({ input: { ...input, name } }, soon)} />
      <Field label={t('automation.panel.presets.conversionValue')}>
        {(id) => (
          <MoneyInput
            id={id}
            label={t('automation.panel.presets.conversionValue')}
            {...(currency ? { currency } : {})}
            value={num(input['valueMicros']) ?? null}
            disabled={readOnly || !currency}
            onChange={(micros) => set({ input: micros === null ? valueless : { ...valueless, valueMicros: micros, currency } }, false)}
          />
        )}
      </Field>
    </>
  );
}

function RecordButtonRow({ input, set, readOnly }: { input: Record<string, unknown> } & Pick<FormProps, 'set' | 'readOnly'>) {
  const { t } = useApp();
  return <SwitchRow label={t('automation.panel.presets.recordButton')} checked={str(input['button']) !== ''} disabled={readOnly} onChange={(on) => set({ input: on ? { ...input, button: RECORD } : omit(input, 'button') }, false)} />;
}

const POSTS = {
  slack: { workspace: 'automation.panel.presets.slackWorkspace', none: 'automation.panel.presets.slackNone' },
  discord: { workspace: 'automation.panel.presets.discordServer', none: 'automation.panel.presets.discordNone' },
} as const satisfies Record<string, Record<'workspace' | 'none', MessageKey>>;

function PostFields({ app, step, set, readOnly }: FormProps & { app: keyof typeof POSTS }) {
  const { t } = useApp();
  const input = obj(step['input']);
  const connections = useToolQuery(`${app}.connections.list`, {}).data?.connections.filter((c) => c.status !== 'disconnected');
  const connection = connections?.find((c) => c.id === str(input['connectionId']));
  const channel = str(input['channel']);
  return (
    <>
      <Named
        label={t(POSTS[app].workspace)}
        value={str(input['connectionId'])}
        items={connections?.map((c) => ({ id: c.id, name: c.workspaceName ?? c.workspace }))}
        readOnly={readOnly}
        {...(connections?.length === 0 ? { hint: t(POSTS[app].none) } : {})}
        onChange={(connectionId) => {
          const next = connections?.find((c) => c.id === connectionId);
          set({ input: { ...input, connectionId: connectionId ?? '', channel: next?.channels.includes(channel) ? channel : (next?.channels[0] ?? '') } }, false);
        }}
      />
      <Named label={t('automation.panel.presets.slackChannel')} value={channel} items={connections && (connection?.channels ?? []).map((c) => ({ id: c, name: c }))} readOnly={readOnly} onChange={(next) => set({ input: { ...input, channel: next ?? '' } }, false)} />
      <TextField label={t('automation.panel.presets.slackText')} value={str(input['text'])} multiline readOnly={readOnly} onChange={(text, soon) => set({ input: { ...input, text } }, soon)} />
      <RecordButtonRow input={input} set={set} readOnly={readOnly} />
    </>
  );
}

export const SlackPostForm = (props: FormProps) => <PostFields {...props} app="slack" />;

export const DiscordPostForm = (props: FormProps) => <PostFields {...props} app="discord" />;

export function LinearIssueForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  const issue = linearIssueOf(input);
  const change = (next: object, soon = false) => set({ input: { ...input, ...next } }, soon);
  return (
    <>
      <LinearIssuePlace issue={issue} readOnly={readOnly} onChange={change} />
      <TextField label={t('shared.linear.title')} hint={t('shared.linear.titleHint')} value={issue.title} readOnly={readOnly} onChange={(title, soon) => set({ input: title === '' ? omit(input, 'title') : { ...input, title } }, soon)} />
      <TextField label={t('shared.linear.description')} value={issue.description} multiline readOnly={readOnly} onChange={(description, soon) => set({ input: description === '' ? omit(input, 'description') : { ...input, description } }, soon)} />
      <LinearIssueDetails issue={issue} readOnly={readOnly} onChange={(next) => ('priority' in next && next.priority === undefined ? set({ input: omit(input, 'priority') }, false) : change(next))} />
    </>
  );
}

export function CustomValueForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  const values = useToolQuery('custom-values.list', {}).data?.customValues.filter((v) => v.source === 'sub-account' && !v.locked);
  return (
    <>
      <Named label={t('automation.panel.presets.customValue')} value={str(input['id'])} items={values} readOnly={readOnly} onChange={(id) => set({ input: { ...input, id: id ?? '' } }, false)} />
      <TextField label={t('automation.panel.presets.newValue')} value={str(input['value'])} readOnly={readOnly} onChange={(value, soon) => set({ input: { ...input, value } }, soon)} />
    </>
  );
}

export function PointsForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  const noteless = omit(input, 'note');
  return (
    <>
      <NumberField label={t('automation.panel.presets.points')} value={num(input['points'])} hint={t('automation.panel.presets.pointsHint')} readOnly={readOnly} onChange={(points) => set({ input: { ...input, points: points ?? 0 } })} />
      <TextField label={t('automation.panel.presets.pointsNote')} value={str(input['note'])} readOnly={readOnly} onChange={(note, soon) => set({ input: note === '' ? noteless : { ...noteless, note } }, soon)} />
    </>
  );
}

const SCORE_ACTIONS = ['add', 'subtract', 'set'] as const;
const SCORE_WORDS = { add: 'automation.panel.engagementScore.add', subtract: 'automation.panel.engagementScore.subtract', set: 'automation.panel.engagementScore.set' } as const satisfies Record<(typeof SCORE_ACTIONS)[number], MessageKey>;
type ScoreAction = (typeof SCORE_ACTIONS)[number];

export function EngagementScoreForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  const action: ScoreAction = (SCORE_ACTIONS as readonly string[]).includes(str(input['action'])) ? (str(input['action']) as ScoreAction) : 'add';
  return (
    <>
      <Choice
        label={t('automation.panel.engagementScore.action')}
        value={action}
        options={SCORE_ACTIONS}
        disabled={readOnly}
        words={(v) => t(SCORE_WORDS[v])}
        onChange={(v) => set({ input: { ...input, action: v } }, false)}
      />
      <NumberField
        label={t(action === 'set' ? 'automation.panel.engagementScore.score' : 'automation.panel.engagementScore.points')}
        value={num(input['points'])}
        {...(action === 'set' ? {} : { min: 0 })}
        readOnly={readOnly}
        onChange={(points) => set({ input: { ...input, points: points ?? 0 } })}
      />
    </>
  );
}

const AI_REPLIES = ['off', 'on'] as const;
const AI_REPLIES_WORDS = { off: 'automation.panel.aiReplies.off', on: 'automation.panel.aiReplies.on' } as const satisfies Record<(typeof AI_REPLIES)[number], MessageKey>;

export function AiRepliesForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  return (
    <>
      <Choice
        label={t('automation.panel.aiReplies.state')}
        value={input['on'] === true ? 'on' : 'off'}
        options={AI_REPLIES}
        disabled={readOnly}
        words={(v) => t(AI_REPLIES_WORDS[v])}
        onChange={(v) => set({ input: { ...input, on: v === 'on' } }, false)}
      />
    </>
  );
}

export function CommentForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  const unmentioned = omit(input, 'mentionIds');
  return (
    <>
      <TextField label={t('automation.panel.comment.body')} value={str(input['body'])} multiline readOnly={readOnly} onChange={(body, soon) => set({ input: { ...input, body } }, soon)} />
      <Field label={t('automation.panel.comment.mentions')}>
        {(id) => (
          <PeoplePicker
            id={id}
            label={t('automation.panel.comment.mentions')}
            value={ids(input['mentionIds'])}
            disabled={readOnly}
            onChange={(mentionIds) => set({ input: mentionIds.length === 0 ? unmentioned : { ...unmentioned, mentionIds } }, false)}
          />
        )}
      </Field>
    </>
  );
}

const SEND_BY = ['email', 'sms', 'both'] as const;

export function DocumentForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  const templates = useToolQuery('payments.documents.templates.list', {}).data?.templates;
  return (
    <>
      <Named
        label={t('automation.panel.document.template')}
        value={str(input['templateId'])}
        items={templates?.map((tpl) => ({ id: tpl.id, name: tpl.title }))}
        readOnly={readOnly}
        onChange={(templateId) => set({ input: { ...input, templateId: templateId ?? '' } }, false)}
      />
    </>
  );
}

export function DocumentSendForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  const channels = ids(input['channels']);
  const by = channels.includes('email') && channels.includes('sms') ? 'both' : channels.includes('sms') ? 'sms' : 'email';
  const noteless = omit(input, 'message');
  return (
    <>
      <Choice
        label={t('automation.panel.document.sendBy')}
        value={by}
        options={SEND_BY}
        disabled={readOnly}
        words={(v) => t(`automation.panel.document.sendBy.${v}` as MessageKey)}
        onChange={(v) => set({ input: { ...input, channels: v === 'both' ? ['email', 'sms'] : [v] } }, false)}
      />
      <TextField
        label={t('automation.panel.document.message')}
        value={str(input['message'])}
        {...(by === 'email' ? {} : { hint: t('automation.panel.document.messageHint') })}
        readOnly={readOnly}
        onChange={(message, soon) => set({ input: message === '' ? noteless : { ...noteless, message } }, soon)}
      />
    </>
  );
}
