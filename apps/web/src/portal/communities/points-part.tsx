// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Dialog, DialogContent, FieldRow, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { Plus, Trash2, X } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ContactName, useAct } from '../../money/common.tsx';
import { contactKind } from '../../records/kinds.ts';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { ContactsPicker } from '../contacts-picker.tsx';
import { CreateFooter } from '../../shared/create-dialog.tsx';

type Rules = ToolOutput<'memberships.points.rules.get'>;

const EARNS = ['post', 'comment', 'reactionReceived', 'lessonCompleted', 'quizPassed'] as const;
const POINT_READS = ['memberships.points.rules.get', 'memberships.leaderboards.get'] as const;
const BADGE_READS = ['memberships.badges.list'] as const;

export function PointsPart() {
  const { t } = useApp();
  return (
    <div className="flex flex-col gap-4" data-testid="points-part">
      <div className="flex min-w-0 flex-col">
        <h2 className="sr-only">{t('portal.part.points')}</h2>
      </div>
      <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
        <RulesCard />
        <LeaderboardCard />
      </div>
      <BadgesCard />
    </div>
  );
}

function RulesCard() {
  const { t } = useApp();
  const rules = useToolQuery('memberships.points.rules.get', {});
  return <Card title={t('portal.points.rules')}>{rules.data ? <RulesForm key={JSON.stringify(rules.data)} rules={rules.data} /> : null}</Card>;
}

