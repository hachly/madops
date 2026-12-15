// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

(function () {
  var KEY = 'madops.boot-retries';
  addEventListener(
    'error',
    function (event) {
      var el = event.target;
      if (!el || el.tagName !== 'SCRIPT' || !/\/assets\//.test(el.src || '') || window.__madosStarted) return;
      var tries = 0;
      var at = 0;
      try {
        var kept = JSON.parse(sessionStorage.getItem(KEY) || '{}');
        tries = kept.n || 0;
        at = kept.at || 0;
      } catch (_) {
        if (window.__madosBootRetried) return;
        window.__madosBootRetried = true;
      }
      if (Date.now() - at > 60000) tries = 0;
      if (tries >= 3) return;
      try {
        sessionStorage.setItem(KEY, JSON.stringify({ n: tries + 1, at: Date.now() }));
      } catch (_) {}
      setTimeout(function () {
        location.reload();
      }, 1500 * (tries + 1));
    },
    true,
  );
})();
