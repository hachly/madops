// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Menu, MenuContent, MenuItem, MenuTrigger, Mono } from '@mados/ui';
import { Braces } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';

const asWritten = (name: string) => `{{${name}}}`;

export function CustomValuePicker({ onPick }: { onPick: (text: string) => void }) {
  const { t } = useApp();
  const offered = useToolQuery('social.posts.preview', {});
  const fields = offered.data?.fields ?? [];
  return (
    <Menu>
      <MenuTrigger asChild>
        <Button size="sm" variant="ghost" data-testid="post-values-open">
          <Icon icon={Braces} size="sm" />
          {t('marketing.post.values.insert')}
        </Button>
      </MenuTrigger>
      <MenuContent align="end" className="max-h-80 w-80 overflow-y-auto" onCloseAutoFocus={(e) => e.preventDefault()}>
        {offered.error ? <p className="p-2 text-small text-danger">{offered.error.message}</p> : null}
        {fields.map((field) => (
          <MenuItem key={field.name} className="h-auto min-w-0 flex-col items-start gap-0.5 py-2" onSelect={() => onPick(asWritten(field.name))} title={asWritten(field.name)} data-testid="post-value-option">
            <span className="w-full truncate text-body-medium">{field.label}</span>
            <Mono className="w-full truncate text-mono-meta text-text-muted">{asWritten(field.name)}</Mono>
          </MenuItem>
        ))}
      </MenuContent>
    </Menu>
  );
}

export interface Filled {
  filled: string;
  problems: { field: string; message: string }[];
}

export function useFilled(texts: readonly string[]): ReadonlyMap<string, Filled> {
  const api = useApi();
  const askedKey = JSON.stringify([...new Set(texts.filter((x) => x.includes('{{')))]);
  const [answer, setAnswer] = useState<{ key: string; byText: ReadonlyMap<string, Filled> }>({ key: '[]', byText: new Map() });
  const latest = useRef(askedKey);
  latest.current = askedKey;
  useEffect(() => {
    const words: string[] = JSON.parse(askedKey) as string[];
    if (words.length === 0) return;
    const timer = setTimeout(() => {
      void Promise.all(words.map((w) => api.call('social.posts.preview', { texts: [w] }).then((got) => got.texts[0], () => undefined))).then((got) => {
        if (latest.current === askedKey) setAnswer({ key: askedKey, byText: new Map(words.flatMap((w, i) => { const one = got[i]; return one ? [[w, one] as const] : []; })) });
      });
    }, 400);
    return () => clearTimeout(timer);
  }, [api, askedKey]);
  return answer.key === askedKey ? answer.byText : new Map();
}

export function FilledPreview({ texts, filled }: { texts: readonly { key: string; label: string; text: string }[]; filled: ReadonlyMap<string, Filled> }) {
  const { t } = useApp();
  const shown = texts.flatMap((x) => {
    const got = x.text.includes('{{') ? filled.get(x.text) : undefined;
    return got && (got.filled !== x.text || got.problems.length > 0) ? [{ ...x, got }] : [];
  });
  if (shown.length === 0) return null;
  return (
    <div className="flex flex-col gap-2 rounded-md border border-border bg-surface-subtle p-3" data-testid="post-values-preview">
      <span className="text-small-medium text-text-muted">{t('marketing.post.values.preview')}</span>
      {shown.map((x) => (
        <div key={x.key} className="flex flex-col gap-1" data-testid={`post-values-${x.key}`}>
          {shown.length > 1 ? <span className="text-small text-text-muted">{x.label}</span> : null}
          <p className="whitespace-pre-wrap break-words text-body text-text" data-testid={`post-values-${x.key}-filled`}>
            {x.got.filled}
          </p>
          {x.got.problems.map((p) => (
            <p key={p.field} className="text-small text-danger" data-testid={`post-values-${x.key}-problem`}>
              {p.message}
            </p>
          ))}
        </div>
      ))}
    </div>
  );
}
