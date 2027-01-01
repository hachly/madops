// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Checkbox, Dialog, DialogContent, FieldRow, Icon, Input, Label, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea, cn } from '@mados/ui';
import { own } from '@mados/shared';
import { useNavigate, useParams } from '@tanstack/react-router';
import { ChevronLeft, ChevronRight, Lock, Megaphone, MessageSquare, MoreHorizontal, Pin, Radio, Search, SmilePlus, Trophy, UsersRound } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useToast } from '../../shell/toasts.tsx';
import { useAct } from '../../money/common.tsx';
import { Cover } from '../common.tsx';
import { LiveSessionRoom } from '../live-session.tsx';
import { rememberName } from './messages.tsx';
import { QuestionsForm, answersToSend, checkAnswers, startingAnswers, type Answers, type Problem } from '../../shared/questions/questions-form.tsx';
import { MemberRead, MemberTitle, PausedOffers, PersonLine, PortalLink, useHome, useMe, useShownName, usePortalHref, type MemberHome, type Shown } from './parts.tsx';
import { usePagedList } from '../../shared/pages.tsx';

export interface MemberPost {
  id: string;
  kind: 'post' | 'comment';
  communityId: string | null;
  channelId: string | null;
  parentId: string | null;
  author: Shown & { kind: 'member' | 'user'; name: string | null; badges: { id: string; name: string; icon: string | null }[] };
  body: string;
  poll: { question: string; choices: { text: string; votes: number }[]; myVote: number | null } | null;
  mature: boolean;
  pinned: boolean;
  commentsClosed: boolean;
  status: 'visible' | 'held' | 'hidden' | 'removed';
  heldReason: string | null;
  reactions: Record<string, number>;
  createdAt: string;
  comments?: MemberPost[];
}

interface OpenGroup {
  id: string;
  coverUrl: string | null;
  name: string;
  description: string;
  terms: string;
  termsAccepted: boolean;
  allowDms: boolean;
  channels: { id: string; name: string; description: string; kind: 'open' | 'private' | 'announcement'; locked: boolean }[];
  liveSession: { id: string; title: string; recording: boolean; startedAt: string } | null;
}

const FEED = ['memberships.posts.list', 'memberships.posts.search', 'memberships.communities.open', 'memberships.onboarding.get', 'memberships.leaderboards.get'] as const;
const REACTIONS = ['👍', '❤️', '😂', '🎉', '🙏', '👏'] as const;
const REASONS = ['harassment', 'spam', 'hate', 'violence', 'sexual', 'self-harm', 'other'] as const;

export function MemberCommunitiesScreen() {
  const { t } = useApp();
  const home = useHome();
  return (
    <div className="flex flex-col gap-4" data-testid="member-communities">
      <MemberTitle
        title={t('portal.portalPart.communities')}
        actions={
          <PortalLink to="messages" className="inline-flex h-control items-center gap-2 rounded-md border border-border px-3 text-body text-text hover:bg-hover" testId="member-messages-link">
            <Icon icon={MessageSquare} size="sm" />
            {t('portal.m.g.messages')}
          </PortalLink>
        }
      />
      <PausedOffers />
      <MemberRead query={home} empty={() => false} icon={UsersRound} emptyTitle="">
        {(h) => (
          <>
            {h.communities.length === 0 && h.paused.length ? null : (
              <Card title={t('portal.m.g.yours')}>
                {h.communities.length === 0 ? <p className="p-4 text-body text-text-muted">{t('portal.m.noGroups')}</p> : null}
                <ul className="flex flex-col">
                  {h.communities.map((c) => (
                    <li key={c.id} className="border-b border-border last:border-b-0">
                      <PortalLink to={`communities/${c.id}`} className="flex items-center gap-3 p-4 hover:bg-hover" testId="member-group">
                        <Cover url={c.coverUrl} icon={UsersRound} className="w-20" />
                        <span className="min-w-0 flex-1 truncate text-body-medium text-text">{c.name}</span>
                        <Icon icon={ChevronRight} size="sm" className="text-text-muted rtl:-scale-x-100" />
                      </PortalLink>
                    </li>
                  ))}
                </ul>
              </Card>
            )}
            {h.groupsToJoin.length ? (
              <Card title={t('portal.m.g.toJoin')}>
                <ul className="flex flex-col">
                  {h.groupsToJoin.map((g) => (
                    <JoinRow key={g.id} group={g} />
                  ))}
                </ul>
              </Card>
            ) : null}
          </>
        )}
      </MemberRead>
    </div>
  );
}

const answerPath = (key: string) => `answers.${key}`;

