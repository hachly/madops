// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { ChoiceCards, Dialog, DialogContent, type ChoiceCardOption } from '@mados/ui';
import { Link, useNavigate, useParams } from '@tanstack/react-router';
import { Camera, Layers, Mail, MessagesSquare, Phone, type LucideIcon } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import { CreateFooter } from '../../shared/create-dialog.tsx';
import { CHAT_READS, typeKey, type ChatType } from './chat-parts.tsx';

interface Card {
  type: ChatType;
  needs: 'whatsapp' | 'facebook' | 'instagram' | null;
  icon: LucideIcon;
}

const CARDS: readonly Card[] = [
  { type: 'all-in-one', needs: null, icon: Layers },
  { type: 'sms-email', needs: null, icon: Mail },
  { type: 'live', needs: null, icon: MessagesSquare },
  { type: 'facebook', needs: 'facebook', icon: MessagesSquare },
  { type: 'instagram', needs: 'instagram', icon: Camera },
  { type: 'whatsapp', needs: 'whatsapp', icon: Phone },
];

export function TypeChooser({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const { subAccountId = '' } = useParams({ strict: false });
  const accounts = useToolQuery('channel-accounts.list', open ? {} : null);
  const [type, setType] = useState<ChatType | null>(null);
  const [making, setMaking] = useState(false);
  const connected = (channel: 'whatsapp' | 'facebook' | 'instagram') => (accounts.data?.channelAccounts ?? []).some((a) => a.channel === channel && a.status === 'healthy');
  const close = () => {
    setType(null);
    onClose();
  };

  const make = async () => {
    if (type === null) return;
    setMaking(true);
    const made = await act({ tool: 'sites.chat-widgets.create', input: { type }, done: (w) => t('sites.widgets.made', { name: w.name }), refresh: CHAT_READS });
    setMaking(false);
    if (made) {
      close();
      void navigate({ to: '/s/$subAccountId/sites/chat-widgets/$widgetId', params: { subAccountId, widgetId: made.id } });
    }
  };

  const options: ChoiceCardOption[] = CARDS.map((card) => {
    const missing = card.needs !== null && accounts.data !== undefined && !connected(card.needs);
    const off = missing || (card.needs !== null && accounts.data === undefined);
    return {
      value: card.type,
      icon: card.icon,
      title: t(typeKey(card.type)),
      ...(card.type === 'all-in-one' ? { description: t('sites.chat.chooser.all-in-one') } : card.type === 'sms-email' ? { description: t('sites.chat.chooser.sms-email') } : {}),
      disabled: off,
      ...(missing && card.needs !== null
        ? {
            aside: (
              <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'channels' }} className="text-text-accent hover:underline" data-testid={`chat-type-${card.type}-connect`}>
                {t(`sites.chat.chooser.connect.${card.needs}` as MessageKey)}
              </Link>
            ),
          }
        : {}),
    };
  });

  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : close())}>
      <DialogContent title={t('sites.chat.chooser.title')} closeLabel={t('shell.close')} className="sm:max-w-200" data-testid="chat-type-chooser">
        <div className="flex flex-col gap-4">
          <ChoiceCards label={t('sites.chat.chooser.title')} options={options} value={type} onValueChange={(v) => setType(v as ChatType)} itemTestId={(v) => `chat-type-${v}`} className="lg:grid-cols-2" />
          <CreateFooter onCancel={close} action={t('sites.create.submit')} disabled={type === null} busy={making} onAction={() => void make()} testId="chat-type-create" />
        </div>
      </DialogContent>
    </Dialog>
  );
}
