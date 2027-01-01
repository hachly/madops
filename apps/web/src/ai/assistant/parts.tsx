// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Dialog, DialogContent, Icon, Input, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Switch, Textarea } from '@mados/ui';
import { Pencil, Plus, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { ReadCache, useApi, useSession, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { errorOf, useAct, useMoney } from '../../money/common.tsx';
import { MoneyInput } from '../../shared/money-input.tsx';
import { Chip, Field, Refusal } from '../common.tsx';
import { GrantStatusBadge, SpentLine } from '../routines/parts.tsx';
import type { MemoryItem, Skill } from '../types.ts';
import { displayPhone } from '@mados/shared/phone';

export function MemoryCard() {
  const { t, format } = useApp();
  const api = useApi();
  const act = useAct();
  const memory = useToolQuery('assistant.memory.list', {});
  const [adding, setAdding] = useState('');
  const [editing, setEditing] = useState<MemoryItem | null>(null);
  const [text, setText] = useState('');
  const update = (input: object, done: string) =>
    act({ tool: 'assistant.memory.update', input, done: () => done, refresh: ['assistant.memory.list'] });
  return (
    <Card id="memory" title={t('ai.assistant.section.memory')} data-flat className="-mx-4 scroll-mt-4" data-testid="assistant-memory">
      <div className="flex flex-col gap-3 p-3">
        <p className="text-body text-text-muted">{t('ai.assistant.memory.description')}</p>
        {memory.data ? (
          <label className="flex items-center gap-2 text-body text-text">
            <Switch
              checked={memory.data.enabled}
              onCheckedChange={(enabled) => {
                if (memory.data) api.cache.set(ReadCache.key('assistant.memory.list', {}), { ...memory.data, enabled });
                void update({ enabled }, t(enabled ? 'ai.assistant.memory.on' : 'ai.assistant.memory.off'));
              }}
              data-testid="memory-switch"
            />
            {t('ai.assistant.memory.use')}
          </label>
        ) : (
          <Skeleton className="h-row w-full" />
        )}
        {memory.data && memory.data.items.length === 0 ? <p className="text-body text-text-muted">{t('ai.assistant.memory.none')}</p> : null}
        <ul className="flex flex-col divide-y divide-border">
          {(memory.data?.items ?? []).map((item) => (
            <li key={item.id} className="flex flex-col gap-1 py-2" data-testid="memory-item">
              {editing?.id === item.id ? (
                <form
                  className="flex flex-col gap-2"
                  onSubmit={(e) => {
                    e.preventDefault();
                    void update({ id: item.id, text }, t('ai.assistant.memory.saved')).then((done) => done && setEditing(null));
                  }}
                >
                  <Textarea rows={2} aria-label={t('ai.assistant.memory.fact')} value={text} onChange={(e) => setText(e.target.value)} />
                  <div className="flex justify-end gap-2">
                    <Button size="sm" variant="ghost" onClick={() => setEditing(null)}>
                      {t('records.cancel')}
                    </Button>
                    <Button size="sm" type="submit" variant="primary" disabled={!text.trim()}>
                      {t('ai.save')}
                    </Button>
                  </div>
                </form>
              ) : (
                <div className="flex items-start gap-2">
                  <span className="min-w-0 flex-1 text-body text-text">{item.text}</span>
                  <Button
                    size="icon-sm"
                    variant="ghost"
                    aria-label={t('ai.assistant.memory.edit')}
                    onClick={() => {
                      setEditing(item);
                      setText(item.text);
                    }}
                  >
                    <Icon icon={Pencil} size="sm" />
                  </Button>
                  <Button
                    size="icon-sm"
                    variant="ghost"
                    aria-label={t('ai.assistant.memory.forget')}
                    onClick={() => void act({ tool: 'assistant.memory.delete', input: { id: item.id }, done: () => t('ai.assistant.memory.forgotten'), refresh: ['assistant.memory.list'] })}
                    data-testid="forget"
                  >
                    <Icon icon={Trash2} size="sm" />
                  </Button>
                </div>
              )}
              <span className="font-mono text-mono-meta text-text-muted">{format.dateTime(new Date(item.createdAt))}</span>
            </li>
          ))}
        </ul>
        <form
          className="flex gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            if (adding.trim()) void update({ text: adding.trim() }, t('ai.assistant.memory.added')).then((done) => done && setAdding(''));
          }}
        >
          <Input aria-label={t('ai.assistant.memory.add')} placeholder={t('ai.assistant.memory.add')} value={adding} onChange={(e) => setAdding(e.target.value)} data-testid="memory-add" />
          <Button type="submit" disabled={!adding.trim()}>
            <Icon icon={Plus} size="sm" />
            {t('ai.assistant.memory.remember')}
          </Button>
        </form>
      </div>
    </Card>
  );
}

