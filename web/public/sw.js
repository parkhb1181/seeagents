// SeeAgents service worker (phone app on a secure origin, i.e. through the relay).
// A push carries the desktop's envelope sealed with this phone's device key: the relay and
// the push service only ever see ciphertext. It is opened here with the key the app keeps
// in IndexedDB; anything that cannot be opened falls back to a generic notice.
importScripts('/vendor/nacl-fast.min.js');

self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', (event) => event.waitUntil(self.clients.claim()));

const TEXT = {
  en: { needs: 'needs you', approval: 'asks for permission', failed: 'failed', done: 'finished', generic: 'An agent needs you or finished.', more: '+{n} more' },
  ko: { needs: '응답 필요', approval: '허락을 기다림', failed: '실패', done: '완료', generic: '에이전트가 기다리거나 일을 마쳤습니다.', more: '외 {n}건' },
  ja: { needs: '応答待ち', approval: '許可待ち', failed: '失敗', done: '完了', generic: 'エージェントが待っているか、作業を終えました。', more: 'ほか{n}件' },
  zh: { needs: '需要你', approval: '等待许可', failed: '失败', done: '完成', generic: '有智能体在等你，或已完成工作。', more: '另有 {n} 条' },
};
const lang = (() => {
  const l = (self.navigator.language || 'en').toLowerCase();
  return l.startsWith('ko') ? 'ko' : l.startsWith('ja') ? 'ja' : l.startsWith('zh') ? 'zh' : 'en';
})();

function unb64(s) {
  const b = atob(s.replace(/-/g, '+').replace(/_/g, '/') + '==='.slice((s.length + 3) % 4));
  return Uint8Array.from(b, (c) => c.charCodeAt(0));
}

function deviceKey() {
  return new Promise((resolve) => {
    const req = indexedDB.open('seeagents', 1);
    req.onupgradeneeded = () => req.result.createObjectStore('kv');
    req.onerror = () => resolve(null);
    req.onsuccess = () => {
      const get = req.result.transaction('kv').objectStore('kv').get('device_key');
      get.onsuccess = () => resolve(get.result || null);
      get.onerror = () => resolve(null);
    };
  });
}

async function contents(event) {
  try {
    const env = event.data && event.data.json();
    const key = await deviceKey();
    if (!env || !env.n || !env.c || !key) return null;
    const plain = self.nacl.secretbox.open(unb64(env.c), unb64(env.n), unb64(key));
    if (!plain) return null;
    const msg = JSON.parse(new TextDecoder().decode(plain));
    // A push replayed later than 15 minutes is not shown as news.
    if (typeof msg.ts !== 'number' || Math.abs(Date.now() - msg.ts) > 15 * 60 * 1000) return null;
    return Array.isArray(msg.notices) && msg.notices.length ? msg.notices : null;
  } catch {
    return null;
  }
}

self.addEventListener('push', (event) => {
  event.waitUntil(
    contents(event).then((notices) => {
      const t = TEXT[lang];
      const base = { icon: '/icons/icon-192.png', badge: '/icons/icon-192.png', renotify: true };
      if (!notices) {
        return self.registration.showNotification('SeeAgents', { ...base, body: t.generic, tag: 'seeagents' });
      }
      const first = notices[0];
      const title = [first.project, t[first.kind] || ''].filter(Boolean).join(' · ') || 'SeeAgents';
      let body = first.title || '';
      if (notices.length > 1) body += `\n${t.more.replace('{n}', notices.length - 1)}`;
      return self.registration.showNotification(title, {
        ...base,
        body,
        tag: first.key ? `seeagents:${first.key}` : 'seeagents',
        data: { open: first.key || null },
      });
    }),
  );
});

self.addEventListener('notificationclick', (event) => {
  event.notification.close();
  const key = event.notification.data && event.notification.data.open;
  const target = key ? `/#/?open=${encodeURIComponent(key)}` : '/';
  event.waitUntil(
    self.clients.matchAll({ type: 'window', includeUncontrolled: true }).then((list) => {
      const open = list.find((c) => 'focus' in c);
      if (open) {
        if (key && 'navigate' in open) open.navigate(target).catch(() => {});
        return open.focus();
      }
      return self.clients.openWindow(target);
    }),
  );
});
