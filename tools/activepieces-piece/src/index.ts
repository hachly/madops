// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { createPiece } from '@activepieces/pieces-framework';
import { PieceCategory } from '@activepieces/shared';
import { actions } from './actions.ts';
import { madopsAuth } from './auth.ts';
import { triggers } from './triggers.ts';

const LOGO =
  'PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCA2NCA2NCI+PHJlY3Qgd2lkdGg9IjY0IiBoZWlnaHQ9IjY0IiByeD0iMTQiIGZpbGw9IiMxODE4MWIiLz48cGF0aCBkPSJNMTYgNDZWMjRoNnYzYzEuNi0yLjMgMy45LTMuNiA2LjgtMy42IDMgMCA1LjIgMS4zIDYuNCAzLjggMS43LTIuNSA0LjItMy44IDcuMy0zLjggNC43IDAgNy41IDMgNy41IDguMlY0NmgtNi4yVjMzYzAtMi44LTEuMi00LjItMy41LTQuMi0yLjYgMC00LjEgMS43LTQuMSA0LjdWNDZIMzVWMzNjMC0yLjgtMS4yLTQuMi0zLjUtNC4yLTIuNiAwLTQuMSAxLjctNC4xIDQuN1Y0NnoiIGZpbGw9IiNmZmYiLz48L3N2Zz4K';

export const madops = createPiece({
  displayName: 'madOps',
  description: 'Contacts, Opportunities, messages, notes, Tasks and appointments in madOps, the CRM for agencies and the businesses they serve',
  logoUrl: `data:image/svg+xml;base64,${LOGO}`,
  authors: ['hachly'],
  categories: [PieceCategory.SALES_AND_CRM],
  auth: madopsAuth,
  minimumSupportedRelease: '0.82.0',
  actions,
  triggers,
});
