<div align="center">

<img src="web/public/brand/seeagents-mark.svg" alt="" width="88" />

# SeeAgents

**돌리고 있는 Claude Code·Codex·Antigravity 세션과 하위 에이전트, 그리고 어느 계정에 한도가 남았는지를 한 창에서 봅니다.**

Windows · macOS · 한국어 · English · 日本語 · 简体中文 · [English README](README.md)

</div>

<p align="center">
  <img src="docs/screenshots/split-drag-preview.jpg" alt="왼쪽 세션 목록, 오른쪽 세션 칸, 세션을 칸 오른쪽 가장자리로 끌어 나란히 여는 모습" width="800" />
  <br />
  <sub>목록의 세션을 칸 위로 끌어 놓기: 가운데는 바꾸기, 양쪽 가장자리는 나누기. (데모 데이터)</sub>
</p>

---

## 왜 만들었나

터미널 하나에는 Claude Code, 다른 하나에는 Codex, 가끔은 Antigravity까지 띄워 두면 각자 알아서 하위 에이전트를
돌립니다. 그러다 하나는 내가 못 본 승인 요청에서 멈춰 있고, 다른 계정은 작업 중간에 5시간 한도에 걸립니다.
SeeAgents는 그걸 한눈에 보려고 만든 창입니다.

- **이미 돌리고 있는 세션을 그대로 봅니다.** SeeAgents에서 새로 시작할 필요가 없습니다. Claude Code·Codex·
  Antigravity가 이 컴퓨터에 남기는 세션 기록을 읽습니다.
- **한도를 압니다.** 서비스마다 계정이 여러 개여도 5시간·주간 한도를 계정별로 보여 주고, 떨어지기 전에 어느
  계정으로 바꿀지 알려 줍니다.
- **작은 네이티브 앱입니다.** Rust 백엔드와 Tauri 셸로 만들었고, 폰을 연결하거나 외부 알림을 켜지 않는 한 세션
  내용은 이 컴퓨터를 떠나지 않습니다.

**이런 분께는 맞지 않습니다:** 터미널 하나에서 에이전트 하나만 쓰고 한도에 걸릴 일이 없는 분, Linux가 필요한 분
(지금은 Windows와 macOS만 지원).

## 화면에서 보이는 것

SeeAgents는 실시간으로 이런 것을 보여 줍니다.

- **어떤 세션이 작업 중인지, 내 응답을 기다리는지, 실패했는지, 멈췄는지, 끝났는지** — 급한 순서대로.
- **하위 에이전트가 지금 무엇을 하는지** — 사이드바의 **에이전트**에서 실행 중인 세션이나 하위 에이전트를 고릅니다.
  현재 대화 옆에 너비를 조절할 수 있는 패널이 열려 대화 기록과 도구 사용 내역을 보여 줍니다.
- **분할 작업 공간** — 왼쪽 목록에서 세션을 끌어다 최대 4칸까지 틈 없이 나란히 띄웁니다.
- **대화 검색** — Claude Code와 Codex의 상위 세션에서 사용자와 에이전트가 주고받은 메시지를 찾습니다.
  하위 에이전트 기록과 512 KiB를 넘는 기록 행은 건너뜁니다. 검색 시간이 4초를 넘기면 일부만 검색했다고 표시합니다.
- **작업 공간 도구** — 새 세션을 시작하고, 에이전트가 만든 파일(아티팩트)을 보고, 세션 실행을 예약합니다
  (한 번·매일·매주·몇 시간마다). 설치된 에이전트 스킬과 Claude 플러그인도 볼 수 있습니다.
