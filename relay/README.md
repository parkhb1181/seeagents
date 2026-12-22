# seeagents-relay

휴대폰(HTTPS)과 데스크톱(WebSocket 1개) 사이에서 암호화된 `env` 봉투와 페어링 프레임만 전달하는 중계 서버입니다.
중계 서버는 봉투를 복호화하지 않습니다. 저장하는 것은 데스크톱별 `sha256(desktop_secret)`, 기기 인증 정보의 해시, 기기별 Web Push 구독, 마지막 접속 시각입니다.
휴대폰에서 실행되는 웹 앱도 이 서버가 제공하므로, 서버를 운영하는 사람을 믿을 수 있어야 합니다.
프로토콜은 [`docs/REMOTE-PROTOCOL.md`](../docs/REMOTE-PROTOCOL.md)의 "Relay transport" 절을 따릅니다.

## 실행

```sh
cd relay
cargo run --release -- --listen 127.0.0.1:8080 --data-dir ./data --static-dir ../web/dist --hsts
```

| 플래그 | 환경 변수 | 기본값 | 설명 |
| --- | --- | --- | --- |
| `--listen` | `RELAY_LISTEN` | `0.0.0.0:8080` | 수신 주소 |
| `--static-dir` | `RELAY_STATIC_DIR` | 없음 | `/`에서 제공할 웹 앱 폴더. 없는 경로는 `index.html`로 (SPA) |
| `--data-dir` | `RELAY_DATA_DIR` | 없음 | `desktops.json`, `push.json`, `vapid.json` 저장 위치(파일은 0600, 원자적 쓰기). 없으면 재시작 시 모두 사라짐 |
| `--vapid-private-key` | `RELAY_VAPID_PRIVATE_KEY` | 없음 | VAPID 개인키(32바이트 raw, base64url). 없으면 첫 시작 때 생성해 `vapid.json`에 저장 |
| `--vapid-subject` | `RELAY_VAPID_SUBJECT` | `mailto:admin@example.com` | VAPID `sub` 클레임. 운영 시 실제 연락처로 바꾸세요(Apple은 필수) |
| `--hsts` | `RELAY_HSTS` | 꺼짐 | `Strict-Transport-Security: max-age=31536000` 전송. TLS 뒤에서만 켜세요 |
| `--trust-proxy` | `RELAY_TRUST_PROXY` | 꺼짐 | `X-Forwarded-For`의 마지막 주소를 클라이언트 IP로 사용(IP별 제한용). 직접 운영하는 프록시 뒤에서만 켜세요 |

로그 수준은 `RUST_LOG`(기본 `info`)로 조절합니다. 로그에는 id 앞 8글자만 남고, 봉투 내용과 비밀값은 남기지 않습니다.

## TLS 뒤에서 운영 (Caddy 예)

> **주의: 리버스 프록시(Caddy, nginx, 로드 밸런서 등) 뒤에 둘 때는 반드시 `--trust-proxy`를 켜세요.**
> 끄면 모든 요청의 상대 주소가 프록시 하나로 보여서, 모든 휴대폰과 데스크톱이 IP별 제한
> (요청 분당 120회, pair 분당 10회, 새 등록 시간당 10개, SSE 10개)을 **함께** 나눠 쓰게 됩니다. 한 사람이 전부를 막을 수 있습니다.
> 반대로 프록시 없이 인터넷에 직접 노출할 때는 켜지 마세요. 누구나 `X-Forwarded-For`를 위조해 제한을 피할 수 있습니다.

중계 서버 자체는 평문 HTTP만 말합니다. 휴대폰의 Service Worker와 Web Push는 HTTPS가 필요하므로 반드시 TLS 프록시 뒤에 둡니다.

```caddy
relay.example.com {
	reverse_proxy 127.0.0.1:8080 {
		flush_interval -1   # SSE를 버퍼링 없이 전달
	}
}
```

Caddy는 WebSocket 업그레이드를 그대로 넘기므로 추가 설정이 필요 없습니다. 중계 서버는 `--listen 127.0.0.1:8080 --hsts --trust-proxy`로 띄웁니다.
nginx를 쓴다면 `/v1/desktop/`에 `proxy_http_version 1.1; proxy_set_header Upgrade $http_upgrade; proxy_set_header Connection "upgrade";`,
`/v1/events/`에 `proxy_buffering off; proxy_read_timeout 1h;`가 필요합니다.