function JoinRow({ group }: { group: MemberHome['groupsToJoin'][number] }) {
  const { t } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const href = usePortalHref();
  const [asking, setAsking] = useState(false);
  const [answers, setAnswers] = useState<Answers>({});
  const [problems, setProblems] = useState<Problem[]>([]);
  const [refused, setRefused] = useState<string | null>(null);
  const join = async (withAnswers: Answers) => {
    setRefused(null);
    const done = await act({
      tool: 'memberships.communities.join',
      input: { id: group.id, ...(Object.keys(withAnswers).length ? { answers: withAnswers as Record<string, string | string[] | boolean> } : {}) },
      done: (d) => t(d.status === 'active' ? 'portal.m.g.joined' : 'portal.m.g.asked'),
      refresh: ['memberships.portal.home'],
      undoable: false,
      onError: (error) => {
        if (!asking) return false;
        const at = (error.body.fields ?? []).filter((f) => f.path.startsWith('answers.'));
        setProblems(at);
        if (at.length === 0) setRefused(error.message);
        return true;
      },
    });
    if (done) setAsking(false);
    if (done?.status === 'active') void navigate({ href: href(`communities/${group.id}`) });
  };
  const answer = (next: Answers) => {
    setProblems((was) => was.filter((p) => {
      const key = p.path.slice('answers.'.length).split('.')[0] ?? '';
      return own(next, key) === own(answers, key);
    }));
    setAnswers(next);
  };
  const ask = () => {
    setAnswers(startingAnswers(group.fields));
    setProblems([]);
    setRefused(null);
    setAsking(true);
  };
  return (
    <li className="flex flex-col gap-3 border-b border-border p-4 last:border-b-0 sm:flex-row sm:items-center" data-testid="member-group-to-join">
      <Cover url={group.coverUrl} icon={UsersRound} className="w-20" />
      <span className="flex min-w-0 flex-1 flex-col gap-0.5">
        <span className="text-body-medium text-text">{group.name}</span>
        {group.description ? <span className="text-small text-text-muted">{group.description}</span> : null}
      </span>
      {group.requested ? (
        <Badge tone="warning">{t('portal.m.g.requested')}</Badge>
      ) : group.joinsAtOnce ? (
        <Button size="sm" variant="primary" onClick={() => void join({})} data-testid="member-group-join">
          {t('portal.m.g.join')}
        </Button>
      ) : group.joinPolicy === 'request' ? (
        <Button size="sm" onClick={() => (group.fields.length ? ask() : void join({}))} data-testid="member-group-ask">
          {t('portal.m.g.ask')}
        </Button>
      ) : (
        <Badge tone="neutral">{t('portal.m.g.invitationOnly')}</Badge>
      )}
      <Dialog open={asking} onOpenChange={setAsking}>
        <DialogContent title={t('portal.m.g.askTitle', { name: group.name })} closeLabel={t('shell.close')} data-testid="member-group-ask-dialog">
          <form
            className="flex flex-col gap-4"
            noValidate
            onSubmit={(e) => {
              e.preventDefault();
              const missing = checkAnswers(group.fields, answers, t, answerPath);
              setProblems(missing);
              if (missing.length === 0) void join(answersToSend(group.fields, answers));
            }}
          >
            {refused ? <Notice tone="danger" title={t('portal.refused')} description={refused} /> : null}
            <QuestionsForm fields={group.fields} value={answers} onChange={answer} problems={problems} pathOf={answerPath} idPrefix={`ask-${group.id}`} />
            <Button type="submit" variant="primary" className="self-end" data-testid="member-group-ask-send">
              {t('portal.m.g.askSend')}
            </Button>
          </form>
        </DialogContent>
      </Dialog>
    </li>
  );
}