- **다음에 쓸 계정** — [nocap](https://github.com/hyukkyulee-samwon/nocap)에서 이어받은 여러 계정 한도 추천
  (5시간·주간 한도, 뱅크 리셋, 내 시간대 기준 리셋 시각).
- **표정이 있는 트레이 아이콘** — 가장 급한 상태를 표정으로 알려 줍니다: 대기, 작업 중, 응답 필요(!),
  완료(^^), 실패(××).

- **폰으로 보기** — 설정에서 HTTPS 중계 서버 주소를 입력하거나 신뢰하는 Wi-Fi에서 연결을 허용한 뒤
  **모바일 연결**의 QR 코드를 찍으세요. 폰에서는 보드와 Claude Code·Codex의 대화 기록 및 변경 내역을 보고,
  메시지를 보내고, SeeAgents가 시작한 실행을 멈추고, 대기 중인 승인 요청에 답할 수 있습니다.
  SeeAgents가 실행하는 세션의 실시간 출력 스트림은 데스크톱 전용입니다. Android에서는
  [APK](https://github.com/parkhb1181/seeagents/releases/latest/download/seeagents-android.apk)를 설치할 수 있고
  iPhone에서는 페이지를 홈 화면에 추가할 수 있습니다.

보드는 이 컴퓨터에서 대화 기록을 읽습니다. macOS와 Linux에서 **휴지통으로 이동**을 선택하면 Claude Code·Codex의
원본 기록 파일이 이동합니다. Claude 세션에 하위 에이전트 기록 폴더가 있으면 함께 옮깁니다. 연결한 폰에서도 대화를
읽을 수 있습니다. 세션 요청·응답과 이벤트는 폰과 컴퓨터 사이에서 암호화되며, Wi-Fi 직접 연결 시 페어링 페이지는
평문 HTTP로 전송됩니다. 외부 알림을 켜면 세션 제목이나 프로젝트명 등이 지정한 ntfy 또는 웹훅 수신처로 전달됩니다.
[폰 통신 규약](docs/REMOTE-PROTOCOL.md) · [개인정보 처리 안내](PRIVACY.md)

## 설치

**Releases**에서 최신 설치 파일을 받으세요.

| 플랫폼 | 파일 |
| --- | --- |
| Windows 10/11 (x64) | `SeeAgents_<버전>_x64-setup.exe` 또는 `SeeAgents_<버전>_x64_en-US.msi` |
| macOS 13+ (Apple Silicon) | `SeeAgents_<버전>_aarch64.dmg` |

시작할 때마다 이 컴퓨터에 로그인된 Claude Code·Codex 계정을 자동으로 찾습니다. 자격 증명 보관함 사용을 켜 두면
macOS가 이때 키체인 접근 권한을 요청할 수 있습니다. 이후 10분마다 파일과 로컬 앱에서 새 로그인을 확인합니다.
다른 계정은 이렇게 추가합니다.

- **Claude** — *계정 추가 → Claude*를 누르면 터미널에서 Claude Code 공식 로그인(`claude auth login`)이 열립니다.
  SeeAgents는 저장된 로그인만 읽습니다.
- **Codex** — 브라우저에서 OpenAI로 로그인합니다.
- **Antigravity** — `agy` CLI(1.1.11 이상)로 로그인한 뒤 *로컬 로그인 감지*를 누릅니다.

한도는 창을 보고 있을 때 10분, 아닐 때 15분마다 확인하고, 요청 제한(429)에 걸린 계정은 한동안 쉬게 둡니다.

## 상태를 판단하는 방법

| 상태 | 뜻 |
| --- | --- |
| 작업 중 | 에이전트가 작업 중이라고 보고했거나, 하위 에이전트가 실행 중이거나, 최근 활동 기록이 있음. Claude Code·Codex에서는 프로세스를 확인할 수 없어도 기록 변경 후 180초 이내면 이 상태일 수 있음 |
| 응답 필요 | 에이전트가 대기 중이라고 보고했거나 도구 호출이 멈춰 답변 대기로 추정됨. 프로세스 확인을 꺼도 SeeAgents가 실행하는 세션의 승인 요청과 Antigravity 질문은 표시될 수 있음 |
| 실패 | API 또는 실행 오류로 끝남 |
| 멈춤 | 끝나지 않은 Claude Code·Codex 세션에 실행 중인 프로세스가 없고 설정한 시간(기본 30분) 동안 활동 기록이 없음. SeeAgents가 직접 실행한 작업이 중단된 경우에도 표시됨 |
| 완료 | 에이전트가 응답을 마침. 기본값은 마지막 활동 30분 뒤 목록에서 숨김. 칸에 열어 둔 세션은 완료 표시 시간과 보드 조회 기간이 지나도 계속 보임 |

SeeAgents가 실행한 세션의 승인 요청과 질문은 SeeAgents에서 바로 답할 수 있습니다. macOS에서 폰 승인을 켜면
다른 터미널에서 실행한 Claude Code에도 훅이 설치됩니다. 모바일 연결을 켜고 폰을 등록한 상태에서 컴퓨터에 2분 이상 입력이 없으면
훅이 전달한 요청에 폰이나 SeeAgents에서 답할 수 있습니다. 그 밖의 외부 요청은 **창으로 이동**을 눌러 원래
터미널이나 앱에서 답하세요.

## 소스에서 빌드

필요한 것: Rust(stable, edition 2024), Node.js 20+, Windows에서는 MSVC 빌드 도구와 WebView2 런타임
(macOS는 Xcode 명령줄 도구).

```bash
npm ci && npm --prefix web ci    # Tauri CLI(프로젝트 안에만 설치) + 웹 UI 의존성
npm run tauri build              # 데스크톱 앱 + 설치 파일 (web/dist를 먼저 빌드)
```

설치 파일은 `src-tauri/target/release/bundle/`에 생깁니다(Windows는 `nsis/*-setup.exe`와 `msi/*.msi`,
macOS는 `dmg/*.dmg`). 패키징 없이 실행만 하려면 `npm run tauri dev`.

데스크톱 앱은 이 폴더의 백엔드 크레이트를 감싼 얇은 Tauri 셸(`src-tauri/`)입니다. 백엔드만 따로 빌드해
CLI와 로컬 서버(브라우저로 열기)로 쓸 수도 있습니다.

```bash
npm --prefix web ci && npm --prefix web run build
cargo build --release            # 백엔드 + CLI: ./target/release/seeagents
cargo test && (cd web && npx vitest run) && (cd src-tauri && cargo test)
```

백엔드 없이 화면만 작업할 때: `cd web && npm run dev:mock` (데모 데이터)

Windows에서는 짧은 경로에 두거나 `CARGO_TARGET_DIR`을 지정하세요(예:
`CARGO_TARGET_DIR=C:/t/seeagents npm run tauri build`). 경로가 길면 MSVC 링커가 `LNK1104`로 실패할 수
있습니다.

릴리스 방법(태그, 업데이트 서명 키, 코드 서명): [docs/RELEASE.md](docs/RELEASE.md)

## CLI

설정의 **다른 모델에 자동 위임**이 켜져 있고 `seeagents` 명령이 없으면 데스크톱 앱이 `~/.local/bin/seeagents`를
데스크톱 실행 파일에 연결합니다. 데스크톱 실행 파일도
독립 빌드와 똑같이 모든 CLI 명령을 처리합니다.

저장소 루트에서 `cargo build --release`로 독립 CLI를 따로 빌드해도 됩니다. `seeagents cook`은
다음에 쓸 계정을 추천합니다. 같은 실행 파일의 `status`는 모든 계정 상태를 표시하고, `refresh`는 동기화를 요청한 뒤
추천 결과를 표시합니다. 동기화에 실패하면 캐시된 수치가 나올 수 있습니다. 전체 명령은 `./target/release/seeagents --help`로
확인하세요. Windows의 실행 파일은 `target\release\seeagents.exe`입니다.

## 크레딧과 라이선스

MIT. SeeAgents는 [nocap](https://github.com/hyukkyulee-samwon/nocap)(MIT)에서 출발했고 agent-board의 상태·기록
판단 로직을 옮겨 왔습니다. [NOTICE](NOTICE), [LICENSE](LICENSE)를 보세요. 보안 제보: [SECURITY.md](SECURITY.md).