> **프록시 접근 로그:** 폰의 이벤트 연결(`/v1/events/…?token=…`)은 기기 토큰을 주소에 싣습니다. 중계 서버 자체는 주소를 기록하지 않지만, 프록시가 쿼리 문자열까지 접근 로그에 남기면 토큰이 로그에 쌓입니다. `/v1/events/`는 접근 로그를 끄거나(nginx `access_log off;`, Caddy는 해당 경로를 `log_skip`) 쿼리를 빼고 기록하세요. 토큰만으로는 요청을 만들거나 내용을 읽을 수 없지만, 이벤트·알림 구독은 할 수 있습니다.

> **Cloudflare 프록시(주황 구름) 뒤에 둘 때:** WebSocket·SSE는 그대로 지나갑니다(중계 서버가 SSE는 20초, WebSocket은 25초마다 신호를 보내 100초 유휴 제한에 걸리지 않습니다). 프록시 쪽에서는 `X-Forwarded-For`를 실제 클라이언트 IP 하나로 넘기세요(Caddy: `trusted_proxies`에 Cloudflare 대역 + `header_up X-Forwarded-For {client_ip}`). Cloudflare Web Analytics 자동 삽입 스크립트는 중계 서버의 CSP가 막으므로, 해당 호스트는 자동 삽입을 꺼 두면 콘솔 오류가 사라집니다. 봇 차단 규칙은 브라우저가 아닌 시험용 클라이언트(`curl`, Python)를 403으로 막을 수 있습니다.

## Docker

```sh
docker build -t seeagents-relay relay/
# 휴대폰 화면(web/dist)을 먼저 빌드합니다: (cd web && npm ci && npm run build)
docker run -d -p 127.0.0.1:8080:8080 -v relay-data:/data \
  -v "$PWD/web/dist:/web:ro" seeagents-relay --static-dir /web --hsts --trust-proxy
```

`--static-dir`가 없으면 API만 동작해서, QR로 접속한 휴대폰에 화면이 뜨지 않습니다.
`--trust-proxy`는 위에서 설명한 TLS 프록시 뒤에 둘 때만 켜세요.

## 엔드포인트 요약

- 데스크톱: `GET /v1/desktop/{desktop_id}` (WebSocket, `Authorization: Bearer <desktop_secret>`). 첫 연결이 비밀값 해시를 등록, 이후 불일치는 401. 새 연결이 옛 연결을 대체. 25초마다 `{"type":"ping"}`.
- 휴대폰: `POST /v1/pair/{id}`, `POST /v1/rpc/{id}` (503 데스크톱 오프라인, 504 30초 무응답), `GET /v1/events/{id}?device=` (SSE, 20초 keep-alive), `GET /v1/vapid`, `POST /v1/push/{id}` (204).
- `GET /healthz` → `ok`.
- 데스크톱은 접속 직후와 목록이 바뀔 때마다 `{"type":"devices","devices":[{"id":"p_…","auth":"<hex sha256(token)>"}]}`를 보냅니다. rpc·SSE·push 구독은 그 목록의 기기가 토큰(`X-SeeAgents-Device-Token` 헤더, SSE는 `&token=`)을 낼 때만 허용됩니다(목록에 없으면 404, 토큰이 틀리면 401). `push` 프레임은 보낸 데스크톱의 목록에 있는 기기에만 갑니다.
- push 구독 endpoint는 FCM, Apple, Mozilla, Windows 푸시 서비스(https, 443)만 허용, 4 KiB 이하, (데스크톱, 기기)당 1개.
- 제한: 본문 256 KiB(413), 기기당 rpc 분당 60회, IP당 요청 분당 120회, pair는 IP당 분당 10회, 새 데스크톱 등록은 IP당 시간당 10개, SSE는 (데스크톱, 기기)당 5개·IP당 10개(모두 429). id는 `^[dp]_[0-9a-f]{32}$`(아니면 400). 90일 동안 접속 없는 데스크톱 등록은 삭제. Web Push는 데스크톱당 분당 20건, 같은 기기는 10초 안의 반복을 한 번으로 합치고, 중계 서버 전체에서 동시에 64건까지만 보냄(넘는 것은 버림). CORS 헤더 없음.

## 테스트

```sh
cd relay && cargo test && cargo clippy --all-targets
```
