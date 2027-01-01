// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Icon, Notice } from '@mados/ui';
import { Minus, Plus, Sparkles } from 'lucide-react';
import { useState } from 'react';
import { useApi } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { addMicros } from '../../i18n/format.ts';
import { errorOf } from '../common.tsx';
import { MEDIA_READS, type MediaFolder } from './types.ts';
import { AiBox } from '../../shared/ai-box.tsx';
import { useAiPrice } from '../../shared/ai-price.ts';

const EXAMPLES = ['money.media.ai.example1', 'money.media.ai.example2', 'money.media.ai.example3', 'money.media.ai.example4'] as const;
const MOST = 4;

export function AiImageDialog({ open, folder, onClose }: { open: boolean; folder: MediaFolder | null; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const [prompt, setPrompt] = useState('');
  const [count, setCount] = useState(1);
  const [example, setExample] = useState(0);
  const [making, setMaking] = useState<number | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);

  const make = async () => {
    setError(null);
    const costs: { amountMicros: number; currency: string }[] = [];
    let made = 0;
    try {
      for (let n = 1; n <= count; n++) {
        setMaking(n);
        const { data } = await api.change('ai.media.generate', { prompt: prompt.trim(), ...(folder ? { folderId: folder.id } : {}) });
        made++;
        if (data.cost) costs.push(data.cost);
      }
    } catch (caught) {
      setError(errorOf(caught));
    }
    setMaking(null);
    if (made === 0) return;
    api.cache.invalidate(...MEDIA_READS);
    const currency = costs[0]?.currency;
    const total = currency && costs.every((c) => c.currency === currency) ? format.micros(costs.reduce((sum, c) => addMicros(sum, c.amountMicros), 0), currency) : null;
    toast({ message: total ? t('money.media.ai.made', { count: made, cost: total }) : t('money.media.ai.madeNoCost', { count: made }) });
    if (made === count) {
      setPrompt('');
      onClose();
    }
  };

  const busy = making !== null;
  const price = useAiPrice(open ? 'picture' : null)(count);
  return (
    <Dialog open={open} onOpenChange={(next) => (next || busy ? null : onClose())}>
      <DialogContent title={t('money.media.ai.title')} description={price === null ? t('money.media.ai.paid') : t('money.media.ai.price', { count, price })} closeLabel={t('shell.close')} data-testid="media-ai-dialog">
        <form
          className="flex flex-col gap-6"
          onSubmit={(e) => {
            e.preventDefault();
            if (prompt.trim() && !busy) void make();
          }}
        >
          <div className="flex flex-col gap-2">
            <FieldRow label={t('money.media.ai.prompt')} htmlFor="media-ai-prompt">
              <AiBox id="media-ai-prompt" value={prompt} onValueChange={setPrompt} disabled={busy} inputTestId="media-ai-prompt" testId="media-ai" />
            </FieldRow>
            <Button
              className="w-full"
              disabled={busy}
              onClick={() => {
                setPrompt(t(EXAMPLES[example % EXAMPLES.length] ?? EXAMPLES[0]));
                setExample(example + 1);
              }}
            >
              {t('money.media.ai.example')}
              <Icon icon={Plus} size="sm" />
            </Button>
          </div>
          <div className="flex flex-col gap-2">
            <span className="text-body-medium text-text" id="media-ai-count-label">
              {t('money.media.ai.count')}
            </span>
            <div className="flex items-center gap-1" role="group" aria-labelledby="media-ai-count-label">
              <Button size="icon" aria-label={t('money.media.ai.fewer')} disabled={busy || count <= 1} onClick={() => setCount(count - 1)}>
                <Icon icon={Minus} size="sm" />
              </Button>
              <output className="w-10 text-center font-mono text-mono text-text" aria-live="polite">
                {format.number(count)}
              </output>
              <Button size="icon" aria-label={t('money.media.ai.more')} disabled={busy || count >= MOST} onClick={() => setCount(count + 1)}>
                <Icon icon={Plus} size="sm" />
              </Button>
            </div>
          </div>
          {error ? <Notice tone="danger" title={t('money.media.ai.refused')} description={error.message} /> : null}
          <div className="flex items-center justify-end gap-2 border-t border-border pt-4">
            <Button size="lg" disabled={busy || (!prompt && count === 1)} onClick={() => (setPrompt(''), setCount(1), setError(null))}>
              {t('money.media.ai.clear')}
            </Button>
            <Button size="lg" variant="primary" type="submit" disabled={busy || !prompt.trim()} data-testid="media-ai-make">
              <Icon icon={Sparkles} size="sm" />
              {making !== null ? t('money.media.ai.making', { n: making, count }) : t('money.media.ai.make', { count })}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
