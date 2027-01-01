// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { flags } from './flags.ts';
import { languageName } from './translator.ts';

export function LanguageLabel({ locale }: { locale: string }) {
  const shapes = Object.hasOwn(flags, locale) ? flags[locale as keyof typeof flags] : null;
  return (
    <span className="flex items-center gap-2">
      <svg viewBox="0 0 24 16" className="h-4 w-6 shrink-0 rounded-sm border border-border" aria-hidden="true">
        {shapes ? (
          shapes.map(([fill, d], i) => <path key={i} fill={fill} d={d} />)
        ) : (
          <text x="12" y="11.5" textAnchor="middle" className="fill-text-muted font-semibold" fontSize="10">
            {locale.slice(0, 2).toUpperCase()}
          </text>
        )}
      </svg>
      {languageName(locale)}
    </span>
  );
}
