# syntax=docker/dockerfile:1.7
# Copyright (c) 2026 Hachly Limited and contributors
# SPDX-License-Identifier: AGPL-3.0-only

ARG NODE_IMAGE=node:24.12.0-trixie-slim@sha256:35876cf614d84f076fcd51792d2ebe8ef21663d785d52ef09c2e459b0b199efa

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
RUN --mount=type=cache,id=mados-pnpm,target=/pnpm/store pnpm install --frozen-lockfile
COPY --from=app-source /app /app
RUN pnpm --filter @mados/web build

FROM app-source AS runtime-source
RUN rm -rf tests

FROM base AS runtime
RUN apt-get update && apt-get install --yes --no-install-recommends ffmpeg ca-certificates && rm -rf /var/lib/apt/lists/*
RUN mkdir -p /var/lib/madops/media && chown node:node /var/lib/madops/media
COPY --from=manifests /app /app
RUN --mount=type=cache,id=mados-pnpm,target=/pnpm/store pnpm install --prod --frozen-lockfile --filter '@mados/api...' --filter '@mados/voice-worker...'
COPY --from=runtime-source /app /app
COPY --link --from=web /app/apps/web/dist /app/apps/web/dist
COPY --link --from=source /app/apps/voice-worker /app/apps/voice-worker
USER node
RUN for entry in apps/api/src/main.ts apps/voice-worker/src/main.ts apps/voice-worker/src/setup-sip.ts; do \
      if [ ! -f "$entry" ] || [ ! -r "$entry" ] || [ -w "$entry" ]; then \
        echo "Expected a readable, read-only runtime entry point: $entry" >&2; exit 1; \
      fi; \
    done
ARG MADOS_VERSION=dev
ENV NODE_ENV=production MADOS_WEB_ROOT=/app/apps/web/dist MADOS_VERSION=${MADOS_VERSION} PORT=8080
EXPOSE 8080
ENTRYPOINT ["node", "apps/api/src/main.ts"]
CMD ["all"]