export function SkillsCard() {
  const { t } = useApp();
  const act = useAct();
  const skills = useToolQuery('ai.skills.list', {});
  const [editing, setEditing] = useState<Skill | 'new' | null>(null);
  return (
    <Card
      id="skills"
      title={t('ai.assistant.section.skills')}
      data-flat
      className="-mx-4 scroll-mt-4"
      data-testid="assistant-skills"
      actions={
        <Button size="sm" variant="ghost" onClick={() => setEditing('new')} data-testid="create-skill">
          <Icon icon={Plus} size="sm" />
          {t('ai.assistant.skills.create')}
        </Button>
      }
    >
      {skills.data && skills.data.skills.length === 0 ? <p className="p-3 text-body text-text-muted">{t('ai.assistant.skills.none')}</p> : null}
      <ul className="flex flex-col divide-y divide-border">
        {(skills.data?.skills ?? []).map((skill) => (
          <li key={skill.id} className="flex items-start gap-2 px-3 py-2.5" data-testid="skill-row">
            <div className="flex min-w-0 flex-1 flex-col gap-0.5">
              <span className="flex flex-wrap items-center gap-2">
                <span className="text-body-medium text-text">{skill.name}</span>
                <Chip>{t(`ai.assistant.skills.scope.${skill.scope}` as MessageKey)}</Chip>
              </span>
              <span className="line-clamp-2 text-small text-text-muted">{skill.instructions}</span>
            </div>
            {skill.scope !== 'account' ? (
              <>
                <Button size="icon-sm" variant="ghost" aria-label={t('ai.assistant.skills.edit', { name: skill.name })} onClick={() => setEditing(skill)}>
                  <Icon icon={Pencil} size="sm" />
                </Button>
                <Button size="icon-sm" variant="ghost" aria-label={t('ai.list.delete')} onClick={() => void act({ tool: 'ai.skills.delete', input: { id: skill.id }, done: () => t('ai.list.deleted', { name: skill.name }), refresh: ['ai.skills.list'] })}>
                  <Icon icon={Trash2} size="sm" />
                </Button>
              </>
            ) : null}
          </li>
        ))}
      </ul>
      <SkillDialog skill={editing} onClose={() => setEditing(null)} />
    </Card>
  );
}

