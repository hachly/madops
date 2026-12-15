// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Icon, Notice } from '@mados/ui';
import { useParams, useSearch } from '@tanstack/react-router';
import { BadgeCheck, ImagePlus, Pencil, Trash2 } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import type { FormField } from '@mados/shared/form-fields';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { ToolCallError } from '../../api/tools.ts';
import { visitorForLink, type VisitorClient } from '../../api/visitor.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { StarPicker, Stars } from '../../reputation/parts.tsx';
import { QuestionsForm, type Answers, type Problem } from '../../shared/questions/questions-form.tsx';
import { fileToBase64 } from '../common.tsx';
import type { ReviewFormSearch } from '../search.ts';
import { VisitorPage } from './visitor-page.tsx';

type Form = ToolOutput<'payments.product-reviews.open'>;
type FormProduct = Form['products'][number];

const secretKey = (productId: string) => `madops.product-review.${productId}`;
function keptSecret(productId: string): string | null {
  try {
    return window.localStorage.getItem(secretKey(productId));
  } catch {
    return null;
  }
}
function keepSecret(productId: string, secret: string): void {
  try {
    window.localStorage.setItem(secretKey(productId), secret);
  } catch {
  }
}

export function PurchaseReviewScreen() {
  const { t } = useApp();
  const { token = '' } = useParams({ strict: false });
  const [client, setClient] = useState<VisitorClient | null>(null);
  const [form, setForm] = useState<Form | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    void visitorForLink((on) => on.call('payments.product-reviews.open', { link: token })).then((found) => {
      if (!live) return;
      if (found.error) setFailure(found.error.message);
      else {
        setClient(found.client);
        setForm(found.data);
        const first = found.data.products.find((p) => p.review === null) ?? found.data.products[0];
        if (found.data.products.length === 1 || (first && first.review === null)) setOpen(first?.id ?? null);
      }
    });
    return () => {
      live = false;
    };
  }, [token]);
  const reload = async () => {
    if (!client) return;
    setForm(await client.call('payments.product-reviews.open', { link: token }));
  };
  return (
    <VisitorPage title={t('public.productReview.title')} width="lg" testId="purchase-review">
      {failure ? <Notice tone="danger" title={t('public.productReview.unavailable')} description={failure} /> : null}
      {!form && !failure ? <p className="text-body text-text-muted">{t('public.productReview.loading')}</p> : null}
      {form ? (
        <>
          <p className="text-body text-text-muted">{t('public.productReview.intro')}</p>
          {form.products.length === 0 ? <Notice tone="info" title={t('public.productReview.nothing')} /> : null}
          <ul className="flex flex-col divide-y divide-border">
            {form.products.map((p) => (
              <li key={p.id} className="flex flex-col gap-3 py-4" data-testid={`review-product-${p.name}`}>
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="text-body-medium text-text">{p.name}</span>
                  {form.verified ? (
                    <Badge tone="success">
                      <Icon icon={BadgeCheck} size="xs" />
                      {t('public.productReview.verified')}
                    </Badge>
                  ) : null}
                </div>
                {p.review && open !== p.id ? <YourReview product={p} onChange={() => setOpen(p.id)} /> : null}
                {!p.review && open !== p.id ? (
                  <Button className="self-start" onClick={() => setOpen(p.id)} data-testid="review-start">
                    {t('public.productReview.write')}
                  </Button>
                ) : null}
                {open === p.id && client ? (
                  <ReviewForm
                    product={p}
                    asksWho={false}
                    send={(input) => client.call('payments.product-reviews.submit', { link: token, productId: p.id, ...input })}
                    onSent={() => {
                      setOpen(null);
                      void reload();
                    }}
                    onCancel={p.review ? () => setOpen(null) : null}
                  />
                ) : null}
              </li>
            ))}
          </ul>
        </>
      ) : null}
    </VisitorPage>
  );
}

