const cacheName = "casterm-public-v1";
const publicAssets = ["static/css/common.css", "static/css/components.css", "static/css/public.css", "static/js/app.js", "manifest.webmanifest"]
  .map(path => new URL(path, self.registration.scope).pathname);

self.addEventListener("install", event => {
  event.waitUntil(caches.open(cacheName).then(cache => cache.addAll(publicAssets)));
});

self.addEventListener("activate", event => {
  event.waitUntil(caches.keys().then(keys => Promise.all(
    keys.filter(key => key !== cacheName).map(key => caches.delete(key))
  )));
});

self.addEventListener("fetch", event => {
  const request = event.request;
  const url = new URL(request.url);
  if (request.method !== "GET" || url.origin !== self.location.origin || !publicAssets.includes(url.pathname)) {
    return;
  }
  event.respondWith(caches.match(request).then(response => response || fetch(request)));
});
