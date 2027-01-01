// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { FormField } from '@mados/shared/form-fields';
import { Badge, Button, Card, Checkbox, Dialog, DialogContent, FieldRow, Icon, Input, Label, Notice, PageHeader, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Textarea } from '@mados/ui';
import { useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { Hash, MessageSquareText, Radio, Settings2, ShieldCheck, Sparkles, Users, UsersRound, X } from 'lucide-react';
import { useState } from 'react';
import { useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadState, useAct } from '../../money/common.tsx';
import { PictureInput } from '../../money/picture-input.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { PersonName, PersonPicker } from '../../shared/people.tsx';
import { QuestionsEditor, freshKey } from '../../shared/questions/questions-editor.tsx';
import { BackToPart, SectionList, type Section } from '../common.tsx';
import { LiveSessionRoom } from '../live-session.tsx';
import type { Community, JoinQuestion } from '../types.ts';
import { ChannelsSection } from './channels.tsx';
import { COMMUNITY_READS, JOIN_POLICIES } from './communities-part.tsx';
import { GroupMembersSection } from './group-members.tsx';
import { ModerationSection } from './moderation.tsx';
import { PostsSection } from './posts.tsx';
import { WelcomeSection } from './welcome.tsx';
import { type CommunitySearch, type SectionId, SECTIONS } from '../search.ts';

export function CommunityScreen() {
  const { subAccountId, communityId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !communityId) return <ModulePage module="memberships" />;
  return <CommunityPage key={communityId} subAccountId={subAccountId} communityId={communityId} />;
}

const ICONS = { posts: MessageSquareText, channels: Hash, members: Users, moderation: ShieldCheck, welcome: Sparkles, settings: Settings2 } as const;

function CommunityPage({ subAccountId, communityId }: { subAccountId: string; communityId: string }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const search: CommunitySearch = useSearch({ strict: false });
  const community = useToolQuery('memberships.communities.get', { id: communityId });
  const requests = useToolQuery('memberships.communities.members', { id: communityId, status: 'requested' });
  const open: SectionId = search.section ?? 'posts';
  const sections: Section[] = SECTIONS.map((id) => ({ id, label: t(`portal.community.section.${id}` as MessageKey), icon: ICONS[id], ...(id === 'members' && requests.data?.members.length ? { count: requests.data.members.length } : {}) }));
  const go = (section: string | undefined) =>
    void navigate({ to: '/s/$subAccountId/memberships/communities/$communityId', params: { subAccountId, communityId }, search: section ? { section: section as SectionId } : {} });
  const c = community.data;
  return (
    <div className="flex min-h-full flex-col" data-testid="community-page">
      <div className="px-4 pt-3 md:px-6">
        <BackToPart subAccountId={subAccountId} part="communities" />
      </div>
      <PageHeader
        title={c?.name ?? t('portal.part.communities')}
        actions={c ? <LiveButton subAccountId={subAccountId} community={c} /> : null}
      />
      <ReadState query={community} empty={() => false} icon={UsersRound} emptyTitle="" testId="community">
        {(d) => (
          <SectionList sections={sections} open={open} picked={search.section !== undefined} onOpen={go} label={t('portal.community.sections')}>
            {open === 'posts' ? <PostsSection key={search.channel} community={d} opened={search.channel} /> : null}
            {open === 'channels' ? <ChannelsSection community={d} /> : null}
            {open === 'members' ? <GroupMembersSection community={d} /> : null}
            {open === 'moderation' ? <ModerationSection community={d} /> : null}
            {open === 'welcome' ? <WelcomeSection community={d} /> : null}
            {open === 'settings' ? <GroupSettings key={d.version} community={d} /> : null}
          </SectionList>
        )}
      </ReadState>
    </div>
  );
}

function LiveButton({ subAccountId, community }: { subAccountId: string; community: Community }) {
  const { t } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const sessions = useToolQuery('memberships.live.list', { communityId: community.id });
  const [starting, setStarting] = useState(false);
  const [title, setTitle] = useState('');
  const [record, setRecord] = useState(false);
  const [error, setError] = useState<ToolCallError | null>(null);
  const live = sessions.data?.sessions[0];
  const start = async () => {
    const done = await act({
      tool: 'memberships.live.start',
      input: { title: title.trim(), communityId: community.id, record },
      done: (s) => t('portal.live.started', { name: s.title }),
      refresh: ['memberships.live.list'],
      undoable: false,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (done) {
      setStarting(false);
      void navigate({ to: '/s/$subAccountId/memberships/live/$sessionId', params: { subAccountId, sessionId: done.id } });
    }
  };
  if (live)
    return (
      <div className="flex items-center gap-2" data-testid="live-now">
        <Badge tone="danger">{t(live.recording ? 'portal.live.nowRecording' : 'portal.live.now')}</Badge>
        <Button variant="primary" onClick={() => void navigate({ to: '/s/$subAccountId/memberships/live/$sessionId', params: { subAccountId, sessionId: live.id } })} data-testid="live-join">
          {t('portal.live.join')}
        </Button>
        <Button onClick={() => void act({ tool: 'memberships.live.end', input: { id: live.id }, done: () => t('portal.live.ended'), refresh: ['memberships.live.list'], undoable: false })} data-testid="live-end">
          {t('portal.live.end')}
        </Button>
      </div>
    );
  return (
    <>
      <Button
        onClick={() => {
          setTitle(t('portal.live.defaultTitle', { name: community.name }));
          setRecord(false);
          setError(null);
          setStarting(true);
        }}
        data-testid="live-start"
      >
        <Icon icon={Radio} size="sm" />
        {t('portal.live.goLive')}
      </Button>
      <Dialog open={starting} onOpenChange={setStarting}>
        <DialogContent title={t('portal.live.goLive')} description={t('portal.live.hint')} closeLabel={t('shell.close')} data-testid="live-dialog">
          {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
          <FieldRow label={t('portal.live.title')} htmlFor="live-title">
            <Input id="live-title" value={title} onChange={(e) => setTitle(e.target.value)} />
          </FieldRow>
          <div className="flex items-center gap-2">
            <Checkbox id="live-record" checked={record} onCheckedChange={(v) => setRecord(v === true)} />
            <Label htmlFor="live-record">{t('portal.live.record')}</Label>
          </div>
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={() => setStarting(false)}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!title.trim()} onClick={() => void start()} data-testid="live-start-confirm">
              {t('portal.live.start')}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
    </>
  );
}

const JOIN_TYPES = ['text', 'choice', 'checkbox'] as const;
const MAX_JOIN_QUESTIONS = 10;

function joinQuestion(field: FormField): JoinQuestion {
  const type = (JOIN_TYPES as readonly string[]).includes(field.type) ? (field.type as JoinQuestion['type']) : 'text';
  return {
    key: field.key,
    label: field.label,
    type,
    ...(field.required === undefined ? {} : { required: field.required }),
    ...(type === 'text' && field.multiline !== undefined ? { multiline: field.multiline } : {}),
    ...(type !== 'text' ? { options: field.options ?? [] } : {}),
  };
}

function questionProblems(error: ToolCallError | null): { path: string; message: string }[] {
  return (error?.body.fields ?? []).flatMap((p) => (p.path === 'questions' || p.path.startsWith('questions.') ? [{ path: p.path.replace(/^questions/, 'fields'), message: p.message }] : []));
}

function GroupSettings({ community }: { community: Community }) {
  const { t } = useApp();
  const act = useAct();
  const [name, setName] = useState(community.name);
  const [description, setDescription] = useState(community.description);
  const [cover, setCover] = useState(community.coverUrl ?? '');
  const [joinPolicy, setJoinPolicy] = useState(community.joinPolicy);
  const [questions, setQuestions] = useState<JoinQuestion[]>(community.fields);
  const [listed, setListed] = useState(community.listed);
  const [allowDms, setAllowDms] = useState(community.allowDms);
  const [terms, setTerms] = useState(community.terms);
  const [mature, setMature] = useState(community.mature);
  const [hostIds, setHostIds] = useState<string[]>(community.hostIds);
  const [ownerId, setOwnerId] = useState<string | null>(community.ownerId);
  const [error, setError] = useState<ToolCallError | null>(null);
  const input = {
    ...(name.trim() !== community.name ? { name: name.trim() } : {}),
    ...(description.trim() !== community.description ? { description: description.trim() } : {}),
    ...(cover !== (community.coverUrl ?? '') ? { coverUrl: cover || null } : {}),
    ...(joinPolicy !== community.joinPolicy ? { joinPolicy } : {}),
    ...(JSON.stringify(questions) !== JSON.stringify(community.fields) ? { questions } : {}),
    ...(listed !== community.listed ? { listed } : {}),
    ...(allowDms !== community.allowDms ? { allowDms } : {}),
    ...(terms.trim() !== community.terms ? { terms: terms.trim() } : {}),
    ...(mature !== community.mature ? { mature } : {}),
    ...(JSON.stringify(hostIds) !== JSON.stringify(community.hostIds) ? { hostIds } : {}),
    ...(ownerId !== community.ownerId && ownerId !== null ? { ownerId } : {}),
  };
  const dirty = Object.keys(input).length > 0;
  return (
    <Card title={t('portal.community.section.settings')} data-testid="group-settings">
      <form
        className="flex flex-col gap-3 p-3"
        onSubmit={(e) => {
          e.preventDefault();
          void act({
            tool: 'memberships.communities.update',
            input: { id: community.id, ...input },
            done: (c) => t('portal.community.saved', { name: c.name }),
            refresh: COMMUNITY_READS,
            onError: (err) => {
              setError(err);
              return true;
            },
          });
        }}
      >
        {error && !error.fieldMessage('name') && questionProblems(error).length === 0 ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
        <FieldRow label={t('portal.community.name')} htmlFor="group-name" error={error?.fieldMessage('name') ?? null}>
          <Input id="group-name" value={name} onChange={(e) => setName(e.target.value)} data-testid="group-name" />
        </FieldRow>
        <FieldRow label={t('portal.course.descriptionLabel')} htmlFor="group-description">
          <Textarea id="group-description" value={description} onChange={(e) => setDescription(e.target.value)} />
        </FieldRow>
        <FieldRow label={t('portal.cover')} htmlFor="group-cover" error={error?.fieldMessage('coverUrl') ?? null}>
          <PictureInput id="group-cover" value={cover} onChange={setCover} testId="group-cover" />
        </FieldRow>
        <FieldRow label={t('portal.community.joining')}>
          <Select value={joinPolicy} onValueChange={(v) => setJoinPolicy(v as (typeof JOIN_POLICIES)[number])}>
            <SelectTrigger className="w-full" aria-label={t('portal.community.joining')} data-testid="group-policy">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {JOIN_POLICIES.map((p) => (
                <SelectItem key={p} value={p}>
                  {t(`portal.community.join.${p}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FieldRow>
        {joinPolicy === 'request' ? (
          <QuestionsEditor
            value={questions}
            onChange={(fields) => setQuestions(fields.map(joinQuestion))}
            types={JOIN_TYPES}
            features={['required', 'checkboxOptions']}
            problems={questionProblems(error)}
            max={MAX_JOIN_QUESTIONS}
            newField={(type, all) => ({ key: freshKey(type, all), label: '', type, required: true, ...(type === 'text' ? { multiline: true } : { options: [] }) })}
            lead={<span className="text-body-medium text-text">{t('portal.community.questions')}</span>}
            words={{ add: t('portal.community.addQuestion'), untitled: (i) => t('portal.community.untitledQuestion', { n: i + 1 }) }}
            testIds={{ list: 'group-questions', add: 'group-question-add', addType: (type) => `group-question-add-${type}`, row: (i) => `group-question-${i}`, label: (i) => `group-question-label-${i}` }}
            idPrefix="group-question"
          />
        ) : null}
        <FieldRow label={t('portal.community.terms')} htmlFor="group-terms">
          <Textarea id="group-terms" value={terms} onChange={(e) => setTerms(e.target.value)} />
        </FieldRow>
        <FieldRow label={t('portal.community.owner')}>
          <PersonPicker value={ownerId} onChange={setOwnerId} label={t('portal.community.owner')} />
        </FieldRow>
        <FieldRow label={t('portal.community.hosts')}>
          <div className="flex flex-col gap-2">
            <ul className="flex flex-wrap gap-1">
              {hostIds.map((id) => (
                <li key={id} className="inline-flex items-center gap-1 rounded-full bg-chip ps-2 text-body text-text">
                  <PersonName userId={id} />
                  <Button size="icon-sm" variant="ghost" aria-label={t('portal.contacts.remove')} onClick={() => setHostIds(hostIds.filter((x) => x !== id))}>
                    <Icon icon={X} size="sm" />
                  </Button>
                </li>
              ))}
            </ul>
            <PersonPicker value={null} onChange={(id) => (id && !hostIds.includes(id) ? setHostIds([...hostIds, id]) : undefined)} label={t('portal.community.addHost')} />
          </div>
        </FieldRow>
        {(
          [
            ['group-listed', listed, setListed, 'portal.community.listedSwitch'],
            ['group-dms', allowDms, setAllowDms, 'portal.community.dms'],
            ['group-mature', mature, setMature, 'portal.community.mature'],
          ] as const
        ).map(([id, on, set, label]) => (
          <label key={id} htmlFor={id} className="flex items-center justify-between gap-3 text-body text-text">
            {t(label)}
            <Switch id={id} checked={on} onCheckedChange={set} data-testid={id} />
          </label>
        ))}
        <Button type="submit" variant="primary" className="self-end" disabled={!dirty || !name.trim()} data-testid="group-save">
          {t('portal.save')}
        </Button>
      </form>
    </Card>
  );
}

export function LiveHostScreen() {
  const { t } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const { subAccountId, sessionId } = useParams({ strict: false });
  const api = useOptionalApi();
  const session = useToolQuery('memberships.live.get', sessionId ? { id: sessionId } : null);
  if (!api || !subAccountId || !sessionId) return <ModulePage module="memberships" />;
  const back = () =>
    session.data?.communityId
      ? void navigate({ to: '/s/$subAccountId/memberships/communities/$communityId', params: { subAccountId, communityId: session.data.communityId } })
      : void navigate({ to: '/s/$subAccountId/memberships/$part', params: { subAccountId, part: 'events' } });
  return (
    <div className="flex min-h-full flex-col" data-testid="live-host">
      <PageHeader
        title={session.data?.title ?? t('portal.live.roomTitle')}
        actions={
          session.data?.status === 'live' ? (
            <Button
              variant="danger"
              onClick={() => void act({ tool: 'memberships.live.end', input: { id: sessionId }, done: () => t('portal.live.ended'), refresh: ['memberships.live.list', 'memberships.live.get'], undoable: false }).then((done) => done && back())}
              data-testid="live-host-end"
            >
              {t('portal.live.end')}
            </Button>
          ) : null
        }
      />
      <div className="px-4 pb-6 pt-4 md:px-6">
        <LiveSessionRoom sessionId={sessionId} onLeave={back} />
      </div>
    </div>
  );
}
