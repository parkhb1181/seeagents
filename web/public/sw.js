// SeeAgents service worker (phone app on a secure origin, i.e. through the relay).
// Pushes carry no content: the desktop only says "look", the app fetches the rest
// itself over the encrypted channel.
self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', (event) => event.waitUntil(self.clients.claim()));

self.addEventListener('push', (event) => {
  event.waitUntil(
    self.registration.showNotification('SeeAgents', {
      body: 'An agent needs you or finished.',
      icon: '/icons/icon-192.png',
      badge: '/icons/icon-192.png',
      tag: 'seeagents',
      renotify: true,
    }),
  );
});

self.addEventListener('notificationclick', (event) => {
  event.notification.close();
  event.waitUntil(
    self.clients.matchAll({ type: 'window', includeUncontrolled: true }).then((list) => {
      const open = list.find((c) => 'focus' in c);
      return open ? open.focus() : self.clients.openWindow('/');
    }),
  );
});
