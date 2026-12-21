// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { Check, MessageCircle, X } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { visitorForLink, type VisitorClient } from '../api/visitor.ts';
import { useApp } from '../app-context.tsx';
import { atPoint, indexPage, inertPage, type Canvas, type Selection } from './editor/canvas-frame.ts';
import './editor/canvas.css';

export function PageReview() {
  const { token } = useParams({ strict: false });
  return <Review key={token} token={token ?? ''}/>;
}

function Review({token}: { token: string }) {
  const { t } = useApp();
  const client = useRef<VisitorClient | null>(null);
  const [canvas, load] = useState<Canvas & { name: string }>();
  const [closed, close] = useState(false);
  const [busy, wait] = useState(false);
  const [sent, thank] = useState(false);
  const [selected, pick] = useState<Selection>();
  const [input, type] = useState('');
  const frame = useRef<HTMLIFrameElement>(null);
  const embedNote = t('sites.canvas.embed');
  const html = useMemo(() => canvas && inertPage(canvas.html, embedNote),[canvas, embedNote]);
  useEffect(() => {
    let gone = false;
    void visitorForLink(c => c.callNamed<{canvas: Canvas & {name: string}}>('sites.reviews.open',{token})).then(result => {
      if (gone) return;
      if (result.error) { close(true); return; }
      client.current = result.client;
      load(result.data.canvas);
    }, () => { if (!gone) close(true); });
    return () => { gone = true; };
  }, [token]);
  useEffect(() => {
    const element = selected?.element;
    element?.setAttribute('data-canvas-selected','');
    return () => element?.removeAttribute('data-canvas-selected');
  }, [selected]);
  const ready = () => {
    const doc = frame.current?.contentDocument;
    if (!doc || !canvas) return;
    const parts = indexPage(doc, canvas);
    let hovered: HTMLElement | undefined;
    doc.addEventListener('mouseover', e => {
      hovered?.removeAttribute('data-canvas-hover');
      hovered = atPoint(parts,e.target)?.element;
      hovered?.setAttribute('data-canvas-hover','');
    });
    doc.addEventListener('click', e => {
      e.preventDefault();
      pick(atPoint(parts,e.target));
      thank(false);
    }, true);
  };
  const send = async () => {
    if (!client.current || busy || !selected || !input.trim()) return;
    wait(true);
    try {
      await client.current.callNamed('sites.reviews.comment',{token,target:selected.part.id,body:input});
      pick(undefined); type(''); thank(true);
    } catch { close(true); } finally { wait(false); }
  };
  if (closed) return <p className="p-6 text-center">{t('sites.review.closed')}</p>;
  if (!canvas) return <p className="p-6 text-center">{t('sites.canvas.loading')}</p>;
  return <main className="site-canvas">
    <header><strong>{canvas.name}</strong><i/><small>{t('sites.versions.number',{version:canvas.revision})}</small></header>
    <div className="site-stage"><iframe ref={frame} sandbox="allow-same-origin" title={canvas.name} srcDoc={html} onLoad={ready}/></div>
    {selected ? <section className="site-pop" role="dialog" aria-label={t('sites.canvas.comment')}>
      <nav><strong>{t('sites.canvas.comment')}</strong><button onClick={() => pick(undefined)} aria-label={t('sites.canvas.close')}><X size={15}/></button></nav>
      <form onSubmit={e => { e.preventDefault(); void send(); }}>
        <textarea autoFocus rows={3} maxLength={2000} placeholder={t('sites.canvas.pin')} value={input} onChange={e => type(e.target.value)}/>
        <Button type="submit" variant="primary" disabled={busy || !input.trim()}>{t('sites.canvas.send')}</Button>
      </form>
    </section> : <footer className="site-dock">{sent ? <Check size={16}/> : <MessageCircle size={16}/>}<p>{t(sent ? 'sites.review.sent' : 'sites.review.pick')}</p></footer>}
  </main>;
}
