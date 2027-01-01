# syntax=docker/dockerfile:1.7
# Copyright (c) 2026 Hachly Limited and contributors
# SPDX-License-Identifier: AGPL-3.0-only

ARG RUST_IMAGE=rust:1.100.1-slim-trixie@sha256:391b75c3f92c9be38199a8c5b93a4e05394f1b33e288aac99f327706f918a578
ARG SERVER_IMAGE=debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
ARG NODE_IMAGE=node:24.22.1-trixie-slim@sha256:89c5244bc22a9bc3287d89ebc7e49b9cb5bb84cd40e6175ac3421d5a9f68b95a

FROM ${RUST_IMAGE} AS cargo-manifests
WORKDIR /src
COPY crates crates
COPY apps/server apps/server
RUN find crates apps/server -type f ! -name Cargo.toml -delete && \
    find crates -name Cargo.toml -execdir touch src/lib.rs \; && \
    echo 'fn main() {}' > apps/server/src/main.rs

FROM ${RUST_IMAGE} AS server-words
COPY apps/web/src/locales /locales
RUN find /locales -type f ! -name server.json ! -name ready.json ! -name money.json ! -name marketing.json ! -name automation.json ! -name crm.json ! -name sites.json ! -path '*/en/account.json' -delete

FROM ${RUST_IMAGE} AS cargo-base
WORKDIR /src
ARG CARGO_BUILD_JOBS=4
ENV CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS}
COPY Cargo.toml Cargo.lock ./
COPY --from=cargo-manifests /src .
COPY packages/shared/native packages/shared/native

FROM cargo-base AS server-build
RUN cargo build --locked --profile server -p madops-server
COPY crates crates
COPY apps/server apps/server
COPY packages/shared/src/contact-fields.json packages/shared/src/country-names.json packages/shared/src/country-words.json packages/shared/src/sip-carriers.json packages/shared/src/
COPY packages/modules/billing/plans.json packages/modules/billing/
COPY features features
COPY tools/feature-lists/terms.json tools/feature-lists/
COPY --from=server-words /locales apps/web/src/locales
COPY infra/docker/madops-render.rs infra/docker/server-binaries.sh infra/docker/
RUN find crates apps/server -name '*.rs' -exec touch {} + && sh infra/docker/server-binaries.sh / && rm -rf target

FROM cargo-base AS native
RUN --mount=type=cache,id=madops-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=madops-cargo-target,target=/src/target,sharing=locked \
    cargo clean --locked --release -p madops-native && \
    cargo build --locked --release && cp target/release/libmadops_native.so /madops.node

FROM ${NODE_IMAGE} AS base
ENV PNPM_HOME=/pnpm CI=true COREPACK_ENABLE_DOWNLOAD_PROMPT=0
RUN corepack enable
WORKDIR /app

FROM base AS source
COPY . .
RUN sh infra/docker/context-check.sh && chmod -R u=rwX,go=rX .

FROM source AS manifests
RUN find . -type f ! -name package.json ! -name pnpm-lock.yaml ! -name pnpm-workspace.yaml ! -path './patches/*' -delete \
  && find . -type d -empty -delete

FROM source AS app-source
RUN rm -rf apps/voice-worker

FROM base AS web
COPY --from=manifests /app /app
RUN --mount=type=cache,id=mados-pnpm,target=/pnpm/store \
    --mount=type=cache,id=mados-pnpm-cache,target=/root/.cache/pnpm \
    pnpm install --frozen-lockfile
COPY --from=app-source /app /app
COPY --from=native /madops.node /app/packages/shared/native/dist/madops.node
RUN MADOS_NATIVE=required pnpm --filter @mados/web build --sourcemap false

