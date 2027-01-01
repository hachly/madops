// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { splitDetails } from '@mados/shared';
import { useId, useState } from 'react';
import { useApp } from '../app-context.tsx';

export const plainOf = (message: string): string => splitDetails(message).plain;

export function ProviderText({ message }: { message: string }) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  const id = useId();
  const { plain, details } = splitDetails(message);
  if (details === null) return <span>{message}</span>;
  return (
    <span className="flex flex-col items-start gap-1">
      <span>{plain}</span>
      <button type="button" className="text-caption text-text-muted underline underline-offset-2 hover:text-text" aria-expanded={open} aria-controls={id} onClick={() => setOpen(!open)} data-testid="provider-details-toggle">
        {t(open ? 'shared.providerDetails.hide' : 'shared.providerDetails.show')}
      </button>
      <span id={id} hidden={!open} className="text-caption text-text-muted wrap-anywhere" data-testid="provider-details">
        {details}
      </span>
    </span>
  );
}
