// Optional page debug logging (Settings > Troubleshooting), ported from the Swift
// app's PageDebug. Forwards console output, uncaught errors, Worker/WebSocket
// activity and a once-a-minute heartbeat to the unified log (category PageDebug):
//
//   log show --last 2h --style compact \
//     --predicate 'subsystem == "com.webmux.app" AND category == "PageDebug"'
//
// Telegram Web syncs in a Worker, so "worker_msgs=0" for a long time while the page
// is visible means its sync has stopped. __SERVICE__ is replaced with the service name.
(function () {
  if (window.__webmuxDebug) return;
  window.__webmuxDebug = true;
  const SERVICE = __SERVICE__;
  const post = (kind, msg) => {
    try {
      window.webkit.messageHandlers.webmuxDebug.postMessage(
        { service: SERVICE, kind: kind, msg: String(msg).slice(0, 600) });
    } catch (_) {}
  };

  // Console output, rate-limited to 60 lines a minute per page.
  let budget = 60, dropped = 0;
  // WebKit's Error.stack doesn't include the message, so log both.
  const errText = e => e ? (e.name || 'Error') + ': ' + (e.message || '') + (e.stack ? ' | ' + e.stack.split('\n').slice(0, 3).join(' < ') : '') : String(e);
  const fmt = args => args.map(x => {
    if (x instanceof Error) return errText(x);
    if (x && typeof x === 'object') { try { return JSON.stringify(x).slice(0, 300); } catch (_) { return String(x); } }
    return String(x);
  }).join(' ');
  for (const level of ['error', 'warn', 'info', 'log']) {
    const original = console[level];
    console[level] = function (...args) {
      if (budget > 0) { budget--; post('console.' + level, fmt(args)); } else { dropped++; }
      return original.apply(this, args);
    };
  }

  addEventListener('error', e => post('error', (e.message || 'error') + ' @ ' + (e.filename || '?') + ':' + (e.lineno || 0)));
  addEventListener('unhandledrejection', e => {
    const r = e.reason;
    post('unhandledrejection', r instanceof Error ? errText(r) : String(r));
  });

  const stats = { wsOpen: 0, wsMsgs: 0, lastWs: 0, workerMsgs: 0, lastWorker: 0 };

  // Web Workers: count messages back to the page (Telegram syncs in a Worker).
  const NativeWorker = window.Worker;
  if (NativeWorker) {
    window.Worker = class extends NativeWorker {
      constructor(url, options) {
        super(url, options);
        const name = String(url).split('/').pop().split('?')[0] || 'worker';
        post('worker', 'started ' + name);
        this.addEventListener('message', () => { stats.workerMsgs++; stats.lastWorker = Date.now(); });
        this.addEventListener('error', e => post('worker.error', name + ': ' + (e.message || 'error')));
        this.addEventListener('messageerror', () => post('worker.error', name + ': messageerror'));
      }
    };
  }

  // WebSockets opened by the page itself.
  const NativeWebSocket = window.WebSocket;
  if (NativeWebSocket) {
    window.WebSocket = class extends NativeWebSocket {
      constructor(url, protocols) {
        super(url, protocols);
        let host = '?';
        try { host = new URL(url, location.href).host; } catch (_) {}
        this.addEventListener('open', () => { stats.wsOpen++; post('ws', 'open ' + host); });
        this.addEventListener('close', e => {
          stats.wsOpen = Math.max(0, stats.wsOpen - 1);
          post('ws', 'close ' + host + ' code=' + e.code + ' clean=' + e.wasClean + (e.reason ? ' reason=' + e.reason : ''));
        });
        this.addEventListener('error', () => post('ws.error', 'error ' + host + ' readyState=' + this.readyState));
        this.addEventListener('message', () => { stats.wsMsgs++; stats.lastWs = Date.now(); });
      }
    };
  }

  const ago = t => t ? Math.round((Date.now() - t) / 1000) + 's' : 'never';
  setInterval(() => {
    post('heartbeat',
      'visible=' + document.visibilityState + ' online=' + navigator.onLine +
      ' worker_msgs=' + stats.workerMsgs + ' last_worker=' + ago(stats.lastWorker) +
      ' ws_open=' + stats.wsOpen + ' ws_msgs=' + stats.wsMsgs + ' last_ws=' + ago(stats.lastWs) +
      (dropped ? ' console_dropped=' + dropped : '') + ' title="' + document.title + '"');
    stats.workerMsgs = 0; stats.wsMsgs = 0; budget = 60; dropped = 0;
  }, 60000);

  document.addEventListener('visibilitychange', () => post('page', 'visibility ' + document.visibilityState));
  addEventListener('online', () => post('page', 'online'));
  addEventListener('offline', () => post('page', 'offline'));
  post('page', 'loaded ' + location.origin + location.pathname);
})();
