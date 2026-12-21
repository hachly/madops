// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Dialog, DialogContent, Icon, Input, Label, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { Check, Copy, Send } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApp } from '../../app-context.tsx';
import { Segmented } from './browse-panel.tsx';
import type { ReviewWidget } from './types.ts';

export function SaveDialog({ open, name, isDefault, saving, error, onCancel, onSave }: { open: boolean; name: string; isDefault: boolean; saving: boolean; error: string | null; onCancel: () => void; onSave: (name: string, isDefault: boolean) => void }) {
  const { t } = useApp();
  const [value, setValue] = useState(name);
  const [makeDefault, setMakeDefault] = useState(isDefault);
  useEffect(() => {
    if (!open) return;
    setValue(name);
    setMakeDefault(isDefault);
  }, [open, name, isDefault]);
  return (
    <Dialog open={open} onOpenChange={(o) => (o ? null : onCancel())}>
      <DialogContent title={t('reputation.widget.saveTitle')} closeLabel={t('shell.close')} data-testid="widget-save-dialog">
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            if (value.trim()) onSave(value.trim(), makeDefault);
          }}
        >
          <div className="flex flex-col gap-1">
            <Label htmlFor="widget-save-name">{t('reputation.widget.name')}</Label>
            <Input id="widget-save-name" maxLength={200} value={value} placeholder={t('reputation.widget.namePlaceholder')} onChange={(e) => setValue(e.target.value)} data-testid="widget-save-name" />
          </div>
          <label className="flex items-center gap-2 text-body text-text">
            <Checkbox checked={makeDefault} onCheckedChange={(c) => setMakeDefault(c === true)} data-testid="widget-save-default" />
            {t('reputation.widget.makeDefaultCheck')}
          </label>
          {error ? <Notice tone="danger" title={error} /> : null}
          <div className="flex justify-end gap-2">
            <Button type="button" onClick={onCancel}>
              {t('reputation.widget.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={!value.trim() || saving} data-testid="widget-save-confirm">
              {t('reputation.widget.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function EmbedDialog({ open, widgets, chosenId, onChoose, onClose, onPublish }: { open: boolean; widgets: readonly ReviewWidget[]; chosenId: string | null; onChoose: (id: string) => void; onClose: () => void; onPublish: (w: ReviewWidget) => void }) {
  const { t } = useApp();
  const [kind, setKind] = useState<'script' | 'frame'>('script');
  const [copied, setCopied] = useState(false);
  const chosen = widgets.find((w) => w.id === chosenId) ?? widgets[0] ?? null;
  const code = chosen === null ? '' : kind === 'script' ? chosen.scriptCode : chosen.frameCode;
  useEffect(() => setCopied(false), [code]);
  return (
    <Dialog open={open} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('reputation.widget.codeTitle')} closeLabel={t('shell.close')} data-testid="widget-embed-dialog">
        {chosen === null ? (
          <p className="text-body text-text-muted">{t('reputation.widget.codeNone')}</p>
        ) : (
          <div className="flex flex-col gap-3">
            <Segmented
              value={kind}
              onChange={setKind}
              label={t('reputation.widget.code')}
              testId="widget-code-kind"
              options={[
                { value: 'script', label: t('reputation.widget.code.script') },
                { value: 'frame', label: t('reputation.widget.code.frame') },
              ]}
            />
            <div className="flex flex-col gap-1">
              <Label htmlFor="widget-code">{t('reputation.widget.code')}</Label>
              <Textarea id="widget-code" readOnly rows={5} className="font-mono text-mono-small" value={code} data-testid="widget-code" />
            </div>
            {chosen.status === 'draft' ? (
              <Notice
                tone="warning"
                title={t('reputation.widget.codeDraft')}
                action={
                  <Button size="sm" onClick={() => onPublish(chosen)} data-testid="widget-code-publish">
                    <Icon icon={Send} size="sm" />
                    {t('reputation.widget.publish')}
                  </Button>
                }
              />
            ) : null}
            <div className="flex flex-wrap items-center justify-between gap-2">
              <Select value={chosen.id} onValueChange={onChoose}>
                <SelectTrigger className="w-60" aria-label={t('reputation.widget.codeWidget')} data-testid="widget-code-picker">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {widgets.map((w) => (
                    <SelectItem key={w.id} value={w.id}>
                      {w.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <Button
                variant="primary"
                onClick={() =>
                  void navigator.clipboard.writeText(code).then(
                    () => setCopied(true),
                    () => setCopied(false),
                  )
                }
                data-testid="widget-code-copy"
              >
                <Icon icon={copied ? Check : Copy} size="sm" />
                {copied ? t('reputation.widget.copied') : t('reputation.widget.copy')}
              </Button>
            </div>
          </div>
        )}
      </DialogContent>
    </Dialog>
  );
}
