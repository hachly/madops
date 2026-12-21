// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Notice, Skeleton } from '@mados/ui';
import type * as PdfJs from 'pdfjs-dist';
import workerUrl from 'pdfjs-dist/build/pdf.worker.min.mjs?url';
import { useEffect, useRef, useState } from 'react';
import { useApp } from '../app-context.tsx';
import { recoverImport } from '../shell/stale-build.tsx';

let pdfjs: Promise<typeof PdfJs> | null = null;
function loadPdfjs(): Promise<typeof PdfJs> {
  pdfjs ??= import('pdfjs-dist').then((lib) => {
    lib.GlobalWorkerOptions.workerSrc = workerUrl;
    return lib;
  });
  return pdfjs;
}

export function PdfView({ base64, label }: { base64: string; label: string }) {
  const { t } = useApp();
  const holder = useRef<HTMLDivElement>(null);
  const [state, setState] = useState<'loading' | 'ready' | 'error'>('loading');
  useEffect(() => {
    let stopped = false;
    const binary = atob(base64);
    const data = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) data[i] = binary.charCodeAt(i);
    let task: PdfJs.PDFDocumentLoadingTask | null = null;
    setState('loading');
    void (async () => {
      try {
        const { getDocument } = await loadPdfjs();
        if (stopped) return;
        task = getDocument({ data });
        const doc = await task.promise;
        const target = holder.current;
        if (!target || stopped) return;
        target.replaceChildren();
        for (let n = 1; n <= doc.numPages; n++) {
          const page = await doc.getPage(n);
          if (stopped) return;
          const viewport = page.getViewport({ scale: 1.5 });
          const canvas = document.createElement('canvas');
          canvas.width = Math.floor(viewport.width);
          canvas.height = Math.floor(viewport.height);
          canvas.className = 'h-auto w-full rounded-sm border border-border bg-surface';
          canvas.setAttribute('role', 'img');
          canvas.setAttribute('aria-label', t('money.pdf.page', { n, of: doc.numPages, name: label }));
          target.append(canvas);
          await page.render({ canvas, viewport }).promise;
          if (stopped) return;
        }
        setState('ready');
      } catch (error) {
        if (stopped) return;
        recoverImport(error);
        setState('error');
      }
    })();
    return () => {
      stopped = true;
      void task?.destroy();
    };
  }, [base64, label, t]);
  return (
    <div className="flex flex-col gap-3" data-testid="pdf-view" data-state={state}>
      {state === 'loading' ? <Skeleton className="h-96 w-full" /> : null}
      {state === 'error' ? <Notice tone="danger" title={t('money.pdf.error')} /> : null}
      <div ref={holder} className="flex flex-col gap-3" />
    </div>
  );
}
