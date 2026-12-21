// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Popover, PopoverContent, PopoverTrigger, Tooltip, fold, isApple, matchesShortcut, shortcutLabel } from '@mados/ui';
import { CircleAlert, Search } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApp } from '../../app-context.tsx';

export interface CanvasProblem {
  id: string | null;
  where: string;
  message: string;
}

const apple = () => isApple(typeof navigator === 'undefined' ? '' : navigator.platform || navigator.userAgent);

function useShortcut(keys: string, act: () => void): void {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const at = e.target instanceof HTMLElement ? e.target : null;
      if (at?.closest('input, textarea, select, [contenteditable="true"], [role="dialog"], [role="menu"], [role="listbox"], [role="combobox"]')) return;
      if (!matchesShortcut(e, keys, apple())) return;
      e.preventDefault();
      act();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [keys, act]);
}

const ERRORS_KEY = 'shift+e';
const SEARCH_KEY = 'shift+f';

export function ErrorsTool({ problems, onProblem }: { problems: readonly CanvasProblem[]; onProblem: (id: string) => void }) {
  const { t, format } = useApp();
  const [open, setOpen] = useState(false);
  const [flip] = useState(() => () => setOpen((on) => !on));
  useShortcut(ERRORS_KEY, flip);
  if (problems.length === 0) return null;
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <Tooltip label={t('automation.canvas.errorsHint')} shortcut={shortcutLabel(ERRORS_KEY, apple())}>
        <PopoverTrigger asChild>
          <Button size="sm" variant={open ? 'secondary' : 'ghost'} className="text-warning" aria-pressed={open} data-testid="problem-count">
            <Icon icon={CircleAlert} size="sm" />
            {t('automation.canvas.errors', { count: format.number(problems.length) })}
          </Button>
        </PopoverTrigger>
      </Tooltip>
      <PopoverContent align="end" className="max-h-96 w-96 overflow-y-auto p-1" data-testid="problem-list">
        {problems.map((p, i) => (
          <button
            key={`${p.id ?? ''}-${i}`}
            type="button"
            disabled={!p.id}
            onClick={() => {
              if (!p.id) return;
              setOpen(false);
              onProblem(p.id);
            }}
            className="flex w-full flex-col rounded-sm px-2 py-1.5 text-start hover:bg-hover disabled:hover:bg-transparent"
            data-testid="problem-item"
          >
            <span className="truncate text-body text-text">{p.where}</span>
            <span className="text-small text-text-muted">{p.message}</span>
          </button>
        ))}
      </PopoverContent>
    </Popover>
  );
}

export function SearchTool({ steps, onFind }: { steps: readonly { id: string; name: string }[]; onFind: (id: string) => void }) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [flip] = useState(() => () => setOpen((on) => !on));
  useShortcut(SEARCH_KEY, flip);
  const q = fold(query.trim());
  const found = steps.filter((s) => !q || fold(s.name).includes(q)).slice(0, 20);
  const go = (id: string) => {
    setOpen(false);
    setQuery('');
    onFind(id);
  };
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <Tooltip label={t('automation.canvas.searchHint')} shortcut={shortcutLabel(SEARCH_KEY, apple())}>
        <PopoverTrigger asChild>
          <Button size="sm" variant={open ? 'secondary' : 'ghost'} aria-pressed={open} data-testid="canvas-search">
            <Icon icon={Search} size="sm" />
            {t('automation.canvas.search')}
          </Button>
        </PopoverTrigger>
      </Tooltip>
      <PopoverContent align="end" className="w-80 p-2">
        <div className="flex flex-col gap-1">
          <Input
            type="search"
            autoFocus
            aria-label={t('automation.canvas.searchSteps')}
            placeholder={t('automation.canvas.searchSteps')}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              const first = found[0];
              if (e.key === 'Enter' && first) go(first.id);
            }}
            data-testid="canvas-search-input"
          />
          {found.length === 0 ? <p className="px-2 py-1.5 text-small text-text-muted">{t('automation.canvas.noStep')}</p> : null}
          <ul className="flex max-h-72 flex-col overflow-y-auto">
            {found.map((s) => (
              <li key={s.id}>
                <button type="button" onClick={() => go(s.id)} className="flex h-row w-full items-center rounded-sm px-2 text-start text-body text-text hover:bg-hover" data-testid="canvas-search-result">
                  <span className="truncate">{s.name}</span>
                </button>
              </li>
            ))}
          </ul>
        </div>
      </PopoverContent>
    </Popover>
  );
}
