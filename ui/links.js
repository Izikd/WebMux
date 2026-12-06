// Injected into every service page (main frame). A plain left click on a link to
// another site goes through window.open, so WebMux's popup policy can send it to
// the default browser. Same-site links, sign-in links, links the page handles
// itself and modified clicks are left alone.
(function () {
  if (window.__webmuxLinks) return;
  window.__webmuxLinks = true;

  const sameSite = (a, b) => a === b || a.endsWith('.' + b) || b.endsWith('.' + a);
  const signInHosts = new Set([
    'accounts.google.com', 'login.microsoftonline.com', 'login.live.com', 'login.microsoft.com',
    'appleid.apple.com', 'idmsa.apple.com', 'login.yahoo.com', 'id.atlassian.com',
  ]);
  function looksLikeSignIn(u) {
    const host = u.hostname.toLowerCase();
    if (signInHosts.has(host)) return true;
    const path = u.pathname.toLowerCase();
    if (['/oauth', '/oauth2', '/authorize', '/saml', '/sso'].some(p => path.includes(p))) return true;
    if (host === 'github.com' && path.startsWith('/login')) return true;
    const q = new Set([...u.searchParams.keys()].map(k => k.toLowerCase()));
    return q.has('client_id') && (q.has('redirect_uri') || q.has('response_type'));
  }

  window.addEventListener('click', function (e) {
    if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    const a = e.target && e.target.closest && e.target.closest('a[href]');
    if (!a || a.hasAttribute('download')) return;
    const target = (a.getAttribute('target') || '').toLowerCase();
    if (target && target !== '_self' && target !== '_top' && target !== '_parent') return; // already a new window
    let u;
    try { u = new URL(a.href, location.href); } catch { return; }
    if (u.protocol !== 'http:' && u.protocol !== 'https:') return;
    if (sameSite(u.hostname, location.hostname) || looksLikeSignIn(u)) return;
    e.preventDefault();
    window.open(u.href, '_blank');
  }, false);
})();