function RulesForm({ rules }: { rules: Rules }) {
  const { t } = useApp();
  const act = useAct();
  const [draft, setDraft] = useState<Rules>(rules);
  const [error, setError] = useState<ToolCallError | null>(null);
  const dirty = JSON.stringify(draft) !== JSON.stringify(rules);
  const num = (value: string) => Math.max(0, Number.parseInt(value, 10) || 0);
  return (
    <form
      className="flex flex-col gap-3 p-3"
      data-testid="points-rules"
      onSubmit={(e) => {
        e.preventDefault();
        void act({
          tool: 'memberships.points.rules.update',
          input: draft,
          done: () => t('portal.points.saved'),
          refresh: POINT_READS,
          onError: (err) => {
            setError(err);
            return true;
          },
        });
      }}
    >
      {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
      {EARNS.map((k) => (
        <label key={k} className="flex items-center justify-between gap-3 text-body text-text">
          {t(`portal.points.earn.${k}` as MessageKey)}
          <Input type="number" min={0} max={1000} className="w-20" value={String(draft[k])} onChange={(e) => setDraft({ ...draft, [k]: num(e.target.value) })} data-testid={`points-${k}`} />
        </label>
      ))}
      <fieldset className="flex flex-col gap-2">
        <legend className="pb-1 text-small text-text-muted">{t('portal.points.levels')}</legend>
        {draft.levels.map((l, i) => (
          <div key={i} className="flex items-center gap-2">
            <span className="w-16 text-body text-text">{t('portal.points.level', { level: l.level })}</span>
            <Input
              type="number"
              min={1}
              className="w-24"
              aria-label={t('portal.points.levelPoints', { level: l.level })}
              value={String(l.points)}
              onChange={(e) => setDraft({ ...draft, levels: draft.levels.map((x, j) => (j === i ? { ...x, points: num(e.target.value) } : x)) })}
            />
            <span className="text-small text-text-muted">{t('portal.points.points')}</span>
            <Button size="icon-sm" variant="ghost" className="ms-auto" aria-label={t('portal.points.removeLevel', { level: l.level })} onClick={() => setDraft({ ...draft, levels: draft.levels.filter((_, j) => j !== i) })}>
              <Icon icon={Trash2} size="sm" />
            </Button>
          </div>
        ))}
        <Button
          size="sm"
          variant="ghost"
          className="self-start"
          onClick={() => {
            const last = draft.levels[draft.levels.length - 1];
            setDraft({ ...draft, levels: [...draft.levels, { level: (last?.level ?? 1) + 1, points: (last?.points ?? 0) + 50, unlocks: [] }] });
          }}
          data-testid="points-add-level"
        >
          <Icon icon={Plus} size="sm" />
          {t('portal.points.addLevel')}
        </Button>
      </fieldset>
      <Button type="submit" variant="primary" className="self-end" disabled={!dirty} data-testid="points-save">
        {t('portal.save')}
      </Button>
    </form>
  );
}

function LeaderboardCard() {
  const { t } = useApp();
  const act = useAct();
  const [period, setPeriod] = useState<'7d' | '30d' | 'all'>('30d');
  const board = useToolQuery('memberships.leaderboards.get', { period, limit: 20 });
  const [adjusting, setAdjusting] = useState(false);
  const [contactId, setContactId] = useState<string | null>(null);
  const [points, setPoints] = useState('');
  const [note, setNote] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const adjust = async () => {
    if (!contactId) return;
    const done = await act({
      tool: 'memberships.points.adjust',
      input: { contactId, points: Number.parseInt(points, 10) || 0, ...(note.trim() ? { note: note.trim() } : {}) },
      done: (r) => t('portal.points.adjusted', { balance: r.balance }),
      refresh: POINT_READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (done) setAdjusting(false);
  };
  return (
    <Card
      title={t('portal.points.leaderboard')}
      data-testid="leaderboard"
      actions={
        <>
          <Select value={period} onValueChange={(v) => setPeriod(v as typeof period)}>
            <SelectTrigger className="h-control-sm w-32" aria-label={t('portal.points.period')}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {(['7d', '30d', 'all'] as const).map((p) => (
                <SelectItem key={p} value={p}>
                  {t(`portal.points.period.${p}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Button
            size="sm"
            onClick={() => {
              setContactId(null);
              setPoints('');
              setNote('');
              setError(null);
              setAdjusting(true);
            }}
            data-testid="points-adjust"
          >
            {t('portal.points.adjust')}
          </Button>
        </>
      }
    >
      {board.data && board.data.leaders.length === 0 ? <p className="p-3 text-body text-text-muted">{t('portal.group.noPoints')}</p> : null}
      <ol className="flex flex-col">
        {(board.data?.leaders ?? []).map((l) => (
          <li key={l.contactId} className="flex items-center gap-2 border-b border-border px-3 py-2 last:border-b-0">
            <span className="w-6 font-mono text-mono-small text-text-muted">{l.rank}</span>
            <span className="min-w-0 flex-1 truncate text-body text-text">{l.name ?? t('shared.record.unnamed')}</span>
            <span className="text-small text-text-muted">{t('portal.points.level', { level: l.level })}</span>
            <span className="font-mono text-mono-small text-text">{l.points}</span>
          </li>
        ))}
      </ol>
      <Dialog open={adjusting} onOpenChange={setAdjusting}>
        <DialogContent title={t('portal.points.adjust')} description={t('portal.points.adjustHint')} closeLabel={t('shell.close')} data-testid="adjust-dialog">
          {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
          <RecordPicker kind={contactKind} value={contactId} onChange={(id) => setContactId(id)} label={t('portal.member')} id="adjust-contact" />
          <FieldRow label={t('portal.points.points')} htmlFor="adjust-points">
            <Input id="adjust-points" type="number" className="w-28" value={points} onChange={(e) => setPoints(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('portal.points.reason')} htmlFor="adjust-note">
            <Textarea id="adjust-note" value={note} onChange={(e) => setNote(e.target.value)} />
          </FieldRow>
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={() => setAdjusting(false)}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!contactId || !Number.parseInt(points, 10)} onClick={() => void adjust()} data-testid="adjust-save">
              {t('portal.save')}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
    </Card>
  );
}

interface BadgeRow {
  id: string;
  name: string;
  description: string;
  rule: { on: 'course-completed'; courseId: string | null } | { on: 'level'; level: number } | { on: 'group-joined'; communityId: string | null } | null;
  expiresDays: number | null;
}

const RULES = ['none', 'course-completed', 'level', 'group-joined'] as const;
const ANY = 'any';

function BadgesCard() {
  const { t } = useApp();
  const act = useAct();
  const list = useToolQuery('memberships.badges.list', {});
  const [making, setMaking] = useState(false);
  const [awarding, setAwarding] = useState<BadgeRow | null>(null);
  return (
    <Card
      title={t('portal.badges')}
      data-testid="badges"
      actions={
        <Button size="sm" onClick={() => setMaking(true)} data-testid="badge-new">
          <Icon icon={Plus} size="sm" />
          {t('portal.badge.new')}
        </Button>
      }
    >
      <ul className="flex flex-col">
        {(list.data?.badges ?? []).map((b) => {
          const holders = (list.data?.awards ?? []).filter((a) => a.badgeId === b.id);
          return (
            <li key={b.id} className="flex flex-col gap-2 border-b border-border px-3 py-2 last:border-b-0" data-testid="badge-row">
              <div className="flex flex-wrap items-center gap-2">
                <span className="min-w-0 flex-1 truncate text-body-medium text-text">{b.name}</span>
                <span className="text-small text-text-muted">{b.rule ? t(`portal.badge.rule.${b.rule.on}` as MessageKey) : t('portal.badge.byHand')}</span>
                <Button size="sm" onClick={() => setAwarding(b)} data-testid="badge-award">
                  {t('portal.badge.award')}
                </Button>
              </div>
              {holders.length ? (
                <ul className="flex flex-wrap gap-1">
                  {holders.map((a) => (
                    <li key={a.id}>
                      <Badge tone="accent" className="gap-1">
                        <ContactName id={a.contactId} />
                        <button
                          type="button"
                          className="text-text-muted hover:text-text"
                          aria-label={t('portal.badge.revoke')}
                          onClick={() => void act({ tool: 'memberships.badges.revoke', input: { badgeId: b.id, contactId: a.contactId }, done: () => t('portal.badge.revoked', { name: b.name }), refresh: BADGE_READS })}
                        >
                          <Icon icon={X} size="sm" />
                        </button>
                      </Badge>
                    </li>
                  ))}
                </ul>
              ) : null}
            </li>
          );
        })}
      </ul>
      <NewBadgeDialog open={making} onClose={() => setMaking(false)} />
      <AwardDialog badge={awarding} onClose={() => setAwarding(null)} />
    </Card>
  );
}

function NewBadgeDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const courses = useToolQuery('memberships.courses.list', open ? {} : null);
  const communities = useToolQuery('memberships.communities.list', open ? {} : null);
  const [seen, setSeen] = useState(false);
  const [name, setName] = useState('');
  const [description, setDescription] = useState('');
  const [rule, setRule] = useState<(typeof RULES)[number]>('none');
  const [target, setTarget] = useState(ANY);
  const [level, setLevel] = useState('2');
  const [error, setError] = useState<ToolCallError | null>(null);
  if (open !== seen) {
    setSeen(open);
    if (open) {
      setName('');
      setDescription('');
      setRule('none');
      setTarget(ANY);
      setError(null);
    }
  }
  const ruleInput: Pick<ToolInput<'memberships.badges.create'>, 'rule'> =
    rule === 'none'
      ? {}
      : rule === 'level'
        ? { rule: { on: 'level', level: Number.parseInt(level, 10) || 1 } }
        : rule === 'course-completed'
          ? { rule: { on: rule, courseId: target === ANY ? null : target } }
          : { rule: { on: rule, communityId: target === ANY ? null : target } };
  const save = async () => {
    const done = await act({
      tool: 'memberships.badges.create',
      input: { name: name.trim(), ...(description.trim() ? { description: description.trim() } : {}), ...ruleInput },
      done: () => t('portal.badge.made', { name: name.trim() }),
      refresh: BADGE_READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (done) onClose();
  };
  const targets = rule === 'course-completed' ? (courses.data?.courses ?? []) : rule === 'group-joined' ? (communities.data?.communities ?? []) : [];
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('portal.badge.new')} closeLabel={t('shell.close')} data-testid="badge-dialog">
        {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
        <FieldRow label={t('portal.badge.name')} htmlFor="badge-name">
          <Input id="badge-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} data-testid="badge-name" />
        </FieldRow>
        <FieldRow label={t('portal.course.descriptionLabel')} htmlFor="badge-description">
          <Textarea id="badge-description" value={description} onChange={(e) => setDescription(e.target.value)} />
        </FieldRow>
        <FieldRow label={t('portal.badge.awardedWhen')}>
          <div className="flex flex-col gap-2">
            <Select
              value={rule}
              onValueChange={(v) => {
                setRule(v as (typeof RULES)[number]);
                setTarget(ANY);
              }}
            >
              <SelectTrigger className="w-full" aria-label={t('portal.badge.awardedWhen')}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {RULES.map((r) => (
                  <SelectItem key={r} value={r}>
                    {t(r === 'none' ? 'portal.badge.byHand' : (`portal.badge.rule.${r}` as MessageKey))}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {rule === 'level' ? <Input type="number" min={1} className="w-24" aria-label={t('portal.badge.level')} value={level} onChange={(e) => setLevel(e.target.value)} /> : null}
            {rule === 'course-completed' || rule === 'group-joined' ? (
              <Select value={target} onValueChange={setTarget}>
                <SelectTrigger className="w-full" aria-label={t('portal.badge.which')}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={ANY}>{t(rule === 'course-completed' ? 'portal.badge.anyCourse' : 'portal.badge.anyGroup')}</SelectItem>
                  {targets.map((x) => (
                    <SelectItem key={x.id} value={x.id}>
                      {x.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            ) : null}
          </div>
        </FieldRow>
        <CreateFooter onCancel={onClose} action={t('portal.create')} disabled={!name.trim()} testId="badge-save" onAction={() => void save()} />
      </DialogContent>
    </Dialog>
  );
}

function AwardDialog({ badge, onClose }: { badge: BadgeRow | null; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [contactIds, setContactIds] = useState<string[]>([]);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [seen, setSeen] = useState<string | null>(null);
  if ((badge?.id ?? null) !== seen) {
    setSeen(badge?.id ?? null);
    setContactIds([]);
    setError(null);
  }
  const save = async () => {
    if (!badge) return;
    const done = await act({
      tool: 'memberships.badges.award',
      input: { badgeId: badge.id, contactIds },
      done: () => t('portal.badge.awarded', { name: badge.name }),
      refresh: BADGE_READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (done) onClose();
  };
  return (
    <Dialog open={badge !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('portal.badge.awardTitle', { name: badge?.name ?? '' })} closeLabel={t('shell.close')} data-testid="award-dialog">
        {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
        <ContactsPicker value={contactIds} onChange={setContactIds} label={t('portal.contacts.add')} id="award-contacts" />
        <div className="flex justify-end gap-2">
          <Button variant="ghost" onClick={onClose}>
            {t('records.cancel')}
          </Button>
          <Button variant="primary" disabled={contactIds.length === 0} onClick={() => void save()} data-testid="award-save">
            {t('portal.badge.award')}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
