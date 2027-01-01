// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Notice, Skeleton } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { useEffect, type ReactNode } from 'react';
import { WORK_APPS } from '../../../account/work-apps.ts';
import { useApp } from '../../../app-context.tsx';
import { Named } from './fields.tsx';

interface Connection {
  id: string;
  workspace: string;
  workspaceName: string | null;
}

export const byName = (names: readonly string[]) => names.map((name) => ({ id: name, name }));

export function WorkAppPlace<C extends Connection>({ app, connections, value, onChange, readOnly, children }: { app: 'asana' | 'basecamp'; connections: readonly C[] | undefined; value: string; onChange: (id: string) => void; readOnly: boolean; children: (connection: C) => ReactNode }) {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const only = connections?.length === 1 && (value === '' || value === connections[0]?.id) ? connections[0] : undefined;
  const fill = !readOnly && value === '' ? only?.id : undefined;
  useEffect(() => {
    if (fill !== undefined) onChange(fill);
  }, [fill]);
  if (!connections) return <Skeleton className="h-24 w-full" />;
  const connection = only ?? connections.find((c) => c.id === value);
  if (connections.length === 0) {
    return (
      <Notice
        tone="warning"
        title={t(`${app}.empty`)}
        data-testid={`${app}-step-not-connected`}
        action={
          subAccountId ? (
            <Button asChild size="sm">
              <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: app }}>
                {t(`${app}.connect`)}
              </Link>
            </Button>
          ) : undefined
        }
      />
    );
  }
  return (
    <>
      {only ? null : <Named label={WORK_APPS[app].name} value={value} items={connections.map((c) => ({ id: c.id, name: c.workspaceName ?? c.workspace }))} readOnly={readOnly} onChange={(id) => onChange(id ?? '')} />}
      {connection ? children(connection) : null}
    </>
  );
}
