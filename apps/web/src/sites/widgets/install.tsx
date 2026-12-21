// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, Icon, Textarea, cn } from '@mados/ui';
import { Copy } from 'lucide-react';
import { useState } from 'react';
import { useApp } from '../../app-context.tsx';
import { useToast } from '../../shell/toasts.tsx';
import type { Widget as Full } from './chat-parts.tsx';

type Widget = Pick<Full, 'installCode' | 'widgetKey' | 'design'>;

function partsOf(widget: Widget): { src: string; key: string } {
  const src = /src="([^"]+)"/.exec(widget.installCode)?.[1] ?? '';
  return { src, key: widget.widgetKey };
}

export function codeOf(widget: Widget, via: 'code' | 'gtm'): string {
  const holder = widget.design.placement === 'inline' ? `<div data-chat-widget="${widget.widgetKey}"></div>\n` : '';
  if (via === 'code') return `${holder}${widget.installCode}`;
  const { src, key } = partsOf(widget);
  return `${holder}<script>(function(d){var s=d.createElement('script');s.async=true;s.src='${src}';s.setAttribute('data-widget-key','${key}');d.body.appendChild(s);})(document);</script>`;
}

function CopyButton({ text, testId }: { text: string; testId: string }) {
  const { t } = useApp();
  const toast = useToast();
  return (
    <Button
      variant="primary"
      onClick={() =>
        void navigator.clipboard.writeText(text).then(
          () => toast({ message: t('sites.form.copied') }),
          () => toast({ message: t('sites.form.copyFailed'), tone: 'danger' }),
        )
      }
      data-testid={testId}
    >
      <Icon icon={Copy} size="sm" />
      {t('sites.chat.copy')}
    </Button>
  );
}

export function GetCodeDialog({ widget, open, onClose }: { widget: Widget; open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const [via, setVia] = useState<'code' | 'gtm'>('code');
  const code = codeOf(widget, via);
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('sites.chat.getCode')} description={t('sites.chat.code.description')} closeLabel={t('shell.close')} className="sm:max-w-153" data-testid="chat-get-code">
        <div role="radiogroup" aria-label={t('sites.chat.getCode')} className="flex w-fit rounded-full bg-accent p-0.5">
          {(['code', 'gtm'] as const).map((option) => (
            <button
              key={option}
              type="button"
              role="radio"
              aria-checked={via === option}
              onClick={() => setVia(option)}
              className={cn('rounded-full px-2 py-0.5 text-small-medium', via === option ? 'bg-surface text-accent' : 'text-primary-text')}
              data-testid={`chat-code-${option}`}
            >
              {t(`sites.chat.code.${option}`)}
            </button>
          ))}
        </div>
        {via === 'gtm' ? <p className="text-small text-text-secondary">{t('sites.chat.code.gtmSteps')}</p> : null}
        {widget.design.placement === 'inline' ? <p className="text-small text-text-secondary">{t('sites.chat.code.inline')}</p> : null}
        <Textarea readOnly rows={7} className="font-mono text-mono-small" value={code} aria-label={t('sites.chat.getCode')} data-testid="widget-install" />
        <div className="flex justify-end">
          <CopyButton text={code} testId="chat-code-copy" />
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function WordPressDialog({ widget, open, onClose }: { widget: Widget; open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const code = codeOf(widget, 'code');
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('sites.chat.wordpress.title')} closeLabel={t('shell.close')} className="sm:max-w-153" data-testid="chat-wordpress">
        <ol className="flex list-decimal flex-col gap-1.5 ps-5 text-body text-text">
          <li>{t('sites.chat.wordpress.step1')}</li>
          <li>{t('sites.chat.wordpress.step2')}</li>
          <li>{t('sites.chat.wordpress.step3')}</li>
        </ol>
        <Textarea readOnly rows={4} className="font-mono text-mono-small" value={code} aria-label={t('sites.chat.getCode')} data-testid="chat-wordpress-code" />
        <div className="flex justify-end">
          <CopyButton text={code} testId="chat-wordpress-copy" />
        </div>
      </DialogContent>
    </Dialog>
  );
}