export function MemberGroupScreen() {
  const { t } = useApp();
  const { groupId = '' } = useParams({ strict: false });
  const group = useToolQuery('memberships.communities.open', { id: groupId });
  const [picked, setPicked] = useState<string | null>(null);
  const [query, setQuery] = useState('');
  const [typed, setTyped] = useState('');
  return (
    <div className="flex flex-col gap-4" data-testid="member-group-page">
      <PortalLink to="communities" className="-ms-1 inline-flex items-center gap-1 self-start rounded-sm px-1 text-body text-text-muted hover:text-text">
        <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
        {t('portal.portalPart.communities')}
      </PortalLink>
      <MemberRead query={group} empty={() => false} icon={UsersRound} emptyTitle="">
        {(g) => {
          const channel = g.channels.find((c) => c.id === picked) ?? g.channels.find((c) => !c.locked) ?? g.channels[0] ?? null;
          return (
            <>
              {g.coverUrl ? <Cover url={g.coverUrl} icon={UsersRound} className="max-h-64 w-full" /> : null}
              <MemberTitle title={g.name} description={g.description} actions={<GroupMenu group={g} />} />
              {g.liveSession ? (
                <Notice
                  tone="info"
                  title={t('portal.m.g.liveNow', { title: g.liveSession.title })}
                  description={g.liveSession.recording ? t('portal.m.live.recordingHint') : undefined}
                  action={
                    <PortalLink to={`live/${g.liveSession.id}`} className="inline-flex h-control items-center gap-2 rounded-md bg-accent px-3 text-body-medium text-accent-text" testId="member-group-live-join">
                      <Icon icon={Radio} size="sm" />
                      {t('portal.m.live.join')}
                    </PortalLink>
                  }
                  data-testid="member-group-live"
                />
              ) : null}
              <Onboarding groupId={g.id} />
              <div className="flex flex-col gap-4 md:flex-row md:items-start">
                <nav aria-label={t('portal.m.g.channels')} className="hidden w-56 shrink-0 flex-col gap-0.5 md:flex" data-testid="member-channels">
                  {g.channels.map((c) => (
                    <button
                      key={c.id}
                      type="button"
                      aria-current={c.id === channel?.id ? 'true' : undefined}
                      onClick={() => setPicked(c.id)}
                      className="flex h-nav-item items-center gap-2 rounded-md px-2 text-start text-body text-text-secondary hover:bg-hover aria-[current=true]:bg-selected aria-[current=true]:text-text"
                      data-testid="member-channel"
                    >
                      <Icon icon={c.locked ? Lock : c.kind === 'announcement' ? Megaphone : MessageSquare} size="sm" className="shrink-0 text-text-muted" />
                      <span className="truncate">{c.name}</span>
                    </button>
                  ))}
                </nav>
                <div className="flex min-w-0 flex-1 flex-col gap-3">
                  <div className="flex flex-col gap-2 sm:flex-row">
                    <div className="md:hidden">
                      <Select value={channel?.id ?? ''} onValueChange={setPicked}>
                        <SelectTrigger className="w-full sm:w-56" aria-label={t('portal.m.g.channels')} data-testid="member-channel-pick">
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          {g.channels.map((c) => (
                            <SelectItem key={c.id} value={c.id}>
                              {c.name}
                            </SelectItem>
                          ))}
                        </SelectContent>
                      </Select>
                    </div>
                    <form
                      className="flex min-w-0 flex-1 gap-2"
                      role="search"
                      onSubmit={(e) => {
                        e.preventDefault();
                        setQuery(typed.trim());
                      }}
                    >
                      <Input type="search" aria-label={t('portal.m.g.search')} placeholder={t('portal.m.g.search')} value={typed} onChange={(e) => (setTyped(e.target.value), e.target.value === '' && setQuery(''))} data-testid="member-search" />
                      <Button type="submit" variant="ghost" size="icon" aria-label={t('portal.m.g.search')}>
                        <Icon icon={Search} size="sm" />
                      </Button>
                    </form>
                  </div>
                  {query ? <SearchResults group={g} query={query} /> : channel ? <Channel group={g} channel={channel} /> : <p className="text-body text-text-muted">{t('portal.m.g.noChannels')}</p>}
                </div>
              </div>
            </>
          );
        }}
      </MemberRead>
    </div>
  );
}

function GroupMenu({ group }: { group: OpenGroup }) {
  const { t, format } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const href = usePortalHref();
  const [leaving, setLeaving] = useState(false);
  const [reading, setReading] = useState(false);
  const billing = useHome().data?.parts.includes('invoices') ?? false;
  const left = useToolQuery('memberships.communities.leave.preview', leaving ? { id: group.id } : null);
  const paying = left.data?.paying ?? [];
  return (
    <>
      <PortalLink to={`communities/${group.id}/leaderboard`} className="inline-flex h-control items-center gap-2 rounded-md border border-border px-3 text-body text-text hover:bg-hover" testId="member-leaderboard-link">
        <Icon icon={Trophy} size="sm" />
        {t('portal.m.g.leaderboard')}
      </PortalLink>
      <Menu>
        <MenuTrigger asChild>
          <Button variant="ghost" size="icon" aria-label={t('portal.m.g.more')} data-testid="member-group-menu">
            <Icon icon={MoreHorizontal} />
          </Button>
        </MenuTrigger>
        <MenuContent>
          {group.terms ? <MenuItem onSelect={() => setReading(true)}>{t('portal.m.g.terms')}</MenuItem> : null}
          <MenuItem onSelect={() => setLeaving(true)} data-testid="member-group-leave">
            {t('portal.m.g.leave')}
          </MenuItem>
        </MenuContent>
      </Menu>
      <Dialog open={reading} onOpenChange={setReading}>
        <DialogContent title={t('portal.m.g.termsTitle', { name: group.name })} closeLabel={t('shell.close')}>
          <p className="max-h-80 overflow-y-auto whitespace-pre-wrap text-body text-text">{group.terms}</p>
        </DialogContent>
      </Dialog>
      <Dialog open={leaving} onOpenChange={setLeaving}>
        <DialogContent title={t('portal.m.g.leaveTitle', { name: group.name })} description={t('portal.m.g.leaveHint')} closeLabel={t('shell.close')}>
          {paying.length ? (
            <Notice
              tone="warning"
              title={t('portal.m.g.leavePaying', { names: format.list(paying.map((p) => p.offerName)) })}
              {...(billing ? { action: <PortalLink to="billing" className="text-body-medium text-text-accent underline">{t('portal.m.billing')}</PortalLink> } : {})}
              data-testid="member-group-leave-paying"
            />
          ) : null}
          <Button
            variant="danger"
            className="self-end"
            disabled={left.loading}
            data-testid="member-group-leave-confirm"
            onClick={() =>
              void act({ tool: 'memberships.communities.leave', input: { id: group.id }, done: () => t('portal.m.g.left'), refresh: ['memberships.portal.home'], undoable: false }).then((done) => {
                if (done) void navigate({ href: href('communities') });
              })
            }
          >
            {t('portal.m.g.leave')}
          </Button>
        </DialogContent>
      </Dialog>
    </>
  );
}

