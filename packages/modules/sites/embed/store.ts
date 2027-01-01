// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { apiOf, cameFrom, canSay, ownScript, referralOf, say, sayCount, speak, spokenAs, spokenIn, store, stored, visitorCaller } from './api.ts';

interface Price {
  text: string;
  micros: number;
  currency: string;
  repeats: boolean;
}
interface Item {
  priceId: string;
  variantId?: string;
  quantity: number;
  name?: string;
  detail?: string;
  image?: string | null;
  price?: Price;
}
interface Cart {
  items: Item[];
  checkout: { id: string; url: string } | null;
}
interface Product {
  id: string;
  name: string;
  image: string | null;
  prices: Record<string, Price>;
  variants: { id: string; options: Record<string, string>; inStock: boolean; stock: string; image: string | null; prices: Record<string, Price> }[];
}

const EMPTY: Cart = { items: [], checkout: null };

function el<K extends keyof HTMLElementTagNameMap>(tag: K, className = '', text = ''): HTMLElementTagNameMap[K] {
  const made = document.createElement(tag);
  if (className) made.className = className;
  if (text) made.textContent = text;
  return made;
}

const same = (a: Item, b: { priceId: string; variantId?: string | null }) => a.priceId === b.priceId && (a.variantId ?? null) === (b.variantId ?? null);

