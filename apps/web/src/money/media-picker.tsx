// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Dialog, DialogContent } from '@mados/ui';
import { lazy, Suspense } from 'react';
import { useApp } from '../app-context.tsx';
import type { MediaPickerProps } from '../shared/media.ts';

const MediaBrowser = lazy(async () => ({ default: (await import('./media/library.tsx')).MediaBrowser }));

export function MediaPicker({ open, onOpenChange, onPick, accept, multiple = false }: MediaPickerProps) {
  const { t } = useApp();
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent title={t('money.media.pickTitle')} closeLabel={t('shell.close')} className="sm:max-w-5xl" data-testid="media-picker">
        {open ? (
          <Suspense fallback={null}>
            <MediaBrowser
              {...(accept ? { accept } : {})}
              multiple={multiple}
              onPick={(files) => {
                onPick(files);
                onOpenChange(false);
              }}
            />
          </Suspense>
        ) : null}
      </DialogContent>
    </Dialog>
  );
}