export function ProductReviewScreen() {
  const { t } = useApp();
  const { productId = '' } = useParams({ strict: false });
  const search: ReviewFormSearch = useSearch({ strict: false });
  const [edit, setEdit] = useState<string | null>(() => search.edit ?? keptSecret(productId));
  const [client, setClient] = useState<VisitorClient | null>(null);
  const [form, setForm] = useState<Form | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [changing, setChanging] = useState(false);
  const [sent, setSent] = useState<{ status: string; secret: string | null } | null>(null);
  const firstEdit = useRef(edit);
  useEffect(() => {
    let live = true;
    const ask = (secret: string | null) => visitorForLink((on) => on.call('payments.product-reviews.open', { productId, ...(secret ? { edit: secret } : {}) }));
    void ask(firstEdit.current).then(async (found) => {
      const usable = found.error?.body.fields?.some((f) => f.path === 'edit') ? await ask(null) : found;
      if (!live) return;
      if (usable !== found) setEdit(null);
      if (usable.error) setFailure(usable.error.message);
      else {
        setClient(usable.client);
        setForm(usable.data);
      }
    });
    return () => {
      live = false;
    };
  }, [productId]);
  const product = form?.products[0];
  const editLink = sent?.secret ? `${window.location.origin}${window.location.pathname}?edit=${encodeURIComponent(sent.secret)}` : null;
  return (
    <VisitorPage title={product ? t('public.productReview.titleFor', { name: product.name }) : t('public.productReview.title')} width="lg" testId="product-review">
      {failure ? <Notice tone="danger" title={t('public.productReview.unavailable')} description={failure} /> : null}
      {!form && !failure ? <p className="text-body text-text-muted">{t('public.productReview.loading')}</p> : null}
      {form && product ? (
        sent ? (
          <div className="flex flex-col gap-3" data-testid="review-sent">
            <Notice tone="success" title={t('public.productReview.thanks')} description={t(`public.productReview.sent.${sent.status === 'published' ? 'published' : 'pending'}` as MessageKey)} />
            {editLink ? (
              <p className="text-small text-text-muted">
                {t('public.productReview.keepLink')}{' '}
                <a className="break-all text-text-accent underline" href={editLink} data-testid="review-edit-link">
                  {editLink}
                </a>
              </p>
            ) : null}
          </div>
        ) : !form.open && !product.review ? (
          <Notice tone="info" title={t('public.productReview.customersOnly')} description={t('public.productReview.customersOnlyHow')} data-testid="review-closed" />
        ) : product.review && !changing ? (
          <YourReview product={product} onChange={() => setChanging(true)} />
        ) : client ? (
          <ReviewForm
            product={product}
            asksWho={form.asksWho}
            send={(input) => client.call('payments.product-reviews.submit', { productId: product.id, ...(edit ? { edit } : {}), ...input })}
            onSent={(out) => {
              if (out.editSecret) keepSecret(product.id, out.editSecret);
              setSent({ status: out.status, secret: out.editSecret ?? edit });
            }}
            onCancel={product.review ? () => setChanging(false) : null}
          />
        ) : null
      ) : null}
    </VisitorPage>
  );
}

function YourReview({ product, onChange }: { product: FormProduct; onChange: () => void }) {
  const { t } = useApp();
  const r = product.review;
  if (!r) return null;
  return (
    <div className="flex flex-col gap-2 rounded-md border border-border bg-bg px-4 py-3" data-testid="your-review">
      <div className="flex flex-wrap items-center gap-2">
        <Stars rating={r.rating} />
        {r.title ? <span className="text-body-medium text-text">{r.title}</span> : null}
      </div>
      {r.body ? <p className="whitespace-pre-line text-body text-text">{r.body}</p> : null}
      <p className="text-small text-text-muted">{t(`public.productReview.status.${r.status}` as MessageKey)}</p>
      <Button size="sm" className="self-start" onClick={onChange} data-testid="review-change">
        <Icon icon={Pencil} size="sm" />
        {t('public.productReview.change')}
      </Button>
    </div>
  );
}

type Send = { rating: number; title?: string; body?: string; name?: string; email?: string; photo?: { contentBase64: string } | null; website?: string };
type Sent = ToolOutput<'payments.product-reviews.submit'>;