function Onboarding({ groupId }: { groupId: string }) {
  const { t } = useApp();
  const steps = useToolQuery('memberships.onboarding.get', { communityId: groupId });
  const list = steps.data?.steps ?? [];
  if (list.length === 0 || list.every((s) => s.done)) return null;
  return (
    <Card title={t('portal.m.g.gettingStarted', { done: list.filter((s) => s.done).length, of: list.length })} data-testid="member-onboarding">
      <ul className="flex flex-col gap-2 p-4">
        {list.map((s) => (
          <li key={s.id} className="flex items-center gap-2 text-body text-text">
            <Checkbox checked={s.done} disabled aria-label={s.label} />
            <span className={cn(s.done && 'text-text-muted line-through')}>{s.label}</span>
          </li>
        ))}
      </ul>
    </Card>
  );
}

function useTerms(group: OpenGroup) {
  const [asking, setAsking] = useState<null | ((accept: boolean) => void)>(null);
  const needs = group.terms.trim() !== '' && !group.termsAccepted;
  const withTerms = (send: (acceptTerms: boolean) => Promise<unknown>) => {
    if (!needs) return void send(false);
    setAsking(() => (accept: boolean) => {
      setAsking(null);
      if (accept) void send(true);
    });
  };
  const dialog = <TermsDialog group={group} open={asking !== null} onAnswer={(accept) => asking?.(accept)} />;
  return { withTerms, dialog };
}

function TermsDialog({ group, open, onAnswer }: { group: OpenGroup; open: boolean; onAnswer: (accept: boolean) => void }) {
  const { t } = useApp();
  return (
    <Dialog open={open} onOpenChange={(o) => (o ? null : onAnswer(false))}>
      <DialogContent title={t('portal.m.g.termsTitle', { name: group.name })} closeLabel={t('shell.close')} data-testid="member-terms">
        <p className="max-h-80 overflow-y-auto whitespace-pre-wrap rounded-md border border-border p-3 text-body text-text">{group.terms}</p>
        <Button variant="primary" className="self-end" onClick={() => onAnswer(true)} data-testid="member-terms-accept">
          {t('portal.m.g.termsAccept')}
        </Button>
      </DialogContent>
    </Dialog>
  );
}

function Channel({ group, channel }: { group: OpenGroup; channel: OpenGroup['channels'][number] }) {
  const { t } = useApp();
  const posts = usePagedList('memberships.posts.list', channel.locked ? null : { channelId: channel.id, limit: 50 });
  if (channel.locked)
    return (
      <Notice tone="info" title={t('portal.m.g.lockedTitle', { name: channel.name })} description={channel.description || null} data-testid="member-channel-locked" />
    );
  return (
    <div className="flex flex-col gap-3" data-testid="member-feed">
      {channel.description ? <p className="text-body text-text-muted">{channel.description}</p> : null}
      {channel.kind === 'announcement' ? <p className="text-small text-text-muted">{t('portal.m.g.announcementsOnly')}</p> : <Composer group={group} channelId={channel.id} />}
      <MemberRead query={posts} empty={(d) => d.posts.length === 0} icon={MessageSquare} emptyTitle={t('portal.m.g.noPosts')}>
        {(d) => (
          <ul className="flex flex-col gap-3">
            {d.posts.map((p) => (
              <PostCard key={p.id} group={group} post={p} />
            ))}
          </ul>
        )}
      </MemberRead>
      {posts.pager}
    </div>
  );
}

function SearchResults({ group, query }: { group: OpenGroup; query: string }) {
  const { t } = useApp();
  const found = useToolQuery('memberships.posts.search', { query, communityId: group.id });
  return (
    <MemberRead query={found} empty={(d) => d.results.length === 0} icon={Search} emptyTitle={t('portal.m.g.noResults', { query })}>
      {(d) => (
        <ul className="flex flex-col gap-3" data-testid="member-search-results">
          {d.results.map((p) => (
            <PostCard key={p.id} group={group} post={p} quiet />
          ))}
        </ul>
      )}
    </MemberRead>
  );
}

