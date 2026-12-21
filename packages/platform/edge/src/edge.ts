// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { RelayRefusal, RelayUncertain, defineSeam, type RelayConnector } from '@mados/relay';

export interface EdgeHostname {
  host: string;
  certificate: 'pending' | 'issued';
}

export interface EdgeProvider {
  bind(host: string): Promise<EdgeHostname>;
  unbind(host: string): Promise<void>;
  suspend(host: string, suspended: boolean): Promise<void>;
  target?(): string | null;
  proof?(host: string): { type: 'TXT'; host: string; value: string } | null;
}

export class EdgeFailure extends Error {}

export const NO_EDGE: EdgeProvider = {
  bind: () => Promise.reject(new EdgeFailure('No edge is set up for custom domains on this installation: set up Cloudflare for SaaS first.')),
  unbind: () => Promise.resolve(),
  suspend: () => Promise.resolve(),
};

export const EDGE_SEAM = defineSeam<Pick<EdgeProvider, 'bind' | 'unbind' | 'suspend'>>('edge.hostnames', ['bind', 'unbind', 'suspend']);

export const relayProof = (host: string, installId: string): { type: 'TXT'; host: string; value: string } => ({ type: 'TXT', host: `_mados-relay.${host}`, value: `install=${installId}` });

export function relayEdge(connector: RelayConnector, standing: () => { installId: string; target: string } | null): EdgeProvider {
  const asked = connector.seam(EDGE_SEAM);
  const said = (action: 'bind' | 'unbind' | 'suspend' | 'resume') => (error: unknown): never => {
    if (error instanceof RelayRefusal) throw new EdgeFailure(`The relay did not ${action} it: ${error.message}`);
    if (error instanceof RelayUncertain) throw new EdgeFailure('The relay did not answer, so whether it is bound is not known yet: verify again in a moment.');
    throw error;
  };
  return {
    bind: (host) => asked.bind(host).catch(said('bind')),
    unbind: (host) => asked.unbind(host).catch(said('unbind')),
    suspend: (host, suspended) => asked.suspend(host, suspended).catch(said(suspended ? 'suspend' : 'resume')),
    target: () => standing()?.target ?? null,
    proof(host) {
      const now = standing();
      return now === null ? null : relayProof(host, now.installId);
    },
  };
}
