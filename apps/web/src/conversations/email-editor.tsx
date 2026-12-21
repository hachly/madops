// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Suspense, type ComponentProps } from 'react';
import { preloadable } from '../routes/intent.ts';

export type { EmailEditorHandle } from './rich-email.tsx';

export const addresses = (line: string | null): string[] =>
  (line ?? '').split(/[,;\n]+/).flatMap((part) => {
    const named = /<([^<>]+)>/.exec(part);
    return named?.[1] ? [named[1].trim()] : part.split(/\s+/);
  }).filter(Boolean);

const { View: Body, prepare: prepareEmail } = preloadable(async () => (await import('./rich-email.tsx')).EmailEditor);

export { prepareEmail };
export const prepareEmailCore = () => import('@tiptap/react').then(({ EditorContent }) => EditorContent);

export function EmailEditor(props: ComponentProps<typeof Body>) {
  return (
    <Suspense fallback={<div className="min-h-16" aria-busy />}>
      <Body {...props} />
    </Suspense>
  );
}