function Composer({ group, channelId }: { group: OpenGroup; channelId: string }) {
  const { t } = useApp();
  const act = useAct();
  const [body, setBody] = useState('');
  const [polling, setPolling] = useState(false);
  const [question, setQuestion] = useState('');
  const [choices, setChoices] = useState(['', '']);
  const [mature, setMature] = useState(false);
  const { withTerms, dialog } = useTerms(group);
  const filled = choices.map((c) => c.trim()).filter((c) => c !== '');
  const ready = body.trim() !== '' || (polling && filled.length >= 2);
  const post = (acceptTerms: boolean) =>
    act({
      tool: 'memberships.posts.create',
      input: { channelId, body: body.trim(), ...(polling && filled.length >= 2 ? { poll: { question: question.trim(), choices: filled } } : {}), ...(mature ? { mature: true } : {}), ...(acceptTerms ? { acceptTerms: true } : {}) },
      done: (p) => (p.status === 'held' ? t('portal.m.g.held') : t('portal.m.g.posted')),
      refresh: FEED,
      undoable: false,
    }).then((done) => {
      if (!done) return;
      setBody('');
      setPolling(false);
      setQuestion('');
      setChoices(['', '']);
      setMature(false);
    });
  return (
    <form
      className="flex flex-col gap-2 rounded-md border border-border bg-surface p-3"
      onSubmit={(e) => {
        e.preventDefault();
        withTerms(post);
      }}
      data-testid="member-composer"
    >
      <Textarea aria-label={t('portal.m.g.write')} placeholder={t('portal.m.g.write')} value={body} onChange={(e) => setBody(e.target.value)} data-testid="member-post-body" />
      {polling ? (
        <div className="flex flex-col gap-2" data-testid="member-poll-editor">
          <Input aria-label={t('portal.m.g.pollQuestion')} placeholder={t('portal.m.g.pollQuestion')} value={question} onChange={(e) => setQuestion(e.target.value)} />
          {choices.map((c, i) => (
            <Input key={i} aria-label={t('portal.m.g.pollChoice', { n: i + 1 })} placeholder={t('portal.m.g.pollChoice', { n: i + 1 })} value={c} onChange={(e) => setChoices((all) => all.map((x, j) => (j === i ? e.target.value : x)))} />
          ))}
          {choices.length < 10 ? (
            <Button variant="ghost" size="sm" className="self-start" onClick={() => setChoices((all) => [...all, ''])}>
              {t('portal.m.g.pollAdd')}
            </Button>
          ) : null}
        </div>
      ) : null}
      <div className="flex flex-wrap items-center gap-3">
        <Button variant="ghost" size="sm" onClick={() => setPolling((p) => !p)} aria-pressed={polling} data-testid="member-poll-toggle">
          {t('portal.m.g.poll')}
        </Button>
        <Label className="flex items-center gap-2 text-body text-text-secondary">
          <Checkbox checked={mature} onCheckedChange={(v) => setMature(v === true)} />
          {t('portal.m.g.mature')}
        </Label>
        <Button type="submit" variant="primary" className="ms-auto" disabled={!ready} data-testid="member-post-send">
          {t('portal.m.g.post')}
        </Button>
      </div>
      {dialog}
    </form>
  );
}

function PostCard({ group, post, quiet = false }: { group: OpenGroup; post: MemberPost; quiet?: boolean }) {
  const { t, format } = useApp();
  const act = useAct();
  const me = useMe();
  const mine = post.author.kind === 'member' && post.author.id === me;
  const [open, setOpen] = useState(false);
  const comments = post.comments ?? [];
  return (
    <li className="flex flex-col gap-3 rounded-md border border-border bg-surface p-4" data-testid="member-post">
      <div className="flex items-start gap-2">
        <span className="min-w-0 flex-1">
          <PersonLine who={post.author} sub={format.dateTime(new Date(post.createdAt))} />
        </span>
        {post.pinned ? <Icon icon={Pin} size="sm" className="text-text-muted" aria-label={t('portal.m.g.pinned')} /> : null}
        {post.mature ? <Badge tone="warning">{t('portal.m.g.matureBadge')}</Badge> : null}
        <PostMenu group={group} post={post} mine={mine} />
      </div>
      {post.status === 'held' ? <Notice tone="warning" title={t('portal.m.g.heldTitle')} description={post.heldReason ?? undefined} data-testid="member-post-held" /> : null}
      {post.body ? <p className="whitespace-pre-wrap break-words text-body text-text">{post.body}</p> : null}
      {post.poll ? <Poll post={post} /> : null}
      {quiet ? null : (
        <>
          <Reactions post={post} />
          <div className="flex items-center gap-2">
            <Button variant="ghost" size="sm" onClick={() => setOpen((o) => !o)} aria-expanded={open} data-testid="member-post-comments">
              <Icon icon={MessageSquare} size="sm" />
              {t('portal.m.g.comments', { n: comments.length })}
            </Button>
          </div>
          {open ? (
            <div className="flex flex-col gap-3 border-t border-border pt-3">
              {comments.map((c) => (
                <div key={c.id} className="flex flex-col gap-1" data-testid="member-comment">
                  <PersonLine who={c.author} size={22} sub={format.dateTime(new Date(c.createdAt))} />
                  {c.status === 'held' ? <p className="text-small text-warning">{t('portal.m.g.heldTitle')}{c.heldReason ? `: ${c.heldReason}` : ''}</p> : null}
                  <p className="whitespace-pre-wrap break-words ps-8 text-body text-text">{c.body}</p>
                </div>
              ))}
              {post.commentsClosed ? <p className="text-small text-text-muted">{t('portal.m.g.commentsClosed')}</p> : <CommentBox group={group} postId={post.id} act={act} />}
            </div>
          ) : null}
        </>
      )}
    </li>
  );
}

