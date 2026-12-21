![SeeAgents: 모든 에이전트 세션을 한 창에서](docs/brand/banner.png)

# SeeAgents

[English](README.md) · [다운로드](https://github.com/parkhb1181/seeagents/releases/latest) · [변경 기록](CHANGELOG.md)

SeeAgents는 Claude Code, Codex, Antigravity(Gemini) 세션을 한 창에서 보는 데스크톱 앱입니다. 서로 다른 프로젝트의 대화를 나란히 열고, 어떤 에이전트가 답을 기다리는지, 어느 계정에 한도가 남았는지 확인할 수 있습니다.

![네 세션을 나란히 열고, 요청을 승인하고, 대화를 다른 에이전트로 넘기고, 계정별 남은 한도를 확인하는 화면입니다.](docs/brand/demo.gif)

<sub>데모 데이터로 녹화했습니다.</sub>

## 설치

[GitHub Releases](https://github.com/parkhb1181/seeagents/releases/latest)에서 Windows x64 설치 파일(`.exe` 또는 `.msi`)이나 Apple Silicon용 디스크 이미지(`.dmg`, macOS 13 이상)를 받으세요. 위 화면은 `main` 브랜치 기준입니다. 마지막 배포 이후의 변경 사항은 [소스에서 빌드](#소스에서-빌드)해서 써볼 수 있습니다.

설치 파일에 아직 유료 인증서 서명이 없어서 처음 열 때 경고가 나옵니다.

- **Windows:** SmartScreen 창에서 **추가 정보 → 실행**을 누르세요.
- **macOS:** 앱을 한 번 연 뒤 **시스템 설정 → 개인정보 보호 및 보안**에서 **그래도 열기**를 누르세요.

에이전트를 쓰던 컴퓨터에서 SeeAgents를 열면 로컬 세션 기록을 읽어옵니다. 기록을 다른 폴더에 보관한다면 설정에서 경로를 추가하세요. 계정 한도는 **계정 · 한도**에서 확인합니다. Claude는 Claude Code 로그인으로, Codex는 브라우저 로그인으로 계정을 추가할 수 있습니다. Antigravity는 `agy` CLI에 로그인한 뒤 로컬 계정 찾기를 실행하세요.

## 세션 사용법

- 세션 목록에서 대화를 끌어 열린 패널 가장자리에 놓으면 화면이 분할됩니다. 모니터가 하나면 최대 8개, 두 개면 12개, 세 개 이상이면 16개까지 열 수 있습니다. 우측 상단 격자 버튼을 누르면 열린 패널이 균등하게 정렬됩니다.
- 폴더 이름 옆의 핀을 누르면 고정한 순서대로 목록 위에 표시됩니다. 폴더를 우클릭하면 숨기거나 보관할 수 있습니다. **숨긴 폴더**와 **보관함**에서 다시 표시할 수 있습니다. 폴더 안의 Codex exec 실행과 부모를 찾지 못한 하위 에이전트는 **에이전트 · CLI 실행**에 접혀 있습니다.
- 목록 왼쪽 아래의 로봇을 누르면 실행 중인 에이전트와 하위 에이전트가 보입니다. 하나를 선택하면 작업 내역이 열립니다. SeeAgents에서 실행한 세션의 승인 요청에는 앱에서 바로 응답할 수 있습니다.
- 채팅 입력창에 `/`를 치면 해당 세션에서 쓸 수 있는 명령이 뜹니다. 대화를 다른 에이전트에 넘기는 명령은 목록에 없으니 끝까지 직접 입력하세요. 현재 작업과 대기 메시지가 끝난 뒤 `/handoff claude`를 입력하면, 같은 프로젝트에서 Claude가 앞선 대화의 맥락을 받아 이어갑니다. 이전 메시지도 같은 채팅창에 남습니다.
- Claude 답변이 끝나면 다음에 보낼 만한 메시지가 입력창 위에 나타납니다. Tab을 누르거나 클릭하면 입력창에 들어가며, 고친 뒤 보내면 됩니다. **설정 → 세션 · 에이전트**에서 끌 수 있습니다.
- **계정 · 한도**에는 제공자가 알려 준 잔여 한도와 초기화 시각이 표시됩니다. **사용량**에서는 로컬 기록에 남은 토큰 수와 이를 API 요금으로 환산한 추정 비용을 볼 수 있습니다.

대화창 상단의 세션 이름이나 탭을 더블클릭하면 이름을 바꿀 수 있습니다. 새 채팅과 하위 에이전트의 기본 모델은 **설정 → 세션 · 에이전트**에서 고릅니다.

### 변경 내용 검토

![변경 전후를 나란히 보여 주는 화면에서 바뀐 줄 아래에 메모가 달려 있습니다](docs/brand/review.jpg)

패널의 **Git 변경 검토**에서 파일을 스테이징하거나 되돌리고 커밋할 수 있습니다. 줄 옆을 누르면 메모를 남깁니다. 메모는 메시지에 넣기 전까지 앱을 다시 켜거나 에이전트를 바꿔도 남아 있습니다.

### 다른 에이전트로 넘기기

![인계 창에 폴더, 브랜치, 커밋하지 않은 파일 수가 표시됩니다](docs/brand/handoff.jpg)

모델 메뉴에서 다른 에이전트를 고르면, 시작하기 전에 작업할 폴더와 브랜치, 커밋하지 않은 파일 수를 확인할 수 있습니다.

### 계정 비교

![추천 순서로 정렬된 계정과 남은 한도, 초기화 시각, 소진 예상 경고](docs/brand/accounts.jpg)

## 로컬 세션과 휴대폰 연결

설정에서 **로컬 세션 모드**를 켜면 외부 알림과 제공자 앱으로 세션 열기가 차단되고, 연결된 휴대폰에는 세션에서 `/phone`을 입력해 공유한 세션만 보입니다. 프롬프트를 보내면 에이전트가 해당 모델 제공자에게 요청하며, 회사 계정을 포함해 제공자의 기록 보관 정책이 적용됩니다. [개인정보 안내](PRIVACY.md)

휴대폰은 **모바일**에서 페어링하세요. 로컬 세션 모드에서도 연결은 유지됩니다. 신뢰할 수 있는 Wi-Fi에서 직접 연결하거나 HTTPS 릴레이를 사용할 수 있습니다. [페어링 프로토콜](docs/REMOTE-PROTOCOL.md) · [릴레이 설정](relay/README.md)

## 소스에서 빌드

Rust stable과 Node.js 22를 사용합니다. macOS에서는 Xcode 명령줄 도구, Windows에서는 MSVC 빌드 도구와 WebView2가 필요합니다.

```sh
npm ci
npm --prefix web ci
npm run tauri dev
```

설치 파일은 `npm run tauri build`로 만듭니다. 결과물은 `src-tauri/target/release/bundle/`에 생깁니다. 데모 세션으로 UI만 띄우려면 `npm --prefix web run dev:mock`을 실행하세요.

| 디렉터리 | 용도 |
| --- | --- |
| `src/` | Rust CLI, 로컬 HTTP API, 세션 기록 읽기, 계정 동기화 |
| `src-tauri/` | 데스크톱 창, 메뉴 막대, 시스템 트레이 |
| `web/` | 데스크톱과 브라우저에서 쓰는 React 화면 |
| `relay/`, `ios/`, `android/` | 휴대폰 연결용 릴레이와 모바일 클라이언트 |

저장소 루트에서 `npm --prefix web test`로 UI를, `cargo test --locked`로 백엔드를 테스트합니다. 데스크톱 셸 테스트는 `npm --prefix web run build` 후 `cargo test --locked --manifest-path src-tauri/Cargo.toml`로 실행하세요.

### CLI

`cargo build --release`로 CLI를 빌드하면 `target/release/seeagents`가 생깁니다. Windows에서는 `seeagents.exe`입니다. 실행 파일을 PATH에 추가하면 아래 명령을 쓸 수 있습니다.

```sh
seeagents status                 # 계정별 한도
seeagents cook                   # 다음에 쓸 계정 추천
seeagents usage --days 7 --json  # 최근 일주일의 토큰 사용량
```

## 배포 및 코드 서명

GitHub Actions가 태그된 커밋에서 배포용 설치 파일을 빌드합니다. 유지관리자 [parkhb1181](https://github.com/parkhb1181)이 릴리스를 검토하고 승인합니다. 현재 Windows 설치 파일은 서명되지 않았습니다. [릴리스 절차](docs/RELEASE.md) · [보안 문제 제보](SECURITY.md)

## 라이선스

SeeAgents는 MIT 라이선스로 배포합니다. 계정 추천 기능은 nocap에서, 세션 상태 판별과 대화 기록 처리 로직은 agent-board에서 가져왔습니다. [라이선스](LICENSE) · [저작권 및 출처](NOTICE)