FROM base AS runtime-base
RUN apt-get update && apt-get install --yes --no-install-recommends ffmpeg ca-certificates && rm -rf /var/lib/apt/lists/*
RUN mkdir -p /var/lib/madops/media && chown node:node /var/lib/madops/media

FROM base AS server-deps
COPY --from=manifests /app /app
RUN --mount=type=cache,id=mados-pnpm,target=/pnpm/store \
    --mount=type=cache,id=mados-pnpm-cache,target=/root/.cache/pnpm \
    pnpm install --prod --frozen-lockfile --filter '@mados/sites...' --filter '@mados/code-runtime...' --filter '@mados/pages...'
RUN find node_modules/.pnpm -type f \( -name '*.map' -o -name '*.d.ts' \) -delete

FROM web AS language
RUN node packages/modules/ai/pack-language.ts

FROM source AS server-source
RUN mkdir /runtime && find packages -type d -name migrations -exec cp -a --parents {} /runtime/ \; && \
    cp -a --parents tsconfig.base.json packages/modules/sites packages/platform packages/shared packages/ui /runtime/ && \
    if [ -f infra/pricing/price-list.json ]; then cp -a --parents infra/pricing/price-list.json /runtime/; fi

FROM web AS checked-web
RUN --mount=type=bind,from=server-build,source=/madops-server,target=/usr/local/bin/madops-server \
    MADOS_RUST_SERVER_BIN=/usr/local/bin/madops-server node tests/src/cli/web-reads.ts --check

FROM base AS voice-deps
COPY --from=manifests /app /app
RUN --mount=type=cache,id=mados-pnpm,target=/pnpm/store \
    --mount=type=cache,id=mados-pnpm-cache,target=/root/.cache/pnpm \
    pnpm install --prod --frozen-lockfile --filter '@mados/voice-worker...'

FROM runtime-base AS madops-voice
COPY --link --from=voice-deps /app /app
COPY --link --from=source /app/packages/shared /app/packages/shared
COPY --link --from=source /app/apps/voice-worker /app/apps/voice-worker
USER node
ARG MADOS_VERSION=dev
ENV NODE_ENV=production MADOS_VERSION=${MADOS_VERSION} PORT=8080
RUN test ! -w apps/voice-worker/src/main.ts && node apps/voice-worker/src/main.ts --help
EXPOSE 8080
ENTRYPOINT ["node", "apps/voice-worker/src/main.ts"]
CMD ["start"]

FROM base AS verifier-deps
COPY --from=manifests /app /app
RUN --mount=type=cache,id=mados-pnpm,target=/pnpm/store \
    --mount=type=cache,id=mados-pnpm-cache,target=/root/.cache/pnpm \
    pnpm install --filter '@mados/e2e' --ignore-scripts --frozen-lockfile && \
    cp -a node_modules/.pnpm/playwright-core@*/node_modules/playwright-core /playwright-core

FROM ${NODE_IMAGE} AS madops-verifier
WORKDIR /app
COPY --from=verifier-deps /playwright-core /app/playwright-core
ENV PLAYWRIGHT_BROWSERS_PATH=/app/browsers MADOPS_SITES_PLAYWRIGHT=/app/playwright-core
RUN node playwright-core/cli.js install --with-deps --only-shell chromium && \
    rm -rf /var/lib/apt/lists/* && chmod -R a+rX /app/browsers
COPY crates/sites/src/tools/work/verify.cjs /app/verify.cjs
USER node
RUN echo '{"html":"<h1>madOps</h1>","pages":[{"id":"home","path":"/"}],"id":"home"}' | node verify.cjs >/dev/null
ARG MADOS_VERSION=dev
ENV NODE_ENV=production MADOS_VERSION=${MADOS_VERSION} PORT=8080
EXPOSE 8080
ENTRYPOINT ["node", "verify.cjs", "--serve"]

FROM ${SERVER_IMAGE} AS madops-server
WORKDIR /app
RUN apt-get update && apt-get install --yes --no-install-recommends tini ffmpeg ca-certificates curl && rm -rf /var/lib/apt/lists/* && \
    useradd --uid 1000 --create-home madops && mkdir -p /var/lib/madops/media && chown madops:madops /var/lib/madops/media
COPY --link --from=server-deps /app /app
COPY --link --from=server-source /runtime /app
COPY --link --from=language /app/packages/modules/ai/dist/language.bin /app/packages/modules/ai/dist/
COPY --link --from=checked-web /app/apps/web/dist /app/apps/web/dist
USER madops
ENV NODE_ENV=production MADOS_WEB_ROOT=/app/apps/web/dist PORT=8080
RUN --mount=type=bind,from=server-build,source=/madops-render,target=/usr/local/bin/madops-render \
    ! command -v node && ! command -v chromium && test -s apps/web/dist/index.html && \
    test -s packages/platform/pages/node_modules/pdfmake/fonts/Roboto/Roboto-Regular.ttf && \
    test -s packages/platform/pages/node_modules/pdfmake/../pdfkit/js/data/Helvetica.afm && \
    test -s packages/modules/ai/dist/language.bin && timeout 60 madops-render
COPY --link --from=server-build /madops-server /usr/local/bin/madops-server
ARG MADOS_VERSION=dev
ENV MADOS_VERSION=${MADOS_VERSION}
EXPOSE 8080
ENTRYPOINT ["/usr/bin/tini", "--", "madops-server"]
CMD ["all"]