function CommentBox({ group, postId, act }: { group: OpenGroup; postId: string; act: ReturnType<typeof useAct> }) {
  const { t } = useApp();
  const [body, setBody] = useState('');
  const { withTerms, dialog } = useTerms(group);
  const send = (acceptTerms: boolean) =>
    act({
      tool: 'memberships.comments.create',
      input: { postId, body: body.trim(), ...(acceptTerms ? { acceptTerms: true } : {}) },
      done: (c) => (c.status === 'held' ? t('portal.m.g.held') : t('portal.comments.replied')),
      refresh: FEED,
      undoable: false,
    }).then((done) => {
      if (done) setBody('');
    });
  return (
    <form
      className="flex flex-col gap-2"
      onSubmit={(e) => {
        e.preventDefault();
        withTerms(send);
      }}
    >
      <Textarea aria-label={t('portal.m.comment')} placeholder={t('portal.m.comment')} value={body} onChange={(e) => setBody(e.target.value)} data-testid="member-comment-body" />
      <Button type="submit" size="sm" className="self-end" disabled={!body.trim()} data-testid="member-comment-send">
        {t('portal.comments.send')}
      </Button>
      {dialog}
    </form>
  );
}

function Poll({ post }: { post: MemberPost }) {
  const { t } = useApp();
  const act = useAct();
  const poll = post.poll;
  if (!poll) return null;
  const total = poll.choices.reduce((n, c) => n + c.votes, 0);
  return (
    <fieldset className="flex flex-col gap-2" data-testid="member-poll">
      {poll.question ? <legend className="pb-1 text-body-medium text-text">{poll.question}</legend> : null}
      {poll.choices.map((c, i) => (
        <button
          key={i}
          type="button"
          aria-pressed={poll.myVote === i}
          onClick={() => void act({ tool: 'memberships.posts.vote', input: { postId: post.id, choice: i }, done: () => t('portal.m.g.voted'), refresh: FEED, undoable: false })}
          className="flex items-center gap-2 rounded-md border border-border px-3 py-2 text-start text-body text-text hover:bg-hover aria-pressed:border-accent aria-pressed:bg-accent-soft"
          data-testid="member-poll-choice"
        >
          <span className="min-w-0 flex-1 truncate">{c.text}</span>
          <Mono className="text-small text-text-muted">{total ? `${Math.round((c.votes / total) * 100)}%` : '0%'}</Mono>
        </button>
      ))}
      <span className="text-small text-text-muted">{t('portal.m.g.votes', { n: total })}</span>
    </fieldset>
  );
}

function Reactions({ post }: { post: MemberPost }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [mine, setMine] = useState<string | null>(null);
  const [counts, setCounts] = useState(post.reactions);
  const set = async (emoji: string | null) => {
    try {
      const { data } = await api.change('memberships.reactions.set', { postId: post.id, emoji });
      setMine(data.emoji);
      setCounts(data.reactions);
    } catch (caught) {
      toast({ message: caught instanceof Error ? caught.message : String(caught), tone: 'danger' });
    }
  };
  const shown = Object.entries(counts).filter(([, n]) => n > 0);
  return (
    <div className="flex flex-wrap items-center gap-1.5" data-testid="member-reactions">
      {shown.map(([emoji, n]) => (
        <button
          key={emoji}
          type="button"
          aria-pressed={mine === emoji}
          aria-label={t('portal.m.g.reactWith', { emoji })}
          onClick={() => void set(mine === emoji ? null : emoji)}
          className="inline-flex h-control items-center gap-1 rounded-full border border-border px-2 text-body hover:bg-hover aria-pressed:border-accent aria-pressed:bg-accent-soft"
        >
          <span aria-hidden>{emoji}</span>
          <Mono className="text-small text-text-secondary">{n}</Mono>
        </button>
      ))}
      <Menu>
        <MenuTrigger asChild>
          <Button variant="ghost" size="icon" aria-label={t('portal.m.g.react')} data-testid="member-react">
            <Icon icon={SmilePlus} size="sm" />
          </Button>
        </MenuTrigger>
        <MenuContent align="start" className="flex gap-1 p-1">
          {REACTIONS.map((emoji) => (
            <MenuItem key={emoji} onSelect={() => void set(emoji)} aria-label={t('portal.m.g.reactWith', { emoji })} data-testid="member-react-emoji">
              <span aria-hidden className="text-title-md">
                {emoji}
              </span>
            </MenuItem>
          ))}
        </MenuContent>
      </Menu>
    </div>
  );
}