function SkillDialog({ skill, onClose }: { skill: Skill | 'new' | null; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [name, setName] = useState('');
  const [instructions, setInstructions] = useState('');
  const [scope, setScope] = useState<'mine' | 'sub-account'>('mine');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [seen, setSeen] = useState<Skill | 'new' | null>(null);
  if (skill !== seen) {
    setSeen(skill);
    setName(skill && skill !== 'new' ? skill.name : '');
    setInstructions(skill && skill !== 'new' ? skill.instructions : '');
    setScope(skill && skill !== 'new' && skill.scope === 'sub-account' ? 'sub-account' : 'mine');
    setError(null);
  }
  const save = async () => {
    const editing = skill && skill !== 'new' ? skill : null;
    const done = await act({
      tool: editing ? 'ai.skills.update' : 'ai.skills.create',
      input: editing ? { id: editing.id, name, instructions, scope } : { name, instructions, scope },
      done: (s) => t('ai.assistant.skills.saved', { name: s.name }),
      refresh: ['ai.skills.list'],
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (done) onClose();
  };
  return (
    <Dialog open={skill !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t(skill === 'new' ? 'ai.assistant.skills.create' : 'ai.assistant.skills.editTitle')} closeLabel={t('shell.close')} data-testid="skill-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          <Refusal error={error} />
          <Field label={t('ai.list.name')} htmlFor="skill-name" hint={t('ai.assistant.skills.nameHint')} error={error?.fieldMessage('name') ?? null}>
            <Input id="skill-name" value={name} onChange={(e) => setName(e.target.value)} data-testid="skill-name" />
          </Field>
          <Field label={t('ai.assistant.skills.instructions')} htmlFor="skill-instructions" error={error?.fieldMessage('instructions') ?? null}>
            <Textarea id="skill-instructions" rows={8} value={instructions} onChange={(e) => setInstructions(e.target.value)} data-testid="skill-instructions" />
          </Field>
          <Field label={t('ai.assistant.skills.who')} htmlFor="skill-scope">
            <Select value={scope} onValueChange={(next) => setScope(next as typeof scope)}>
              <SelectTrigger id="skill-scope" className="sm:w-64">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="mine">{t('ai.assistant.skills.scope.mine')}</SelectItem>
                <SelectItem value="sub-account">{t('ai.assistant.skills.scope.sub-account')}</SelectItem>
              </SelectContent>
            </Select>
          </Field>
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button type="submit" variant="primary" disabled={!name.trim() || !instructions.trim()} data-testid="skill-save">
              {t('ai.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

interface Dispatch {
  phone: string;
  status: 'code-sent' | 'linked' | 'failed';
  triesLeft: number;
  assistantAddresses: { channel: 'sms' | 'whatsapp'; address: string }[];
}

export function TextingCard() {
  const { t } = useApp();
  const api = useApi();
  const act = useAct();
  const [phone, setPhone] = useState('');
  const [code, setCode] = useState('');
  const [state, setState] = useState<Dispatch | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const link = async (withCode: boolean) => {
    setBusy(true);
    setError(null);
    try {
      const { data } = await api.change('assistant.dispatch.link', { phone, ...(withCode ? { code } : {}) });
      setState(data);
      if (data.status === 'linked') setCode('');
    } catch (caught) {
      setError(errorOf(caught));
    }
    setBusy(false);
  };
  return (
    <Card id="texting" title={t('ai.assistant.section.texting')} data-flat className="-mx-4 scroll-mt-4" data-testid="assistant-texting">
      <div className="flex flex-col gap-3 p-3">
        <p className="text-body text-text-muted">{t('ai.assistant.texting.description')}</p>
        <Refusal error={error} />
        {state?.status === 'linked' ? (
          <Notice
            tone="success"
            title={t('ai.assistant.texting.linked', { phone: displayPhone(state.phone) })}
            description={state.assistantAddresses.map((a) => `${t(`conversations.channel.${a.channel}` as MessageKey)} ${displayPhone(a.address)}`).join(' · ')}
          />
        ) : null}
        {state?.status === 'failed' ? <Notice tone="danger" title={t('ai.assistant.texting.wrongCode', { tries: state.triesLeft })} /> : null}
        <form
          className="flex flex-col gap-2 sm:flex-row sm:items-end"
          onSubmit={(e) => {
            e.preventDefault();
            void link(state?.status === 'code-sent' || state?.status === 'failed');
          }}
        >
          <Field label={t('ai.assistant.texting.phone')} htmlFor="dispatch-phone" className="sm:w-56" error={error?.fieldMessage('phone') ?? null}>
            <Input id="dispatch-phone" type="tel" className="font-mono text-mono" value={phone} onChange={(e) => setPhone(e.target.value)} data-testid="dispatch-phone" />
          </Field>
          {state?.status === 'code-sent' || state?.status === 'failed' ? (
            <Field label={t('ai.assistant.texting.code')} htmlFor="dispatch-code" className="sm:w-36" error={error?.fieldMessage('code') ?? null}>
              <Input id="dispatch-code" inputMode="numeric" autoComplete="one-time-code" className="font-mono text-mono" value={code} onChange={(e) => setCode(e.target.value)} />
            </Field>
          ) : null}
          <Button type="submit" disabled={busy || !phone.trim()} data-testid="dispatch-submit">
            {t(state?.status === 'code-sent' || state?.status === 'failed' ? 'ai.assistant.texting.confirm' : 'ai.assistant.texting.sendCode')}
          </Button>
          <Button
            variant="ghost"
            className="sm:ms-auto"
            disabled={busy}
            onClick={() =>
              void act({ tool: 'assistant.dispatch.unlink', input: phone.trim() ? { phone: phone.trim() } : {}, done: (r) => (r.phone ? t('ai.assistant.texting.unlinked', { phone: displayPhone(r.phone) }) : t('ai.assistant.texting.nothingLinked')), refresh: [] }).then(() => setState(null))
            }
          >
            {t('ai.assistant.texting.unlink')}
          </Button>
        </form>
      </div>
    </Card>
  );
}

export function AssistantGrant() {
  const { t, format } = useApp();
  const act = useAct();
  const money = useMoney();
  const { session } = useSession();
  const grants = useToolQuery('grants.list', {});
  const grant = (grants.data?.grants ?? []).find((g) => g.clientId === 'in-app-assistant' && g.sponsorId === session?.userId && g.status === 'active') ?? null;
  const [cap, setCap] = useState<number | null>(null);
  const saveCap = (spendingCap: { amountMicros: number; currency: string } | null) =>
    grant &&
    void act({
      tool: 'grants.update',
      input: { id: grant.id, spendingCap },
      done: () => t(spendingCap ? 'ai.assistant.grant.capSaved' : 'ai.assistant.grant.capCleared'),
      refresh: ['grants.list'],
    }).then((done) => done && setCap(null));
  return (
    <Card id="grant" title={t('ai.assistant.section.grant')} data-flat className="-mx-4 scroll-mt-4" data-testid="assistant-grant">
      <div className="flex flex-col gap-3 p-3">
        <p className="text-body text-text-muted">{t('ai.assistant.grant.description')}</p>
        {!grants.data ? <Skeleton className="h-row w-full" /> : null}
        {grants.data && !grant ? <p className="text-body text-text-muted">{t('ai.assistant.grant.none')}</p> : null}
        {grant ? (
          <>
            <dl className="grid grid-cols-2 gap-3 sm:grid-cols-4">
              <div className="flex flex-col gap-0.5">
                <dt className="text-small text-text-muted">{t('ai.list.status')}</dt>
                <dd>
                  <GrantStatusBadge status={grant.status} />
                </dd>
              </div>
              <div className="col-span-2 flex flex-col gap-0.5">
                <dt className="text-small text-text-muted">{t('ai.grant.spent')}</dt>
                <dd data-testid="assistant-spent">
                  <SpentLine spent={grant.spent} cap={grant.spendingCap} />
                </dd>
              </div>
              <div className="flex flex-col gap-0.5">
                <dt className="text-small text-text-muted">{t('ai.assistant.grant.access')}</dt>
                <dd>
                  <Badge>{t(`ai.assistant.grant.access.${grant.access}` as MessageKey)}</Badge>
                </dd>
              </div>
              <div className="flex flex-col gap-0.5">
                <dt className="text-small text-text-muted">{t('ai.grant.expires')}</dt>
                <dd>
                  <Mono className="text-mono-meta">{grant.expiresAt ? format.date(new Date(grant.expiresAt)) : t('ai.grant.never')}</Mono>
                </dd>
              </div>
              <div className="flex flex-col gap-0.5">
                <dt className="text-small text-text-muted">{t('ai.grant.sendLimit')}</dt>
                <dd className="text-body text-text">{t(`ai.grant.sendLimit.${grant.sendLimit}` as MessageKey)}</dd>
              </div>
            </dl>
            <p className="text-small text-text-muted">{t('ai.assistant.grant.capRule')}</p>
            <Field label={t('ai.assistant.grant.lowerCap')} htmlFor="assistant-cap" hint={grant.spendingCap ? t('ai.assistant.grant.capNow', { cap: money(grant.spendingCap) }) : t('ai.assistant.grant.noCap')}>
              <div className="flex flex-wrap items-center gap-2">
                <MoneyInput id="assistant-cap" className="w-40" value={cap} currency={grant.spendingCap?.currency ?? grant.spent.currency} onChange={setCap} />
                <Button
                  size="sm"
                  variant="primary"
                  disabled={cap === null}
                  onClick={() => cap !== null && saveCap({ amountMicros: cap, currency: grant.spendingCap?.currency ?? grant.spent.currency })}
                  data-testid="assistant-cap-save"
                >
                  {t('ai.save')}
                </Button>
                {grant.spendingCap ? (
                  <Button size="sm" variant="ghost" onClick={() => saveCap(null)} data-testid="assistant-cap-clear">
                    {t('ai.assistant.grant.clearCap')}
                  </Button>
                ) : null}
              </div>
            </Field>
          </>
        ) : null}
      </div>
    </Card>
  );
}
