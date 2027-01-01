// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Avatar, Icon, Skeleton, cn } from '@mados/ui';
import { BadgeCheck, Camera, MessagesSquare } from 'lucide-react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { useContactLabel } from './contact-name.tsx';
import { useShownContact } from '../shared/contact-page.ts';
import { photoOf, useFileLink } from '../shared/contact-avatar.tsx';
import { IfMay } from '../shared/may.tsx';
import type { Conversation } from './types.ts';

type Profile = ToolOutput<'conversations.contact-profiles.get'>['profiles'][number];

const PROFILE_CHANNELS: ReadonlySet<string> = new Set(['facebook', 'instagram']);

export const showsSocialProfile = (conversation: Pick<Conversation, 'channel'>): boolean => PROFILE_CHANNELS.has(conversation.channel);

const PROFILES = 'conversations.contact-profiles.get';

const ownOf = (profiles: readonly Profile[], conversation: Pick<Conversation, 'channel' | 'channelAccountId'>): Profile | null =>
  profiles.find((p) => p.channelAccountId === conversation.channelAccountId) ?? profiles.find((p) => p.channel === conversation.channel) ?? null;

function useProfile(conversation: Conversation): { shown: boolean; profile: Profile | null | undefined } {
  const shown = PROFILE_CHANNELS.has(conversation.channel);
  const read = useToolQuery(PROFILES, shown ? { contactId: conversation.contactId } : null, false);
  if (!shown) return { shown, profile: null };
  if (read.error) return { shown, profile: null };
  if (!read.data) return { shown, profile: undefined };
  return { shown, profile: ownOf(read.data.profiles, conversation) };
}

function Handle({ profile, className }: { profile: Profile; className?: string }) {
  const { t } = useApp();
  if (profile.username === null || profile.profileUrl === null) return null;
  return (
    <a
      href={profile.profileUrl}
      target="_blank"
      rel="noopener noreferrer"
      className={cn('min-w-0 truncate text-text-accent hover:underline', className)}
      aria-label={t('conversations.profile.open', { username: profile.username })}
      data-testid="social-profile-username"
    >
      {t('conversations.profile.username', { username: profile.username })}
    </a>
  );
}

export function ProfileHandle({ conversation }: { conversation: Conversation }) {
  const { t } = useApp();
  const { profile } = useProfile(conversation);
  if (!profile?.username) return null;
  return (
    <span className="flex min-w-0 items-center gap-1" data-testid="thread-profile-handle">
      <Handle profile={profile} />
      {profile.verified ? <Icon icon={BadgeCheck} size="xs" className="shrink-0 text-text-accent" aria-label={t('conversations.profile.verified')} /> : null}
    </span>
  );
}

export function SocialProfileCard({ conversation, className }: { conversation: Conversation; className?: string }) {
  const { shown, profile } = useProfile(conversation);
  if (!shown) return null;
  return <ProfileCard contactId={conversation.contactId} channel={conversation.channel} profile={profile} {...(className === undefined ? {} : { className })} />;
}

export function ContactProfiles({ contactId, besides }: { contactId: string; besides?: Conversation }) {
  return (
    <IfMay tool={PROFILES}>
      <OtherProfiles contactId={contactId} {...(besides === undefined ? {} : { besides })} />
    </IfMay>
  );
}

function OtherProfiles({ contactId, besides }: { contactId: string; besides?: Conversation }) {
  const read = useToolQuery(PROFILES, { contactId }, false);
  const all = read.data?.profiles ?? [];
  const led = besides !== undefined && showsSocialProfile(besides) ? ownOf(all, besides) : null;
  const others = all.filter((p) => p !== led);
  if (others.length === 0) return null;
  return (
    <>
      {others.map((p) => (
        <ProfileCard key={p.channelAccountId} contactId={contactId} channel={p.channel} profile={p} />
      ))}
    </>
  );
}

function ProfileCard({ contactId, channel, profile, className }: { contactId: string; channel: string; profile: Profile | null | undefined; className?: string }) {
  const { t, format } = useApp();
  const contact = useShownContact(contactId);
  const filed = useFileLink(photoOf(contact.data));
  const label = useContactLabel();
  const instagram = channel === 'instagram';
  const network = t(instagram ? 'conversations.profile.source.instagram' : 'conversations.profile.source.messenger');
  const box = cn('flex min-h-20 items-center gap-3 border-b border-border px-4 py-3', className);
  if (profile === undefined) {
    return (
      <section className={box} role="status" aria-label={t('conversations.profile.loading')} data-testid="social-profile-loading">
        <Skeleton className="size-avatar-48 shrink-0 rounded-full" />
        <span className="flex min-w-0 flex-1 flex-col gap-2">
          <Skeleton className="w-32" />
          <Skeleton className="w-20" />
        </span>
      </section>
    );
  }
  const name = profile?.name ?? (profile?.username ? `@${profile.username}` : contact.data ? label(contact.data) : '');
  const photo = contact.data === undefined ? null : photoOf(contact.data) !== null ? filed : (profile?.pictureUrl ?? null);
  const facts = profile
    ? [
        profile.followerCount === null ? null : t('conversations.profile.followers', { count: format.number(profile.followerCount) }),
        profile.followsYou ? t('conversations.profile.followsYou') : null,
        profile.youFollow ? t('conversations.profile.youFollow') : null,
      ].filter((fact): fact is string => fact !== null)
    : [];
  return (
    <section className={box} aria-label={t('conversations.profile.label', { network })} data-testid="social-profile" data-channel={channel} data-found={profile?.found ? 'true' : 'false'}>
      <Avatar name={name || '?'} size={48} src={photo} />
      <span className="flex min-w-0 flex-1 flex-col gap-0.5">
        <span className="flex min-w-0 items-center gap-1">
          <span className="truncate text-body-medium text-text" data-testid="social-profile-name">
            {name}
          </span>
          {profile?.verified ? <Icon icon={BadgeCheck} size="sm" className="shrink-0 text-text-accent" aria-label={t('conversations.profile.verified')} data-testid="social-profile-verified" /> : null}
        </span>
        {profile ? <Handle profile={profile} className="text-small" /> : null}
        <span className="flex items-center gap-1 text-caption text-text-muted" data-testid="social-profile-source">
          <Icon icon={instagram ? Camera : MessagesSquare} size="xs" className="shrink-0" />
          {network}
        </span>
        {facts.length > 0 ? (
          <span className="truncate text-caption text-text-secondary" data-testid="social-profile-facts">
            {facts.join(' · ')}
          </span>
        ) : null}
      </span>
    </section>
  );
}