function PostMenu({ group, post, mine }: { group: OpenGroup; post: MemberPost; mine: boolean }) {
  const { t } = useApp();
  const act = useAct();
  const api = useApi();
  const toast = useToast();
  const navigate = useNavigate();
  const href = usePortalHref();
  const name = useShownName()(post.author);
  const [dialog, setDialog] = useState<'edit' | 'report' | null>(null);
  const [body, setBody] = useState(post.body);
  const [reason, setReason] = useState<(typeof REASONS)[number]>('spam');
  const [note, setNote] = useState('');
  const member = post.author.kind === 'member';
  const block = async (blocked: boolean) => {
    try {
      await api.change('memberships.blocks.create', { contactId: post.author.id, blocked });
      api.cache.invalidate(...FEED, 'memberships.dms.list');
      toast(
        blocked
          ? { message: t('portal.m.g.blocked', { name }), actionLabel: t('records.undo'), onAction: () => void block(false) }
          : { message: t('portal.m.g.unblocked', { name }) },
      );
    } catch (caught) {
      toast({ message: caught instanceof Error ? caught.message : String(caught), tone: 'danger' });
    }
  };
  return (
    <>
      <Menu>
        <MenuTrigger asChild>
          <Button variant="ghost" size="icon" aria-label={t('portal.m.g.postMenu')} data-testid="member-post-menu">
            <Icon icon={MoreHorizontal} size="sm" />
          </Button>
        </MenuTrigger>
        <MenuContent>
          {mine ? (
            <MenuItem onSelect={() => (setBody(post.body), setDialog('edit'))} data-testid="member-post-edit">
              {t('portal.m.g.edit')}
            </MenuItem>
          ) : null}
          {!mine && member && group.allowDms ? (
            <MenuItem
              onSelect={() => {
                rememberName(post.author.id, post.author.name);
                void navigate({ href: href(`messages/${post.author.id}`) });
              }}
              data-testid="member-post-message"
            >
              {t('portal.m.g.message', { name })}
            </MenuItem>
          ) : null}
          {!mine ? (
            <MenuItem onSelect={() => setDialog('report')} data-testid="member-post-report">
              {t('portal.m.g.report')}
            </MenuItem>
          ) : null}
          {!mine && member ? (
            <>
              <MenuSeparator />
              <MenuItem onSelect={() => void block(true)} data-testid="member-post-block">
                {t('portal.m.g.block', { name })}
              </MenuItem>
            </>
          ) : null}
        </MenuContent>
      </Menu>
      <Dialog open={dialog === 'edit'} onOpenChange={(o) => setDialog(o ? 'edit' : null)}>
        <DialogContent title={t('portal.m.g.editTitle')} closeLabel={t('shell.close')}>
          <form
            className="flex flex-col gap-3"
            onSubmit={(e) => {
              e.preventDefault();
              void act({ tool: 'memberships.posts.update', input: { id: post.id, body: body.trim() }, done: () => t('portal.m.saved'), refresh: FEED, undoable: false }).then((done) => done && setDialog(null));
            }}
          >
            <Textarea aria-label={t('portal.m.g.write')} value={body} onChange={(e) => setBody(e.target.value)} data-testid="member-post-edit-body" />
            <Button type="submit" variant="primary" className="self-end" disabled={!body.trim()}>
              {t('portal.m.g.save')}
            </Button>
          </form>
        </DialogContent>
      </Dialog>
      <ReportDialog
        open={dialog === 'report'}
        onClose={() => setDialog(null)}
        reason={reason}
        setReason={setReason}
        note={note}
        setNote={setNote}
        onSend={() =>
          void act({ tool: 'memberships.reports.create', input: { postId: post.id, reason, ...(note.trim() ? { note: note.trim() } : {}) }, done: () => t('portal.m.g.reported'), refresh: [], undoable: false }).then((done) => {
            if (done) setDialog(null);
          })
        }
      />
    </>
  );
}