function ReviewForm({ product, asksWho, send, onSent, onCancel }: { product: FormProduct; asksWho: boolean; send: (input: Send) => Promise<Sent>; onSent: (out: Sent) => void; onCancel: (() => void) | null }) {
  const { t } = useApp();
  const was = product.review;
  const [rating, setRating] = useState(was?.rating ?? 0);
  const [answers, setAnswers] = useState<Answers>(() => ({ ...(was?.title ? { title: was.title } : {}), ...(was?.body ? { body: was.body } : {}), ...(was?.author ? { name: was.author } : {}) }));
  const [photo, setPhoto] = useState<{ base64: string; preview: string } | null>(null);
  const [dropPhoto, setDropPhoto] = useState(false);
  const [problems, setProblems] = useState<Problem[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const trap = useRef<HTMLInputElement>(null);
  const picker = useRef<HTMLInputElement>(null);
  const fields = useMemo<FormField[]>(
    () => [
      { key: 'title', label: t('public.productReview.headline'), type: 'text' },
      { key: 'body', label: t('public.productReview.body'), type: 'text', multiline: true },
      { key: 'name', label: asksWho ? t('public.productReview.name') : t('public.productReview.nameShown'), type: 'text', required: asksWho },
      ...(asksWho ? [{ key: 'email', label: t('public.productReview.email'), type: 'email' as const, required: true, description: t('public.productReview.emailPrivate') }] : []),
    ],
    [asksWho, t],
  );
  const choose = async (file: File | undefined) => {
    if (!file) return;
    if (file.size > 8 * 1024 * 1024) {
      setError(t('public.productReview.photoTooBig'));
      return;
    }
    setError(null);
    setPhoto({ base64: await fileToBase64(file), preview: URL.createObjectURL(file) });
    setDropPhoto(false);
  };
  const submit = async (given: Answers) => {
    if (rating < 1) {
      setError(t('public.productReview.pickStars'));
      return;
    }
    setBusy(true);
    setError(null);
    setProblems([]);
    const words = (key: string) => {
      const v = given[key];
      return typeof v === 'string' && v.trim() !== '' ? v.trim() : undefined;
    };
    const title = words('title');
    const body = words('body');
    const name = words('name');
    const email = words('email');
    try {
      const out = await send({
        rating,
        ...(title ? { title } : {}),
        ...(body ? { body } : {}),
        ...(name ? { name } : {}),
        ...(email ? { email } : {}),
        ...(photo ? { photo: { contentBase64: photo.base64 } } : dropPhoto ? { photo: null } : {}),
        ...(trap.current?.value ? { website: trap.current.value } : {}),
      });
      onSent(out);
    } catch (caught) {
      const failure = caught instanceof ToolCallError ? caught : null;
      const keys = fields.map((f) => f.key);
      setProblems((failure?.body.fields ?? []).filter((f) => keys.includes(f.path)).map((f) => ({ path: `fields.${f.path}`, message: f.message })));
      setError(failure ? failure.beyond(...keys) : (caught as Error).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="flex flex-col gap-4" data-testid="review-form">
      <div className="flex flex-col gap-1">
        <span className="text-body-medium text-text">{t('public.productReview.stars')}</span>
        <StarPicker value={rating} onChange={setRating} label={t('public.productReview.stars')} />
      </div>
      <div className="flex flex-col gap-2">
        <span className="text-body-medium text-text">{t('public.productReview.photo')}</span>
        {photo ? (
          <img src={photo.preview} alt={t('public.productReview.photoChosen')} className="max-h-40 w-auto max-w-full self-start rounded-md border border-border object-contain" />
        ) : was?.photo && !dropPhoto ? (
          <p className="text-small text-text-muted">{t('public.productReview.photoKept')}</p>
        ) : null}
        <div className="flex flex-wrap gap-2">
          <Button size="sm" type="button" onClick={() => picker.current?.click()} data-testid="review-photo-pick">
            <Icon icon={ImagePlus} size="sm" />
            {photo || was?.photo ? t('public.productReview.photoReplace') : t('public.productReview.photoAdd')}
          </Button>
          {photo || (was?.photo && !dropPhoto) ? (
            <Button
              size="sm"
              variant="ghost"
              type="button"
              onClick={() => {
                setPhoto(null);
                setDropPhoto(true);
              }}
            >
              <Icon icon={Trash2} size="sm" />
              {t('public.productReview.photoRemove')}
            </Button>
          ) : null}
        </div>
        <input ref={picker} type="file" accept="image/jpeg,image/png,image/webp" className="sr-only" aria-label={t('public.productReview.photoAdd')} onChange={(e) => void choose(e.target.files?.[0])} data-testid="review-photo-input" />
        <p className="text-small text-text-muted">{t('public.productReview.photoHint')}</p>
      </div>
      <div aria-hidden="true" className="sr-only">
        <input ref={trap} type="text" name="website" tabIndex={-1} autoComplete="off" />
      </div>
      <QuestionsForm fields={fields} value={answers} onChange={setAnswers} problems={problems} idPrefix={`review-${product.id}`} submit={{ label: was ? t('public.productReview.update') : t('public.productReview.send'), busy, onSubmit: (given) => void submit(given) }} />
      <p className="text-small text-text-muted">{t('public.productReview.moderated')}</p>
      {onCancel ? (
        <Button variant="ghost" className="self-start" onClick={onCancel}>
          {t('public.productReview.cancel')}
        </Button>
      ) : null}
      {error ? <Notice tone="danger" title={error} data-testid="review-error" /> : null}
    </div>
  );
}
