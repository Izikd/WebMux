// Injected into every frame of service pages, ported from the Swift app.
// Downloads of blob: URLs (<a href="blob:…"> clicks and window.open("blob:…")) are
// read in the page and handed to WebMux, which asks where to save them.
(function () {
  if (window.__webmuxBlobs) return;
  window.__webmuxBlobs = true;

  function send(url, filename) {
    fetch(url).then(r => r.blob()).then(blob => {
      const reader = new FileReader();
      reader.onloadend = () => {
        const base64 = String(reader.result).split(',')[1] || '';
        window.webkit.messageHandlers.blobDownload.postMessage({
          filename: filename || 'download', base64: base64, mime: blob.type || '',
        });
      };
      reader.readAsDataURL(blob);
    }).catch(err => console.error('WebMux blob download failed:', err));
  }

  document.addEventListener('click', function (e) {
    const a = e.target && e.target.closest && e.target.closest('a[href^="blob:"]');
    if (!a) return;
    e.preventDefault();
    e.stopPropagation();
    send(a.href, a.download);
  }, true);

  const open = window.open;
  window.open = function (url) {
    if (typeof url === 'string' && url.startsWith('blob:')) {
      send(url, 'download');
      return null;
    }
    return open.apply(this, arguments);
  };
})();