export function ReportDialog({
  open,
  onClose,
  reason,
  setReason,
  note,
  setNote,
  onSend,
}: {
  open: boolean;
  onClose: () => void;
  reason: (typeof REASONS)[number];
  setReason: (r: (typeof REASONS)[number]) => void;
  note: string;
  setNote: (n: string) => void;
  onSend: () => void;
}) {
  const { t } = useApp();
  return (
    <Dialog open={open} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('portal.m.g.reportTitle')} description={t('portal.m.g.reportHint')} closeLabel={t('shell.close')} data-testid="member-report">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            onSend();
          }}
        >
          <FieldRow label={t('portal.m.g.reason')} htmlFor="report-reason">
            <Select value={reason} onValueChange={(v) => setReason(REASONS.find((r) => r === v) ?? 'other')}>
              <SelectTrigger id="report-reason" data-testid="member-report-reason">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {REASONS.map((r) => (
                  <SelectItem key={r} value={r}>
                    {t(`portal.m.g.reason.${r}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          <FieldRow label={t('portal.m.g.reportNote')} htmlFor="report-note">
            <Textarea id="report-note" value={note} onChange={(e) => setNote(e.target.value)} />
          </FieldRow>
          <Button type="submit" variant="primary" className="self-end" data-testid="member-report-send">
            {t('portal.m.g.reportSend')}
          </Button>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export type ReportReason = (typeof REASONS)[number];

interface Leaderboard {
  period: '7d' | '30d' | 'all';
  leaders: { rank: number; contactId: string; name: string | null; points: number; level: number }[];
  me: { balance: number; level: number; rank: number | null } | null;
}

export function MemberLeaderboardScreen() {
  const { t } = useApp();
  const { groupId = '' } = useParams({ strict: false });
  const me = useMe();
  const [period, setPeriod] = useState<Leaderboard['period']>('30d');
  const board = useToolQuery('memberships.leaderboards.get', { communityId: groupId, period });
  return (
    <div className="flex flex-col gap-4" data-testid="member-leaderboard">
      <PortalLink to={`communities/${groupId}`} className="-ms-1 inline-flex items-center gap-1 self-start rounded-sm px-1 text-body text-text-muted hover:text-text">
        <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
        {t('portal.m.g.backToGroup')}
      </PortalLink>
      <MemberTitle
        title={t('portal.m.g.leaderboard')}
        actions={
          <Select value={period} onValueChange={(v) => setPeriod(v === '7d' || v === 'all' ? v : '30d')}>
            <SelectTrigger className="w-40" aria-label={t('portal.m.g.period')} data-testid="member-leaderboard-period">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="7d">{t('portal.m.g.period.7d')}</SelectItem>
              <SelectItem value="30d">{t('portal.m.g.period.30d')}</SelectItem>
              <SelectItem value="all">{t('portal.m.g.period.all')}</SelectItem>
            </SelectContent>
          </Select>
        }
      />
      <MemberRead query={board} empty={(b) => b.leaders.length === 0 && b.me === null} icon={Trophy} emptyTitle={t('portal.m.g.noPoints')}>
        {(b) => (
          <>
            {b.me ? (
              <div className="grid grid-cols-3 gap-2" data-testid="member-leaderboard-me">
                <Figure label={t('portal.m.g.yourRank')} value={b.me.rank === null ? '–' : `#${b.me.rank}`} />
                <Figure label={t('portal.m.g.yourLevel')} value={String(b.me.level)} />
                <Figure label={t('portal.m.g.yourPoints')} value={String(b.me.balance)} />
              </div>
            ) : null}
            <Card>
              <ol className="flex flex-col">
                {b.leaders.map((l) => (
                  <li key={l.contactId} className={cn('flex items-center gap-3 border-b border-border px-4 py-3 last:border-b-0', l.contactId === me && 'bg-selected')} data-testid="member-leader">
                    <Mono className="w-8 shrink-0 text-body-medium text-text-muted">{l.rank}</Mono>
                    <span className="min-w-0 flex-1">
                      <PersonLine who={{ kind: 'member', id: l.contactId, name: l.name }} sub={t('portal.m.g.level', { n: l.level })} />
                    </span>
                    <Mono className="text-body-medium text-text">{l.points}</Mono>
                  </li>
                ))}
              </ol>
            </Card>
          </>
        )}
      </MemberRead>
    </div>
  );
}

function Figure({ label, value }: { label: string; value: ReactNode }) {
  return (
    <div className="flex flex-col gap-0.5 rounded-md border border-border bg-surface p-3">
      <span className="text-small text-text-muted">{label}</span>
      <Mono className="text-title-md text-text">{value}</Mono>
    </div>
  );
}

export function MemberLiveScreen() {
  const { t } = useApp();
  const { sessionId = '' } = useParams({ strict: false });
  const navigate = useNavigate();
  const href = usePortalHref();
  const [title, setTitle] = useState<string | null>(null);
  return (
    <div className="flex flex-col gap-4" data-testid="member-live">
      <MemberTitle title={title ?? t('portal.m.live.title')} />
      <LiveSessionRoom sessionId={sessionId} onJoined={(s) => setTitle(s.title)} onLeave={() => void navigate({ href: href('') })} />
    </div>
  );
}
