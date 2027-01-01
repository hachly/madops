-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

alter table wallet.price_book add column source text not null default 'book' check (source in ('book', 'import'));
alter table wallet.price_book add column detail jsonb;
alter table wallet.price_book add constraint price_book_import_not_below_cost check (source <> 'import' or (price >= cost and detail is not null));

create table wallet.price_withdrawal (
  version    int not null,
  item       text not null,
  provider   text not null,
  valid_from timestamptz not null,
  why        text not null check (btrim(why) <> ''),
  primary key (version, item)
);

create table wallet.price_fresh (
  item         text primary key,
  provider     text not null,
  confirmed_at timestamptz not null,
  fresh_until  timestamptz not null check (fresh_until > confirmed_at)
);

create table wallet.price_import (
  id          uuid primary key,
  provider    text not null,
  started_at  timestamptz not null,
  finished_at timestamptz not null,
  outcome     text not null check (outcome in ('published', 'confirmed', 'refused', 'failed')),
  version     int,
  published   int not null default 0 check (published >= 0),
  withdrawn   int not null default 0 check (withdrawn >= 0),
  confirmed   int not null default 0 check (confirmed >= 0),
  unpriced    jsonb not null default '[]',
  why         text
);
create index price_import_recent on wallet.price_import (provider, started_at desc);

alter table wallet.price_withdrawal enable row level security;
alter table wallet.price_withdrawal force row level security;
create policy migrator_all on wallet.price_withdrawal to mados_migrator using (true) with check (true);
alter table wallet.price_fresh enable row level security;
alter table wallet.price_fresh force row level security;
create policy migrator_all on wallet.price_fresh to mados_migrator using (true) with check (true);
alter table wallet.price_import enable row level security;
alter table wallet.price_import force row level security;
create policy migrator_all on wallet.price_import to mados_migrator using (true) with check (true);
