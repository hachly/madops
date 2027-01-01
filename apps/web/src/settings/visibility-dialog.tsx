// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Dialog, DialogContent } from '@mados/ui';
import { useEffect, useState } from 'react';
import { useApp } from '../app-context.tsx';
import { usePeople } from '../shared/people.tsx';

interface Limited {
  id: string;
  name: string;
  visibleTo: string[] | null;
}

export function VisibilityDialog<T extends Limited>({ of, description, save, onClose }: { of: T | null; description: string; save: (of: T, userIds: string[] | null) => Promise<{ ok: boolean }>; onClose: () => void }) {
  const { t } = useApp();
  const { people, namesRead, byId } = usePeople();
  const [everyone, setEveryone] = useState(true);
  const [chosen, setChosen] = useState<Set<string>>(new Set());

  useEffect(() => {
    if (!of) return;
    setEveryone(!of.visibleTo);
    setChosen(new Set(of.visibleTo ?? []));
  }, [of?.id]);

  const submit = async () => {
    const still = [...chosen].filter((id) => !namesRead || byId(id)?.status === 'active');
    if (of && (await save(of, everyone ? null : still)).ok) onClose();
  };

  return (
    <Dialog open={of !== null} onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent title={t('settings.pipelines.visibilityTitle', { name: of?.name ?? '' })} description={description} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-2">
          <label htmlFor="visibility-everyone" className="flex items-center gap-2 text-body text-text">
            <Checkbox id="visibility-everyone" checked={everyone} onCheckedChange={(v) => setEveryone(v === true)} />
            {t('settings.pipelines.everyone')}
          </label>
          {everyone ? null : (
            <ul className="flex max-h-64 flex-col overflow-y-auto rounded-md border border-border p-1">
              {people
                .filter((p) => p.status === 'active')
                .map((person) => (
                  <li key={person.id}>
                    <label htmlFor={`see-${person.id}`} className="flex h-row items-center gap-2 rounded-sm px-2 text-body text-text hover:bg-hover">
                      <Checkbox
                        id={`see-${person.id}`}
                        checked={chosen.has(person.id)}
                        onCheckedChange={(v) =>
                          setChosen((set) => {
                            const next = new Set(set);
                            if (v === true) next.add(person.id);
                            else next.delete(person.id);
                            return next;
                          })
                        }
                      />
                      {person.name}
                    </label>
                  </li>
                ))}
            </ul>
          )}
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" onClick={() => void submit()}>
              {t('crm.save')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
