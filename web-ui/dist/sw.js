const CACHE = 'audiobridge-shell-v3';
// Hashed JS/CSS assets cannot be listed here; '/' plus static files only.
const SHELL = ['/', '/manifest.webmanifest', '/icon.svg'];

self.addEventListener('install', (event) => {
  event.waitUntil(caches.open(CACHE).then((cache) => cache.addAll(SHELL)).then(() => self.skipWaiting()));
});
self.addEventListener('activate', (event) => {
  event.waitUntil(
    caches.keys()
      .then((keys) => Promise.all(keys.filter((key) => key !== CACHE).map((key) => caches.delete(key))))
      .then(() => self.clients.claim())
  );
});
self.addEventListener('fetch', (event) => {
  if (event.request.method !== 'GET') return;
  const url = new URL(event.request.url);
  // Never intercept media: iOS Safari buffers an intercepted streaming
  // response instead of feeding it to the <audio> element, so the endless
  // WAV stream (and any ranged media request) must go straight to network.
  if (url.pathname === '/stream.wav' || event.request.headers.has('range')) return;
  event.respondWith(fetch(event.request).catch(async () => (await caches.match(event.request)) || Response.error()));
});
