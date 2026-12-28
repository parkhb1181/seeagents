# 폰 연동(원격 제어) 설계

목표: 사용자가 **SeeAgents 하나만 설치하면** 폰에서 이 컴퓨터의 Claude Code·Codex 세션
상태를 보고, "응답 필요" 알림을 받고, 메시지를 보내 이어 쓰고, 실행을 멈출 수 있게 한다.

이 문서는 조사(§1–2), 선택지 비교와 권고(§3–5), API 범위와 페어링 흐름(§6), 단계별 계획(§7),
이번에 만든 1단계 프로토타입(§8)을 담는다. 작성 2026-11-30.

> 이 문서는 설계 기록이다. §6 표의 `/m/api/board`·`/m/api/sessions/...` 같은 경로는 초기 설계와 1단계 프로토타입의 것이며 지금은 없다.
> 현재 폰 경로는 `POST /m/api/pair`(`{proof,name?}` → `{device_id,box}`), 암호화된 `POST /m/api/rpc`,
> `GET /m/api/events` 세 개뿐이고 보드 등은 RPC 안에서 `/api/...` 경로로 읽는다.
> 기준 문서: [REMOTE-PROTOCOL.md](REMOTE-PROTOCOL.md), [API.md의 Phone access](API.md#phone-access-preview-off-by-default).

현재 앱에서는 세션 목록에 있는 폴더를 선택해 폰에서도 새 세션을 시작할 수 있습니다. 작업 트리 생성과 셸 실행은 컴퓨터에서 합니다.

**외부 알림의 전송 내용.** 설정 → 알림에서 ntfy나 웹훅을 켜면, 선택한 종류의 알림이 지정한 주소로 전송됩니다. 수신자는 프로젝트명과 세션 제목을 볼 수 있습니다. 권한 요청에는 도구명과 요청 내용의 요약이, 질문에는 첫 질문의 요약이 들어갑니다. 웹훅에는 세션 ID와 알림 시각도 포함됩니다.

---

## 1. Orca 조사 (이 컴퓨터에 설치된 버전 1.4.255)

`/Applications/Orca.app`(CLI `/usr/local/bin/orca`)은 Electron 기반 에이전트 작업 공간이다.
`orca --help`, `orca serve --help`, `orca pair --help`, 번들된 스킬(`orca skills list`),
`~/.claude/skills/orchestration`, `orca-computer-use`, 앱 번들 문자열을 읽어 확인했다.

| 영역 | 기능 |
| --- | --- |
| 작업 공간 | repo/worktree 등록·생성(`worktree create`), worktree별 포트 감지, 자동화(cron 같은 `automations`) |
| 에이전트 | `agent launch`(Codex·Claude를 worktree에서 채팅/터미널로 시작), 관리 계정(`account add/select`), 세션 전문 검색(`search`) |
| 터미널 | `terminal list/read/send/wait(exit, tui-idle)/create/split` — 사람이 보는 탭을 에이전트가 읽고 입력 |
| 오케스트레이션 | `orchestration worker-start`(다른 에이전트를 작업자로), task DAG, `ask/reply` 메일함, 결정 게이트(`gate-create/resolve`), 작업자 중지·정리 |
| 기기 제어 | `computer *`(접근성 트리 기반 GUI 조작), 내장 브라우저 자동화, iOS·Android 에뮬레이터 |
| 연동 | Linear·Jira, 플러그인(패널·명령·워커), 스킬 배포 |
| **원격·모바일** | `orca serve`(창 없는 런타임 서버), `orca pair --mobile`(Orca Mobile용 QR), `orca pair`(다른 Orca용 접속 링크), `environment add`(페어링 코드로 원격 Orca 저장) |

원격·모바일 세부(도움말 원문 요약):

- **기본은 LAN 전용.** "Mobile pairing is LAN-only (same network or tailnet) unless --relay is given;
  Relay needs a signed-in desktop app." 릴레이 주소는 앱 번들에 `https://relay.onorca.dev`,
  로그인은 `https://login.onorca.dev`(OIDC)로 들어 있다.
- **처음 네트워크 페어링을 하면 loopback 전용이던 Orca가 모든 인터페이스에서 듣기 시작한다.**
  받는 주소는 localhost, 사설망(10/8, 172.16/12, 192.168/16, link-local, fc00::/7),
  Tailscale(100.64/10, fd7a:115c:a1e0::/48)만. 공인 주소는 `--allow-public`일 때만.
- `--address`로 QR에 넣을 주소를 바꾼다(Tailscale IP, SSH 포워드, 리버스 프록시).
- 사용하지 않은 페어링 제안은 `--rotate` 전까지 재사용, 이미 페어링한 클라이언트는 유지.
  **페어링 제안은 이 기기 사용자만** 만들 수 있다(폰·페어링된 클라이언트는 못 만듦).
- 권한 범위: 폰은 데스크톱 제어(`orca computer`)를 받을 수 없다(`--grant-desktop-control`은 접속 링크에만).
- 앱 번들에 `runtime-e2ee-keypair` 모듈, `tweetnacl`, 기기 등록 API
  (`POST /v1/devices { deviceId, platform, token, apnsEnvironment }`)가 있다 → 릴레이 경유 시
  종단간 암호화와 APNs 푸시를 쓰는 것으로 보인다(소스 비공개라 **추정**).
- Windows 설치 시 "Orca Mobile to connect … on private networks" 방화벽 규칙을 넣는 문자열이 있다.

**SeeAgents로 가져올 아이디어**

1. *LAN 먼저, 릴레이는 로그인한 사용자만 선택* — 같은 순서를 따른다.
2. *페어링 제안은 이 컴퓨터에서만 만든다* — 우리 루프백 API(`/api/remote/pair`)에만 둔다.
3. *사설·Tailscale 대역만 허용, 공인 주소는 명시적으로 켤 때만* — 1단계는 사설망만, Tailscale은 2단계 옵션.
4. *폰과 "다른 컴퓨터"의 권한을 나눈다* — 폰 토큰은 읽기/보내기/멈추기만, 설정·계정·OAuth는 영원히 불가.
5. *`terminal wait --for tui-idle`, 결정 게이트* — "응답 필요" 감지와 폰에서 승인/거절하는 UX의 참고.
6. *방화벽 규칙을 설치 시 사설망 한정으로 미리 만든다* — Windows 설치 프로그램에 같은 처리.

## 2. 비슷한 제품의 원격 연동 방식 (웹 조사)

| 제품 | 연결 | 암호화 | 페어링 | 푸시 | 폰에서 할 수 있는 것 |
| --- | --- | --- | --- | --- | --- |
| Claude Code Remote Control | 로컬 `claude`가 Anthropic API로 나가는 HTTPS만(들어오는 포트 없음), 업체 중계 | TLS. 연결 중 대화가 Anthropic 서버에 저장(E2E 아님) | claude.ai 계정 + 터미널의 URL/QR, 선택적 Trusted Devices | Claude 앱 푸시("actions required" 등) | 메시지·첨부, 권한·질문 응답, 중지, 모델 변경 |
| Codex(ChatGPT 앱 원격 연결, preview) | 업체 "secure relay", 호스트는 macOS Codex 데스크톱 앱 | 문서에 없음(확인 못 함) | 데스크톱 앱 QR + 같은 ChatGPT 계정 | 완료·주의 필요 알림 | 새 채팅, 지시, 명령 승인, diff·터미널 출력 보기 |
| Codex Cloud | 실행 자체가 OpenAI 클라우드 | — | 계정 | — | 클라우드 작업 시작·이어가기 |
| Happy Coder (오픈소스) | 직접 띄울 수 있는 중계 서버(`happy-server`), 양쪽 모두 밖으로 연결 | **E2E**(비밀키는 폰에만, 서버는 암호문만) | QR(일회용 키쌍), 가입 없음 | 자체 push 서버 → APNs/FCM | 메시지, 음성, 세션 공유 |
| Omnara | 로컬 데몬 → 업체 WebSocket 중계 | TLS(업체가 E2E 미지원이라 밝힘) | 계정 | 확인 못 함 | 확인 못 함 |
| Orca | LAN/tailnet 직접, 또는 로그인 사용자용 `relay.onorca.dev` | 릴레이는 E2E로 보임(추정) | QR(`orca pair --mobile`) | APNs 기기 등록(추정) | (Orca Mobile 앱, 직접 확인 못 함) |

출처: <https://code.claude.com/docs/en/remote-control>,
<https://learn.chatgpt.com/docs/remote-connections.md>,
<https://openai.com/index/work-with-codex-from-anywhere/>,
<https://help.openai.com/en/articles/20001545-using-codex-cloud>,
<https://github.com/slopus/happy>, <https://happy.engineering/docs/security>,
<https://happy.engineering/docs/how-it-works>, <https://github.com/omnara-ai/omnara>,
<https://www.producthunt.com/posts/omnara>, Orca는 §1의 로컬 확인.

정리: 큰 업체는 **계정 + 업체 중계 + TLS**, 오픈소스(Happy)는 **QR + 중계 + E2E**,
Orca는 **LAN 기본 + 선택적 E2E 중계**. "앱 하나만 설치"와 "계정 없음"을 함께 원하는
SeeAgents에는 Orca·Happy 쪽이 맞다.

## 3. 연결 방식 비교

기준: 현재 로컬 API는 `127.0.0.1`에만 묶이고(`ServerOptions::bind`가 loopback이 아니면 `run`이 거절),
`Host`가 `127.0.0.1:<port>`/`localhost:<port>`가 아니면 403, GET 외 요청은 `X-SeeAgents: 1`이
없으면 403이다(`src/security.rs`). 이 보호는 "같은 컴퓨터의 브라우저 탭"을 막는 장치라
네트워크 너머의 기기를 인증하지는 못한다. 그래서 **폰 경로는 따로 만든 인증(기기 토큰)이 필요**하다.

| | (a) 같은 Wi-Fi + QR 페어링 | (b) 우리 중계 서버 + E2E | (c) Tailscale / Cloudflare Tunnel |
| --- | --- | --- | --- |
| 밖에서(LTE) 접속 | ✗ | ✓ | ✓ |
| 보안 | 사설망 + 일회용 코드 + 기기 토큰. 평문 HTTP라 같은 Wi-Fi의 도청자가 토큰을 볼 수 있음(→ 2단계에서 페어링 시 교환한 키로 본문 암호화 또는 자체 서명 TLS 고정) | 서버는 암호문만 중계. 서버 침해 시 메타데이터(언제, 얼마나)만 노출. 키 관리·재페어링 설계가 필요 | Tailscale: WireGuard로 기기 인증·암호화가 공짜. Cloudflare Tunnel: 공인 URL이 생겨 Access 정책 없이는 위험 |
| 설치 난이도(사용자) | QR 한 번 | QR 한 번 | Tailscale 앱·계정을 폰과 PC 모두에 설치. Cloudflare는 도메인·계정 필요 |
| 비용(우리) | 0 | 중계 서버 운영비(WebSocket 연결 유지), 가용성 책임, 남용 대응 | 0 (사용자 계정) |
| 푸시 알림 | ✗ (폰 브라우저가 열려 있을 때만; http에서는 Notification API도 없음) | ✓ 중계 서버가 APNs/FCM로 "확인할 것 있음"만(내용 없이) 보냄 | ✗ 단독으로는 없음(ntfy 같은 별도 서비스 필요) |
| "앱 하나만 설치" | ✓ | ✓ | ✗ |

**권고: (a)로 시작하고 (b)를 정식 경로로 만든다. (c)는 고급 사용자 옵션.**

- (a)는 서버 없이 오늘 만들 수 있고, (b)에서도 그대로 쓰는 페어링·토큰·권한 모델을 먼저 검증한다.
- 푸시 알림과 밖에서의 접속은 사용자가 가장 원하는 기능이라 결국 (b)가 필요하다. Happy처럼
  **중계는 암호문만 전달**하게 설계하면 "대화 기록: 외부 전송 없음"(PRIVACY.md) 약속을
  "읽을 수 있는 형태로는 외부 전송 없음"으로 좁혀 지킬 수 있다. 이 문구 변경은 사용자에게 알려야 한다.
- (c)는 (a)의 허용 대역에 Tailscale CGNAT(100.64/10)를 **옵션으로** 넣는 것만으로 거의 공짜로 지원된다.

## 4. 앱 형태 비교

| | PWA (지금 `web/` 재사용) | Tauri 2 모바일 | React Native / Expo |
| --- | --- | --- | --- |
| 설치 | QR → 브라우저 → 홈 화면에 추가. 스토어 없음 | 스토어 배포(App Store 심사, Play) | 스토어 배포 |
| 코드 재사용 | `web/`의 React 컴포넌트 그대로 | `web/` 그대로 + `src-tauri` 공유 | UI 새로 작성(로직 일부 공유) |
| 푸시 | iOS 16.4+는 **홈 화면에 추가한 PWA + HTTPS**에서만 Web Push. LAN의 http에서는 불가 | 플러그인으로 APNs/FCM 가능하나 생태계 미성숙 | `expo-notifications`로 가장 쉬움 |
| 백그라운드·QR 스캔 | 카메라 스캔은 OS 카메라 앱이 대신 | 네이티브 | 네이티브 |
| 유지 비용 | 가장 낮음 | 중간(모바일 빌드 파이프라인 추가) | 가장 높음(두 번째 UI) |

**전제(사용자 결정, 2026-11-30): 폰 화면은 따로 디자인하지 않고, PC 버전이 끝나면 그 웹 UI(`web/`)를
그대로 가져다 쓴다.** 그래서 지금은 연결·페어링·API·알림 같은 **기능만** 만들고, 모바일 전용 화면·스타일
작업은 하지 않는다.

**권고: 폰은 PC와 같은 `web/dist`를 받는 PWA로 시작하고, 푸시가 필요한 단계에서 같은 번들을
Tauri 2 모바일 셸로 감싼다.** React Native/Expo는 UI를 두 번 만들게 되어 이 전제와 맞지 않는다.
Tauri 2 모바일이 푸시 플러그인 때문에 막히면 그때만 Expo를 "WebView + 푸시"만 하는 얇은 셸로 다시 본다.

PC 웹 UI를 폰에서 그대로 쓰기 위해 필요한 기능 작업(디자인 아님):

1. **LAN 리스너가 `web/dist`도 서빙**한다. 정적 파일에는 데이터가 없으므로 토큰 없이 받아도 된다.
2. **`web/src/api.ts`의 "폰 모드"**: 폰에서 열리면(LAN 리스너가 페이지에 표시를 넣거나 `location.host`로 판별)
   모든 요청에 `Authorization: Bearer <기기 토큰>`을 붙이고 경로 앞에 `/m`을 붙인다. 401이면 페어링 화면으로.
   UI 컴포넌트는 손대지 않는다.
3. **폰 범위 경로 표**(§6)에 있는 것만 LAN 리스너에 존재한다. PC UI가 부르는 나머지(`/api/settings`,
   `/api/dashboard`, OAuth, 업데이트…)는 폰에서 404/403이 되고, UI는 그 기능을 "이 기기에서는 쓸 수 없음"으로
   숨기기만 한다(`/m/api/meta`가 `{ phone: true, capabilities: [...] }`를 알려 줌).
4. 폰이 받는 보드는 PC UI가 기대하는 `BoardSnapshot` 모양을 유지하되, 값만 줄인다(경로 → 폴더 이름,
   이벤트 줄·하위 에이전트 상세는 빈 배열). 지금 1단계의 `/m/api/board`는 더 작은 별도 모양이라, PC UI로
   옮길 때 이 모양으로 바꾼다.
5. PWA manifest·서비스 워커는 PC 번들에 같이 넣는다(PC에서는 무시됨).

## 5. 위협 모델과 원칙

1. 폰 경로는 **기본 꺼짐**, 켜는 것은 이 컴퓨터의 UI(루프백 API)에서만.
2. 루프백 API와 그 가드는 그대로 둔다. 폰은 **별도 리스너·별도 라우터**로만 들어오고, 거기에는
   폰용 경로 몇 개만 있다(계정·설정·OAuth·업데이트 경로는 존재하지 않음).
3. 폰 리스너는 사설 주소의 피어만 받고, `Host`가 광고한 `ip:port`와 정확히 같아야 한다(DNS rebinding).
   쓰기는 `X-SeeAgents: 1`을 요구한다(교차 사이트 폼 전송 차단).
4. 페어링 코드는 256비트 난수, 한 번만, 5분 만료, 5번 틀리면 폐기. QR의 코드는 URL **fragment**에
   있어 요청 줄·로그·Referer에 남지 않고, 폰 페이지가 즉시 주소창에서 지운다.
5. 기기 토큰은 256비트 난수, 서버에는 SHA-256만, 비교는 상수 시간. 기기별로 폐기 가능, 최대 5대.
6. 폰이 받는 보드는 줄인 것: 폴더 이름(전체 경로 아님), 짧게 자른 제목·하는 일·대기 중인 명령,
   이벤트 줄·토큰 사용량·하위 에이전트 트리는 빼고, 끝난 세션은 20개까지.
7. 폰에서 할 수 있는 쓰기(2단계)는 **이미 있는 세션에 보내기·멈추기**로 한정한다. 새 세션 시작,
   임의 경로(`cwd`) 지정, 창 포커스, 설정 변경은 폰 범위에서 영구히 제외한다.

## 6. 폰에서 필요한 API 범위

기준은 `docs/API.md`. 폰 리스너에는 `/m/api/*`로 **새 이름**을 붙이고 내부 함수만 재사용한다
(루프백 경로를 그대로 노출하지 않음 — 가드와 권한이 다르기 때문).

| 필요 | 기존 | 폰 경로 | 비고 |
| --- | --- | --- | --- |
| 상태 목록 | `GET /api/board` | `GET /m/api/board` ✅1단계 | 줄인 JSON(§5-6). 같은 stale-while-revalidate 캐시 사용 |
| 대화 보기 | `GET /api/sessions/{p}/{id}/events` | `GET /m/api/sessions/{p}/{id}/events` (2단계) | 이미 redaction됨. 페이지 크기 100으로 줄이고 diff 본문은 접기 |
| 이어 쓰기 | `POST /api/sessions/send` | `POST /m/api/sessions/send` (2단계) | `{provider, session_id, prompt}`만 받는다. `cwd`는 서버가 보드에서 찾고 폰이 정하지 못함 |
| 멈추기 | `POST /api/sessions/stop` | `POST /m/api/sessions/stop` (2단계) | SeeAgents가 실행한 run만 멈출 수 있다는 기존 제약 그대로 |
| 권한 요청 승인/거절 | 없음 | (3단계) | Claude Code hook(PermissionRequest)이나 Codex 승인 이벤트에 답하는 경로가 먼저 필요. 지금은 "응답 필요"를 보여 주기만 함 |
| 변경 알림 | 없음(UI가 폴링) | `GET /m/api/stream` SSE (2단계) | `needs` 진입·실패·완료만. 폴링 4초를 대체 |
| 푸시 등록 | 없음 | `POST /m/api/push` (3단계) | 중계 서버에 기기 푸시 토큰 등록 |

**폰 범위는 허용 목록이다.** 폰 리스너는 위 표에서 ✅ 또는 단계가 적힌 경로만 직접 등록하고, 나머지는 모두 404다
(루프백 경로에 새 기능이 생겨도 폰에는 자동으로 열리지 않음). 아래 루프백 경로는 **어느 단계에서도 폰에 열지 않는다**
(`src/remote.rs`의 `phone_flow_over_http` 테스트가 404를 확인):

| 루프백 경로 | 폰에서 빼는 이유 |
| --- | --- |
| `POST /api/sessions/shell` | 세션 폴더에서 임의 셸 명령 실행 — 토큰이 새면 원격 코드 실행 |
| `POST /api/sessions/trash` | 세션 기록 파일을 휴지통으로 이동 — 되돌리기 어려운 파괴 동작 |
| `POST /api/sessions/new` | 새 세션 시작과 `cwd` 지정 — 임의 폴더에서 에이전트 실행 |
| `/api/settings`, `/api/accounts*`, `/api/oauth/*`, `/api/discover`, `/api/update/*`, `/api/setup/*`, `/api/app/quit`, `/api/app/dictation`, `/api/remote/*` | 계정·자격 증명·설치·폰 연결 관리는 이 컴퓨터에서만 |
| `POST /api/sessions/focus`, `/api/sessions/open` | 이 컴퓨터 화면을 조작 |

`feat/sessions-login-workflow`에서 생긴 읽기 경로 `GET /api/history`·`/api/models`·`/api/commands`도 지금은 폰에 없다.
2단계에서 PC UI가 필요로 하면 `/m/api/` 아래에 읽기 전용으로 하나씩 추가한다(지난 세션 검색 결과는 보드와 같은 기준으로
줄임). 2단계의 `/m/api/sessions/send`는 `{provider, session_id, prompt}`에 더해 `model`·`effort`를 받을 수 있지만,
값은 `GET /api/models`가 아는 목록 안에서만 허용하고 그 밖의 필드(`cwd`, 실행 파일 경로 등)는 거절한다.

루프백 쪽 관리 경로(이 컴퓨터 UI 전용, 기존 가드 뒤):

| 경로 | 동작 |
| --- | --- |
| `GET /api/remote` | `{ enabled, address, offer_expires_at, devices[{id,name,paired_at,last_seen}], max_devices }` — 비밀 없음 |
| `POST /api/remote/pair` | 리스너가 없으면 사설 LAN 주소에 띄우고, 새 QR `{ url, qr_svg, address, expires_at }` (이전 미사용 QR은 무효) |
| `DELETE /api/remote/devices/{id}` | 그 폰의 토큰 폐기 |
| `POST /api/remote/disable` | 리스너 종료 + 모든 기기·QR 삭제 |

페어링·폐기 흐름:

```
데스크톱 설정 → 폰 연결 → [QR 보기]
  └ POST /api/remote/pair (loopback, X-SeeAgents)
      └ 리스너 시작: <사설 IP>:4748 (사용 중이면 빈 포트)
      └ QR = http://<ip>:4748/m#pair=<code>       (code: 5분, 1회)
폰 카메라 → 브라우저가 /m 열기 → 페이지가 fragment에서 code를 꺼내 주소창에서 지움
  └ POST /m/api/pair {code, name}  (X-SeeAgents)  → {device_id, token}
  └ token은 폰 localStorage에만. 이후 Authorization: Bearer <token>
폐기: 데스크톱에서 [지우기](기기 하나) 또는 [끄기](전부) → 다음 요청부터 401 → 폰은 "다시 페어링" 안내
앱 종료 = 전부 폐기(1단계는 기기 목록을 메모리에만 둠)
```

## 7. 단계별 계획

| 단계 | 내용 | 밖으로 나가는 일 |
| --- | --- | --- |
| **1. LAN 읽기 전용 (이번 프로토타입)** | 설정 → 폰 연결, QR, 별도 LAN 리스너, 기기 토큰, 줄인 보드, 스타일 없는 기능 확인용 폰 페이지 | 없음 |
| 2. LAN 쓰기 + 실시간 (기능만) | 세션 대화 보기, 보내기·멈추기(§5-7 제한), SSE, `/m/api/meta` 기능 목록, 기기 목록을 `store.json`에 해시로 저장해 재시작 후 유지, Tailscale 대역 옵션. 같은 Wi-Fi 도청 대비: 페어링 때 X25519 키 교환 후 본문 암호화, 또는 자체 서명 인증서 지문을 QR에 넣어 고정 | 없음 |
| 2.5 PC 웹 UI 연결 (PC 버전 완성 후) | §4의 1–5: LAN 리스너가 `web/dist` 서빙, `api.ts` 폰 모드, 보드 모양 맞추기, PWA manifest. 기능 확인용 폰 페이지(`src/remote_mobile.html`)는 삭제. 모바일 전용 디자인은 하지 않음 | 없음 |
| 3. 중계 + 푸시 | 작은 중계 서버(WebSocket, 암호문만 저장 없이 전달, 기기당 속도 제한), 데스크톱은 나가는 연결만. 푸시는 "확인할 것이 있음"만 담아 APNs/FCM로. Tauri 2 모바일 셸(또는 Expo 셸)로 스토어 배포. PRIVACY.md·설정 문구 갱신, 중계 서버 오픈소스화와 자체 호스팅 옵션 | 서버 생성·도메인·Apple/Google 개발자 계정·스토어 심사 — **이번에는 하지 않음, 사용자 결정 필요** |
| 4. 권한 승인 | Claude Code hook / Codex 승인 이벤트에 폰에서 응답(허용·거절), Orca의 결정 게이트 같은 UX | 3단계 경로 재사용 |

## 8. 지금 상태 (완성본, 2026-11-30)

1~4단계가 모두 들어갔다. 중계 서버는 `https://relay.fcdetox.com`(fcdetox, Docker + Caddy, Cloudflare 프록시)에
떠 있고, 안드로이드 앱(`android/`, TWA)까지 실제 인터넷 경로로 시험했다. 프로토콜은 `docs/REMOTE-PROTOCOL.md`.

| 기능 | 상태 |
| --- | --- |
| 페어링 | QR(일회용 비밀값은 주소 조각에만) → 증명값 교환 → 기기 키를 비밀값으로 봉인해 전달. 5분·1회(틀린 시도는 기록만 남음)·최대 5대 |
| 통신 | 모든 요청·응답·이벤트를 기기 키로 봉인(NaCl secretbox). 시각 ±2분·요청 ID 재사용 거부 |
| 폰 화면 | PC 웹 화면 그대로(`web/dist`), 좁은 화면에서는 한 칸 + 목록 시트. 홈 화면에 설치(PWA) |
| 폰에서 되는 일 | 보드·대화·하위 에이전트·파일 변경 보기, 지난 세션 검색, 메시지 보내기(모델·추론 강도·고속 모드·사진), 멈추기, 새 세션(보드에 있는 세션의 폴더에서만), 권한 모드 바꾸기, 대화 압축, Codex 목표, 작업 트리 목록 보기, 권한 요청 허용·거절과 질문에 답하기. 로컬 세션 모드에서는 공유한 세션만 다루고 지난 세션 검색·작업 트리 목록·새 세션은 안 됨 |
| 폰에서 안 되는 일 | 셸 명령(`!` 메시지 포함), 휴지통, 작업 트리 만들기, 예약, 설정 변경, 계정·OAuth, 업데이트, 종료, 창 열기, 폰 관리 (허용 목록 밖은 403) |
| 같은 Wi-Fi | `http://<사설 IP>:4748` 별도 리스너(사설 주소·정확한 Host·쓰기 표식). 4748이 사용 중이면 빈 포트를 쓰되 48100–48199는 쓰지 않음 |
| 개발 서버 열기 | 컴퓨터에서 포트를 1·8·24시간 허용하면 대화 속 `localhost` 링크를 폰에서 열 수 있음. Tailscale 주소나 (같은 Wi-Fi 연결을 허용한 경우) 사설 주소의 48100–48199 포트로 직접 연결하고 **중계 서버는 거치지 않음**. 폰은 포트를 허용할 수 없고, 재시작하면 모두 닫힘. [보호 범위와 한계](REMOTE-PROTOCOL.md#dev-servers-on-a-phone-previews) |
| 바로 연결 | 모바일 화면에서 켬. 앱 안에서 중계 코드를 이 컴퓨터 전용으로 돌리고 Tailscale Funnel이 공개 https 주소를 줌. Tailscale은 컴퓨터에만 설치, 폰은 QR만. 인터넷에서 열리는 것을 확인한 뒤 QR을 보여 줌. 끄거나 앱을 종료하면 주소가 닫힘. macOS와 실제 Funnel, Android 폰(링크로 연결)에서 확인. 카메라 QR·실제 알림·iPhone·Windows는 아직 시험 전 |
| 밖에서 | 중계 서버(`relay/`, https). 데스크톱은 나가는 WebSocket만, 중계는 암호문만 전달·저장 없음 |
| 실시간·알림 | SSE(같은 Wi-Fi·중계), 중계 경유 Web Push(내용 없는 "확인할 것 있음") |
| 권한 요청 | 설정에서 “폰에서 권한 요청에 응답”을 켜면 Claude Code `PermissionRequest` 훅 설치. 자리 비움(2분 무입력)일 때만 폰 응답을 최대 10분 기다림 |
| 유지 | 기기 목록·키는 `remote.json`(0600)에 저장 → 재시작 후에도 연결 유지 |
| 안드로이드 앱 | `android/`: 중계 서버의 웹 앱을 TWA로 감싼 앱(전체 화면, `assetlinks.json` 확인). QR을 찍으면 앱이 열려 페어링, 알림 권한은 앱이 안드로이드에 요청 |
| 아이폰 | Safari → 홈 화면에 추가(PWA, iOS 16.4+ 웹 푸시) |
| 에이전트 질문 | Claude Code `AskUserQuestion`을 `PreToolUse` 훅으로 받아 폰에 선택지 버튼으로 표시, 고른 답을 `updatedInput.answers`로 돌려줌(선택지 밖 답은 받지 않음) |

실기 시험(2026-11-30, 안드로이드 36 에뮬레이터 + 실제 중계 서버): QR 링크로 앱이 열려 페어링 → 보드 표시 →
알림 허용 → FCM 구독 → 데스크톱 권한 요청 시 푸시 도착 → 앱 맨 위의 요청에서 거절 → 데스크톱이 `deny` 수신.
실제 Claude Code(격리된 임시 프로젝트)에서도 폰 거절로 명령이 실행되지 않음을 확인했다.

남은 것(사용자 몫): Play 스토어 등록(개발자 계정, 릴리스 키 — `android/README.md`), 앱스토어용 iOS 앱(전체 Xcode와
Apple 개발자 계정 필요). 그 전에는 APK 직접 설치나 PWA로 쓴다.
Codex에는 바깥에서 권한 요청에 답하는 훅이 없어 폰 승인은 Claude Code만 된다.

### 폰에서 개발 서버 열기

1. 폰과 컴퓨터를 같은 Tailscale 네트워크에 두거나, 믿을 수 있는 Wi-Fi라면 설정 → 폰 연결에서 같은 Wi-Fi 연결을 허용합니다.
   중계 서버로 페어링한 폰도 같은 네트워크에 있으면 열립니다.
2. 컴퓨터에서 세션 위쪽의 포트 메뉴 → “폰에서 열기…”, 또는 설정 → 폰 연결에서 포트를 입력하고 시간을 골라 허용합니다.
3. 폰의 대화에서 `localhost` 링크를 누르고 “Tailscale”이나 “같은 Wi-Fi”를 고릅니다.

열리지 않으면 컴퓨터의 방화벽이 48100–48199 포트로 들어오는 연결을 막는지 확인하세요. 사설 네트워크에서만 허용하면 됩니다.
안드로이드 앱(TWA)과 iOS 셸은 이 주소가 앱의 주소와 달라 브라우저 화면(Chrome 또는 Custom Tab, `SFSafariViewController`)에서 엽니다. 앱은 바꾸지 않았고,
실제 기기에서는 아직 시험하지 않았습니다.

### 보안 점검 (2026-11-30)

독립 보안 테스트(공격 스크립트로 실측) 2회를 거쳤다. 1차 지적 12건 중 CLI 옵션 주입(폰이 보낸 세션 id를
`--` 옵션으로 해석)과 중계 서버 SSRF(푸시 주소로 내부 주소 접근)가 높음이었고, 둘 다 고친 뒤 재시험으로 막힌
것을 확인했다. 나머지도 고쳤다: 보드에 있는 세션에만 보내기, 폰의 `!` 메시지 거부, `commands`의 폴더 검사,
QR 무효화 방해 제거, 재페어링 확인, 같은 origin 중계만, 승인 내용 전체 표시(파일 쓰기·수정은 내용까지),
해제 즉시 실시간 연결 종료, 키 파일 0600으로 생성, 기기 키를 페어링한 경로(LAN/중계)에 묶기, 중계 서버의
기기 인증값(키에서 파생한 토큰의 해시만 저장)·IP 기준 제한·푸시 서비스 허용 목록·CSP.

남은 위험(설계상): 같은 Wi-Fi 연결은 평문 http라, **페어링하는 순간** 같은 네트워크의 능동 공격자(응답을
바꿔치기)는 QR의 비밀값을 가로챌 수 있다(수동 도청으로는 불가). LAN 키는 LAN에서만 쓰이게 묶어 피해 범위를
줄였다. 공용·회사 Wi-Fi에서는 중계 서버(https)로 페어링하는 것을 권한다.
