// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useCallback, useEffect, useState } from 'react';
import { useApi } from '../../api/api-context.tsx';
import type { EditorSession } from '../types.ts';

const RENEW_EVERY_MS = 30_000;

export function useEditorSession(projectId: string, pageId: string, onError: (caught: unknown) => void): { session: EditorSession | undefined; reopen: () => void } {
  const api = useApi();
  const [session, setSession] = useState<EditorSession>();
  const [opening, setOpening] = useState(0);
  const reopen = useCallback(() => setOpening((n) => n + 1), []);
  useEffect(() => {
    let closed = false;
    let token: string | undefined;
    let mode: EditorSession['mode'];
    const close = () => {
      if (token) void api.call('sites.editor.close', { token }, { keepalive: true }).catch(() => undefined);
      token = undefined;
    };
    const renew = () => {
      if (!token) return;
      api.call('sites.editor.renew', { token }).then(
        (now) => {
          if (closed) return;
          if (mode === 'read-only' && now.mode === 'edit') return reopen();
          mode = now.mode;
          setSession((held) => (held && (held.mode !== now.mode || held.lockedBy?.name !== now.lockedBy?.name) ? { ...held, ...now } : held));
        },
        () => undefined,
      );
    };
    const onShow = (event: PageTransitionEvent) => {
      if (event.persisted) reopen();
    };
    const onSeen = () => {
      if (document.visibilityState === 'visible') renew();
    };
    const every = window.setInterval(renew, RENEW_EVERY_MS);
    window.addEventListener('pagehide', close);
    window.addEventListener('pageshow', onShow);
    document.addEventListener('visibilitychange', onSeen);
    api.call('sites.editor.open', { projectId, pageId, renews: true }).then(
      (opened) => {
        token = opened.token;
        mode = opened.mode;
        if (closed) close();
        else setSession(opened);
      },
      (caught: unknown) => {
        if (!closed) onError(caught);
      },
    );
    return () => {
      closed = true;
      window.clearInterval(every);
      window.removeEventListener('pagehide', close);
      window.removeEventListener('pageshow', onShow);
      document.removeEventListener('visibilitychange', onSeen);
      close();
    };
  }, [api, projectId, pageId, onError, opening, reopen]);
  return { session, reopen };
}
