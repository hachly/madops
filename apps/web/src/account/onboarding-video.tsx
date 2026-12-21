// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogClose, DialogContent, Icon, cn } from '@mados/ui';
import { X } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { ReadCache, useApi, useToolQuery } from '../api/api-context.tsx';
import { useBoot } from '../api/boot.ts';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { VideoPlayer } from '../portal/video-player.tsx';

export type OnboardingVideoLinks = NonNullable<ToolOutput<'account.home.get'>['onboardingVideo']>;

const PREFERENCES = 'users.preferences.get';
const RATES = [1, 1.5, 2] as const;
const OPEN_DIALOG = '[role="dialog"], [role="alertdialog"]';
const NEW_ACCOUNT_MS = 30 * 86_400_000;

function whenNoDialog(then: () => void): () => void {
  if (!document.querySelector(OPEN_DIALOG)) {
    then();
    return () => undefined;
  }
  const watch = new MutationObserver(() => {
    if (document.querySelector(OPEN_DIALOG)) return;
    watch.disconnect();
    then();
  });
  watch.observe(document.body, { childList: true, subtree: true });
  return () => watch.disconnect();
}

function Player({ video, onEnded }: { video: OnboardingVideoLinks; onEnded: () => void }) {
  const { t, format, prefs } = useApp();
  const [links] = useState(video);
  const [rate, setRate] = useState<number>(1);
  const stream = useMemo(() => {
    let label = 'en';
    try {
      label = new Intl.DisplayNames([prefs.locale], { type: 'language' }).of('en') ?? label;
    } catch {
    }
    return { url: links.url, query: '', captions: [{ language: 'en', label, url: links.captionsUrl }] };
  }, [links, prefs.locale]);
  return (
    <>
      <div className="flex items-center justify-between gap-3">
        <div role="group" aria-label={t('onboarding.video.speed')} className="flex gap-0.5 rounded-md bg-surface-subtle p-0.5" data-testid="onboarding-video-speed">
          {RATES.map((r) => (
            <button
              key={r}
              type="button"
              aria-pressed={rate === r}
              onClick={() => setRate(r)}
              className={cn('h-control-sm min-w-11 rounded-sm px-2.5 text-small-medium tabular-nums', rate === r ? 'bg-surface text-text shadow-selected-tab' : 'text-text-secondary hover:text-text')}
              data-testid={`onboarding-video-speed-${r}`}
            >
              {t('onboarding.video.rate', { rate: format.number(r) })}
            </button>
          ))}
        </div>
        <DialogClose asChild>
          <Button variant="ghost" size="icon-sm" className="max-sm:size-11" aria-label={t('shell.close')} data-testid="onboarding-video-close">
            <Icon icon={X} />
          </Button>
        </DialogClose>
      </div>
      <VideoPlayer stream={stream} poster={links.posterUrl} rate={rate} onWatch={(kind) => (kind === 'ended' ? onEnded() : undefined)} testId="onboarding-video-player" />
    </>
  );
}

export function OnboardingVideo({ video, open, onOpenChange, opensItself }: { video: OnboardingVideoLinks | undefined; open: boolean; onOpenChange: (open: boolean) => void; opensItself: boolean }) {
  const { t } = useApp();
  const api = useApi();
  const seen = useToolQuery(PREFERENCES, video ? {} : null).data?.onboardingVideoSeen;
  const marking = useRef(false);
  const opened = useRef(false);
  const show = useRef(onOpenChange);
  show.current = onOpenChange;
  const createdAt = useBoot().data?.session.account.createdAt;
  const fresh = createdAt !== undefined && Date.now() - Date.parse(createdAt) < NEW_ACCOUNT_MS;

  const has = video !== undefined;

  useEffect(() => {
    if (open) opened.current = true;
  }, [open]);

  useEffect(() => {
    if (!has || !opensItself || !fresh || seen !== false || opened.current) return undefined;
    return whenNoDialog(() => {
      if (opened.current) return;
      opened.current = true;
      show.current(true);
    });
  }, [has, opensItself, fresh, seen]);

  const markSeen = () => {
    if (seen === true || marking.current) return;
    marking.current = true;
    api.change('users.preferences.set', { onboardingVideoSeen: true }).then(
      ({ data }) => api.cache.set(ReadCache.key(PREFERENCES, {}), data),
      () => {
        marking.current = false;
      },
    );
  };

  if (!video) return null;
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) markSeen();
        onOpenChange(next);
      }}
    >
      <DialogContent title={t('onboarding.video.watch')} hideHeader closeLabel={t('shell.close')} className="max-w-220" onOpenAutoFocus={(event) => {
          event.preventDefault();
          if (event.currentTarget instanceof HTMLElement) event.currentTarget.focus();
        }} data-testid="onboarding-video">
        <Player video={video} onEnded={markSeen} />
      </DialogContent>
    </Dialog>
  );
}