async function start(): Promise<void> {
  const script = ownScript('data-site-key');
  const told = document.currentScript?.dataset;
  if (script === null) return;
  const { key, base } = script;
  const CART = `ps-cart:${key}`;
  const speakAsStore = () => speak({ language: told?.['language'] ?? '', words: JSON.parse(told?.['words'] ?? '{}') });
  speakAsStore();
  const reached = apiOf(base, key).then((api) => {
    speakAsStore();
    return api === null ? null : visitorCaller(api, `ps-cart-session:${key}`);
  });
  let held = EMPTY;
  const kept = (): Cart => {
    try {
      return (JSON.parse(stored(CART) ?? 'null') as Cart | null) ?? held;
    } catch {
      return held;
    }
  };

  const panel = el('dialog', 'ps-cart');
  Object.assign(panel, spokenAs());
  panel.setAttribute('aria-label', say('Cart'));
  document.body.append(panel);
  let openers = Array.from(document.querySelectorAll<HTMLButtonElement>('.ps-cart-open'));
  if (openers.length === 0) {
    openers = [el('button', 'ps-button ps-cart-float')];
    document.body.append(...openers);
  }
  const problem = el('p');
  problem.setAttribute('role', 'alert');

  const draw = () => {
    const { items } = kept();
    const count = items.reduce((sum, item) => sum + item.quantity, 0);
    for (const opener of openers) {
      const badge = opener.querySelector<HTMLElement>('.ps-cart-count');
      if (badge) {
        badge.hidden = count === 0;
        badge.textContent = String(count);
        opener.setAttribute('aria-label', sayCount(count, '{count} item in your cart', '{count} items in your cart'));
      } else {
        opener.hidden = count === 0 && problem.textContent === '';
        opener.textContent = say('Cart ({count})', { count });
      }
    }
    const inside = el('div', 'ps-cart-in');
    const head = el('div', 'ps-cart-head');
    const close = el('button', '', '×');
    close.type = 'button';
    close.setAttribute('aria-label', say('Close'));
    close.addEventListener('click', () => panel.close());
    head.append(el('h2', '', say('Your cart')), close);
    inside.append(head);
    if (count === 0) {
      const none = el('div', 'ps-cart-none');
      none.append(problem, el('p', '', say('Your cart is empty.')));
      inside.append(none);
      panel.replaceChildren(inside);
      return;
    }
    const list = el('ul');
    for (const item of items) {
      const set = (quantity: number) => keep({ items: kept().items.flatMap((i) => (!same(i, item) ? [i] : quantity > 0 ? [{ ...i, quantity }] : [])), checkout: null });
      const button = (words: string, label: string, quantity: number) => {
        const made = el('button', '', words);
        made.type = 'button';
        made.setAttribute('aria-label', label);
        made.addEventListener('click', () => set(quantity));
        return made;
      };
      const name = item.name ?? say('Item');
      const line = el('li');
      const picture = item.image ? el('img') : el('i');
      if (picture instanceof HTMLImageElement) {
        picture.src = item.image ?? '';
        picture.alt = '';
      }
      const what = el('div', 'ps-cart-what');
      what.append(el('strong', '', name));
      if (item.detail) what.append(el('small', '', item.detail));
      const many = el('div', 'ps-cart-many');
      many.append(button('−', say('One less {name}', { name }), item.quantity - 1), el('output', '', String(item.quantity)), button('+', say('One more {name}', { name }), item.quantity + 1), button(say('Remove'), say('Remove {name}', { name }), 0));
      what.append(many);
      line.append(picture, what, el('span', '', item.price?.text ?? ''));
      list.append(line);
    }
    const foot = el('div', 'ps-cart-foot');
    const prices = items.map((item) => item.price);
    const currency = prices[0]?.currency;
    if (currency !== undefined && prices.every((price) => price !== undefined && !price.repeats && price.currency === currency)) {
      const sum = el('p', 'ps-cart-sum');
      const total = items.reduce((all, item) => all + (item.price?.micros ?? 0) * item.quantity, 0) / 1e6;
      sum.append(el('span', '', say('Subtotal')), el('span', '', new Intl.NumberFormat(spokenIn() || 'en', { style: 'currency', currency }).format(total)));
      foot.append(sum);
    }
    const pay = el('button', 'ps-button', say('Checkout'));
    pay.type = 'button';
    pay.addEventListener('click', () => void checkOut(pay));
    foot.append(el('small', '', say('Shipping and taxes are worked out at checkout')), problem, pay);
    inside.append(list, foot);
    panel.replaceChildren(inside);
  };
  const keep = (cart: Cart) => {
    held = cart;
    store(CART, JSON.stringify(cart));
    problem.textContent = '';
    draw();
  };
  for (const opener of openers) opener.addEventListener('click', () => (draw(), panel.showModal()));
  panel.addEventListener('click', (event) => {
    if (event.target === panel) panel.close();
  });

  const go = (payUrl: string) => {
    const to = new URL(payUrl);
    to.searchParams.set('shop', '1');
    const referral = referralOf(key);
    if (referral !== null) to.searchParams.set('ref', referral.ref);
    location.assign(to);
  };
  const checkOut = async (pay: HTMLButtonElement) => {
    const { items, checkout } = kept();
    if (checkout !== null) return go(checkout.url);
    pay.disabled = true;
    const call = await reached;
    if (call === null) {
      pay.disabled = false;
      problem.textContent = say(self.origin === 'null' ? 'Checkout opens once the store is published.' : 'Checkout did not open. Try again in a moment.');
      return;
    }
    const made = await call<{ checkoutId: string; payUrl: string }>('sites.store.checkouts.create', { siteKey: key, items: items.map(({ priceId, variantId, quantity }) => ({ priceId, ...(variantId === undefined ? {} : { variantId }), quantity })), cameFrom: cameFrom(key) });
    pay.disabled = false;
    if (made.ok) {
      keep({ items, checkout: { id: made.data.checkoutId, url: made.data.payUrl } });
      go(made.data.payUrl);
      return;
    }
    if (made.code !== 'not_found') {
      problem.textContent = made.message;
      return;
    }
    const gone = items.filter((_, i) => made.fields?.includes(`items.${i}`));
    keep(gone.length === 0 ? EMPTY : { items: kept().items.filter((item) => !gone.some((one) => same(one, item))), checkout: null });
    const named = 'Changed or no longer sold, so taken out of your cart: {names}. Add again what you still want.';
    const names = gone.map((item) => [item.name ?? say('Item'), item.detail].filter(Boolean).join(' ')).join(', ');
    problem.textContent = gone.length > 0 && canSay(named) ? say(named, { names }) : say('Something in your cart is no longer sold. Add what you want again.');
  };
  draw();

  const seen = async (event: 'product-view' | 'cart-add', productId: string) => {
    const visitorToken = stored(`ps-consent:${key}`) ?? stored(`ps-track:${key}`);
    if (visitorToken !== null) await (await reached)?.('sites.visits.record', { url: location.href.slice(0, 2000), siteKey: key, event, productId, visitorToken }, { keepalive: true });
  };

  const track = document.querySelector<HTMLElement>('.ps-photo');
  const thumbs = Array.from(document.querySelectorAll<HTMLButtonElement>('.ps-thumbs button'));
  if (track) {
    thumbs.forEach((thumb, i) => thumb.addEventListener('click', () => track.scrollTo({ left: (getComputedStyle(track).direction === 'rtl' ? -i : i) * track.clientWidth, behavior: 'smooth' })));
    track.addEventListener('scroll', () => {
      const at = Math.round(Math.abs(track.scrollLeft) / track.clientWidth);
      thumbs.forEach((thumb, i) => (i === at ? thumb.setAttribute('aria-current', 'true') : thumb.removeAttribute('aria-current')));
    });
  }

  const buy = document.querySelector<HTMLElement>('.ps-buy');
  const note = buy?.querySelector<HTMLElement>('.ps-buy-note');
  const button = buy?.querySelector<HTMLButtonElement>('.ps-button');
  if (buy && note && button) {
    const product = JSON.parse(buy.dataset['product'] ?? '{}') as Product;
    const choices = Array.from(buy.querySelectorAll<HTMLElement>('[data-option]')).map((group) => ({ name: group.dataset['option'] ?? '', inputs: Array.from(group.querySelectorAll('input')) }));
    const chosen = (inputs: HTMLInputElement[]) => inputs.find((input) => input.checked)?.value;
    const fits = (options: Record<string, string>, except = '') => choices.every((c) => c.name === except || chosen(c.inputs) === undefined || options[c.name] === chosen(c.inputs));
    const missing = () => choices.find((c) => chosen(c.inputs) === undefined);
    const picked = () => (missing() ? undefined : product.variants.find((v) => fits(v.options)));
    const priceId = () => buy.querySelector<HTMLInputElement>('[data-prices] input:checked')?.value ?? Object.keys(product.prices)[0] ?? '';
    const priceLine = document.querySelector<HTMLElement>('.ps-about > .ps-price');
    const stockLine = document.querySelector<HTMLElement>('.ps-stock');
    const first = { price: priceLine?.textContent ?? '', stock: stockLine?.textContent ?? '' };
    const way = buy.querySelector('input[name="ps-price"]');
    if (way instanceof HTMLInputElement) way.checked = true;
    const show = () => {
      const variant = picked();
      const out = missing() === undefined && product.variants.length > 0 && variant?.inStock !== true;
      for (const { name, inputs } of choices) {
        for (const input of inputs) input.parentElement?.classList.toggle('ps-gone', product.variants.length > 0 && !product.variants.some((v) => v.inStock && v.options[name] === input.value && fits(v.options, name)));
      }
      const price = variant?.prices[priceId()] ?? (product.variants.length === 0 || buy.querySelector('[data-prices]') ? product.prices[priceId()] : undefined);
      if (priceLine) priceLine.textContent = price?.text ?? first.price;
      if (stockLine) stockLine.textContent = out ? say('Sold out') : (variant?.stock ?? first.stock);
      button.disabled = out;
      button.textContent = say(out ? 'Sold out' : 'Add to cart');
      note.textContent = '';
    };
    for (const thumb of thumbs) thumb.addEventListener('click', () => track?.classList.remove('ps-none'));
    const photos = Array.from(track?.children ?? [], (photo) => photo.getAttribute('src'));
    const plain = product.image ?? photos.find((src) => !product.variants.some((v) => v.image === src)) ?? null;
    const picture = () => {
      const own = new Set(product.variants.filter((v) => fits(v.options)).map((v) => v.image ?? plain));
      track?.classList.toggle('ps-none', own.size === 1 && own.has(null));
      if (own.size === 1) thumbs.find((thumb) => own.has(thumb.firstElementChild?.getAttribute('src') ?? null))?.click();
    };
    buy.addEventListener('change', () => {
      show();
      picture();
    });
    picture();
    show();
    button.addEventListener('click', () => {
      const need = missing();
      if (need) {
        note.textContent = say('Choose: {option}.', { option: need.name });
        need.inputs[0]?.focus();
        return;
      }
      const variant = picked();
      const id = priceId();
      const price = variant?.prices[id] ?? product.prices[id];
      const item: Item = {
        priceId: id,
        ...(variant ? { variantId: variant.id } : {}),
        quantity: Math.max(1, Math.floor(Number(buy.querySelector<HTMLInputElement>('.ps-count-in')?.value) || 1)),
        name: product.name,
        detail: Object.values(variant?.options ?? {}).join(' / '),
        image: variant?.image ?? product.image,
        ...(price ? { price } : {}),
      };
      const { items } = kept();
      keep({ items: items.some((i) => same(i, item)) ? items.map((i) => (same(i, item) ? { ...item, quantity: i.quantity + item.quantity } : i)) : [...items, item], checkout: null });
      panel.showModal();
      void seen('cart-add', product.id);
    });
    void seen('product-view', product.id);
  }

  const { checkout } = kept();
  if (checkout !== null) {
    const now = await (await reached)?.<{ open: boolean; items: { priceId: string; variantId: string | null; quantity: number; name: string; image: string | null; price: Price }[]; soldOut: string[] }>('sites.store.checkouts.get', { siteKey: key, checkoutId: checkout.id, language: spokenIn() || 'en' }, { read: true });
    const { items, checkout: still } = kept();
    if (now === undefined || still?.id !== checkout.id) return;
    if (now.ok && now.data.open) {
      keep({ items: now.data.items.map(({ priceId, variantId, quantity, ...told }) => ({ ...told, ...items.find((i) => same(i, { priceId, variantId })), image: told.image, price: told.price, priceId, ...(variantId === null ? {} : { variantId }), quantity })), checkout });
      problem.textContent = now.data.soldOut.map((name) => `${name}: ${say('Sold out')}`).join(', ');
      draw();
    } else if (now.ok || now.code === 'not_found') keep(EMPTY);
  }
}

void start();
