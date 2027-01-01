// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Icon } from '@mados/ui';
import { Check, X } from 'lucide-react';
import { useApp } from '../../app-context.tsx';
import { ReplyText } from './markdown.tsx';

export interface Said {
  from: 'contact' | 'agent' | 'user' | 'note';
  text: string;
  at?: string | undefined;
  failed?: boolean | undefined;
}

export function Bubbles({ lines }: { lines: readonly Said[] }) {
  const { format } = useApp();
  return (
    <ol className="flex flex-col gap-3" data-testid="test-bubbles">
      {lines.map((line, i) => {
        if (line.from === 'note') {
          return (
            <li key={i} className="flex items-center gap-1.5 text-small text-text-muted">
              <Icon icon={line.failed ? X : Check} size="xs" className="shrink-0" />
              {line.text}
            </li>
          );
        }
        const agent = line.from === 'agent';
        return (
          <li key={i} className={`flex flex-col gap-1 ${agent ? 'items-start pe-8' : 'items-end ps-8'}`}>
            <div className={`rounded-lg px-3 py-2 text-message ${agent ? 'rounded-ss-sm bg-surface-subtle text-text' : 'rounded-se-sm bg-primary text-primary-text'}`}>{agent ? <ReplyText text={line.text} /> : line.text}</div>
            {line.at ? <span className="px-1 text-caption text-text-muted">{format.time(new Date(line.at))}</span> : null}
          </li>
        );
      })}
    </ol>
  );
}

export function Duration({ seconds, live = false }: { seconds: number; live?: boolean }) {
  return (
    <span className="inline-flex items-center gap-1.5 font-mono text-mono text-text" data-testid="call-duration">
      <span className={`size-1.5 rounded-full ${live ? 'bg-success' : 'bg-text-muted'}`} />
      {`${String(Math.floor(seconds / 60)).padStart(2, '0')}:${String(seconds % 60).padStart(2, '0')}`}
    </span>
  );
}
