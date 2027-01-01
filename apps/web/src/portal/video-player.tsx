// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Notice } from '@mados/ui';
import type Hls from 'hls.js';
import { useEffect, useRef, useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { recoverImport } from '../shell/stale-build.tsx';

export interface Stream {
  videoId: string;
  url: string;
  query: string;
  captions: { language: string; label: string; url: string }[];
  session: string;
}

export type WatchKind = 'play' | 'progress' | 'seek' | 'ended';

type Playable = Pick<Stream, 'url' | 'query' | 'captions'>;

const isManifest = (url: string) => new URL(url, window.location.href).pathname.endsWith('.m3u8');

type Caption = Playable['captions'][number];

export function captionLabel({ label, language }: { label: string; language: string }): string {
  if (label !== language) return label;
  try {
    return new Intl.DisplayNames([language], { type: 'language' }).of(language) ?? label;
  } catch {
    return label;
  }
}

function useLocalCaptions(captions: Caption[] | undefined): Caption[] {
  const [local, setLocal] = useState<Caption[]>([]);
  useEffect(() => {
    if (!captions?.length) {
      setLocal([]);
      return undefined;
    }
    let active = true;
    const made: string[] = [];
    void Promise.all(
      captions.map(async (c) => {
        try {
          const response = await fetch(c.url, { credentials: 'omit' });
          if (!response.ok) return null;
          const url = URL.createObjectURL(new Blob([await response.text()], { type: 'text/vtt' }));
          made.push(url);
          return { ...c, url };
        } catch {
          return null;
        }
      }),
    ).then((loaded) => {
      if (active) setLocal(loaded.filter((c): c is Caption => c !== null));
    });
    return () => {
      active = false;
      for (const url of made) URL.revokeObjectURL(url);
    };
  }, [captions]);
  return local;
}

export function VideoPlayer({ stream, onWatch, testId, poster, rate }: { stream: Playable | undefined; onWatch?: (kind: WatchKind, positionSeconds: number) => void; testId: string; poster?: string; rate?: number }) {
  const video = useRef<HTMLVideoElement>(null);
  const captions = useLocalCaptions(stream?.captions);
  const watch = useRef(onWatch);
  watch.current = onWatch;
  useEffect(() => {
    const element = video.current;
    if (!element || rate === undefined) return;
    element.defaultPlaybackRate = rate;
    element.playbackRate = rate;
  }, [rate, stream]);
  useEffect(() => {
    const element = video.current;
    if (!stream || !element) return;
    const query = stream.query.replace(/^\?/, '');
    const signed = (address: string) => {
      const start = address.indexOf('?');
      if (!query || (start >= 0 && `&${address.slice(start + 1)}&`.includes(`&${query}&`))) return address;
      return `${address}${start < 0 ? '?' : '&'}${query}`;
    };
    let hls: Hls | null = null;
    let active = true;
    const native = () => {
      if (active) element.src = signed(stream.url);
    };
    if (!isManifest(stream.url)) native();
    else void import('hls.js').then(({ default: Player }) => {
      if (!active) return;
      if (!Player.isSupported()) return native();
      hls = new Player({ xhrSetup: (xhr, address) => xhr.open('GET', signed(address), true) });
      hls.loadSource(stream.url);
      hls.attachMedia(element);
    }, (error: unknown) => {
      if (active && !element.canPlayType('application/vnd.apple.mpegurl')) recoverImport(error);
      native();
    });
    const send = (kind: WatchKind) => watch.current?.(kind, element.currentTime);
    let last = 0;
    const onPlay = () => send('play');
    const onSeek = () => send('seek');
    const onEnd = () => send('ended');
    const onTime = () => {
      if (element.currentTime - last >= 15) {
        last = element.currentTime;
        send('progress');
      }
    };
    element.addEventListener('play', onPlay);
    element.addEventListener('seeked', onSeek);
    element.addEventListener('ended', onEnd);
    element.addEventListener('timeupdate', onTime);
    return () => {
      active = false;
      element.removeEventListener('play', onPlay);
      element.removeEventListener('seeked', onSeek);
      element.removeEventListener('ended', onEnd);
      element.removeEventListener('timeupdate', onTime);
      if (hls) hls.destroy();
      else if (element.hasAttribute('src')) {
        element.removeAttribute('src');
        element.load();
      }
    };
  }, [stream]);
  return (
    <video
      ref={video}
      controls
      playsInline
      poster={poster}
      controlsList={rate === undefined ? undefined : 'noplaybackrate'}
      className="aspect-video w-full rounded-md bg-surface-subtle"
      data-testid={testId}
    >
      {captions.map((c) => (
        <track key={c.language} kind="captions" srcLang={c.language} label={captionLabel(c)} src={c.url} />
      ))}
    </video>
  );
}

export function VideoPreview({ videoId }: { videoId: string }) {
  const preview = useToolQuery('memberships.videos.preview', { id: videoId });
  if (preview.error) return <Notice tone="danger" title={preview.error.message} />;
  return <VideoPlayer stream={preview.data} testId="video-preview" />;
}
