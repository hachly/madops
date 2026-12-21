// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, FieldRow, FileDrop, Input, Mono, Notice } from '@mados/ui';
import { useState } from 'react';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { fileToBase64, useAct } from '../../money/common.tsx';
import { PROJECT_READS } from '../common.tsx';
import type { Project } from '../types.ts';

const familyOf = (name: string) => name.replace(/\.[a-z0-9]+$/i, '').replace(/[^A-Za-z0-9 _-]+/g, ' ').replace(/[-_]+/g, ' ').trim().slice(0, 64);

export function FontsCard({ project }: { project: Project }) {
  const { t } = useApp();
  const act = useAct();
  const [file, setFile] = useState<File | null>(null);
  const [family, setFamily] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const upload = async () => {
    if (!file || !family.trim()) return;
    setBusy(true);
    const done = await act({
      tool: 'sites.fonts.upload',
      input: { projectId: project.id, family: family.trim(), fileName: file.name, contentType: file.type || 'application/octet-stream', contentBase64: await fileToBase64(file) },
      done: () => t('sites.fonts.uploaded', { family: family.trim() }),
      refresh: PROJECT_READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
    if (done) {
      setFile(null);
      setFamily('');
      setError(null);
    }
  };
  return (
    <Card title={t('sites.fonts.title')} data-testid="fonts-card">
      <div className="flex flex-col gap-3 p-3">
        {project.styles.fonts.length > 0 ? (
          <ul className="flex flex-col divide-y divide-border rounded-md border border-border" data-testid="font-list">
            {project.styles.fonts.map((f) => (
              <li key={f.family} className="flex flex-wrap items-center gap-x-3 gap-y-0.5 px-3 py-2" data-testid="font-row">
                <span className="min-w-0 flex-1 basis-40 truncate text-body-medium text-text">{f.family}</span>
                <Mono className="min-w-0 truncate text-mono-meta text-text-muted">{f.url}</Mono>
              </li>
            ))}
          </ul>
        ) : null}
        {error && !error.fieldMessage('family') ? <Notice tone="danger" title={t('sites.fonts.refused')} description={error.message} data-testid="font-error" /> : null}
        <FileDrop
          accept=".woff2,.woff,.ttf,.otf,font/woff2,font/woff,font/ttf,font/otf"
          onFiles={(files) => {
            const chosen = files[0] ?? null;
            setFile(chosen);
            if (chosen && !family.trim()) setFamily(familyOf(chosen.name));
          }}
          text={{ choose: t('sites.fonts.choose'), hint: t('sites.fonts.hint') }}
        >
          {file ? <Mono className="text-mono-meta text-text">{file.name}</Mono> : null}
        </FileDrop>
        <FieldRow label={t('sites.fonts.family')} htmlFor="font-family" error={error?.fieldMessage('family') ?? null}>
          <Input id="font-family" value={family} onChange={(e) => setFamily(e.target.value)} placeholder={t('sites.fonts.familyHint')} data-testid="font-family" />
        </FieldRow>
        <div className="flex justify-end">
          <Button variant="primary" disabled={!file || !family.trim() || busy} onClick={() => void upload()} data-testid="font-upload">
            {t('sites.fonts.upload')}
          </Button>
        </div>
      </div>
    </Card>
  );
}
