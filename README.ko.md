![SeeAgents](docs/brand/banner.png)

[English](README.md) · [다운로드](https://github.com/parkhb1181/seeagents/releases/latest) · [사용법](docs/GUIDE.ko.md) · [변경 기록](CHANGELOG.md)

Claude Code와 Codex, Antigravity를 여러 개 돌리면 어느 창이 내 답을 기다리는지 놓치기 쉽습니다. SeeAgents는 그 세션들을 한 창에 모아 보여 주는 데스크톱 앱입니다. 계정이 여러 개라면 어느 계정에 한도가 남았는지도 알려 줍니다.

![세션 네 개를 나란히 열고 요청을 승인한 뒤 대화를 다른 에이전트로 넘기는 화면](docs/brand/demo.gif)

## 설치

SeeAgents는 각 에이전트의 명령줄 도구를 실행합니다. [Claude Code](https://code.claude.com/docs/en/setup)(`claude`), [Codex](https://developers.openai.com/codex/cli)(`codex`), [Antigravity CLI](https://antigravity.google/docs/getting-started/?tab=cli)(`agy`) 중 하나를 먼저 설치하고 로그인해 두세요. 없어도 이미 있는 세션은 읽을 수 있습니다.

[릴리스 페이지](https://github.com/parkhb1181/seeagents/releases/latest)에서 받습니다. Windows는 x64용 `.exe`나 `.msi`, macOS는 13 이상 Apple Silicon용 `.dmg`입니다.

아직 코드 서명이 없어서 처음 한 번은 운영체제가 막습니다. 이렇게 엽니다.

- **macOS**: `.dmg`를 열어 SeeAgents를 응용 프로그램 폴더로 옮기고 실행합니다. 경고가 뜨면 닫고, **시스템 설정 → 개인정보 보호 및 보안** 아래쪽에서 **그래도 열기**를 누릅니다.
- **Windows**: 설치 파일을 실행하고, 파란 경고 창에서 **추가 정보 → 실행**을 누릅니다.

앱을 열면 컴퓨터에 남아 있는 Claude Code, Codex, Antigravity 세션이 왼쪽 목록에 나타납니다. 하나를 누르면 대화가 열리고, 아래 입력창에서 이어 쓸 수 있습니다. 새로 시작하려면 **새 세션**을 누르세요. 계정은 남은 한도를 보고 싶을 때만 연결하면 됩니다.

## 할 수 있는 일

**세션을 나란히 봅니다.** 목록에서 끌어다 놓으면 화면이 나뉩니다. 실행 중이 아닌 세션은 앱에서 메시지를 보내 바로 이어 갈 수 있습니다. 앱에서 실행한 세션이라면 권한 요청도 앱에서 답합니다. 터미널에서 실행한 세션의 권한 요청은 그 터미널에서 답합니다. Claude Code의 요청은 설정에서 켜면 연결한 폰에서도 답할 수 있습니다.

**하던 대화를 다른 에이전트에 넘깁니다.** 모델 메뉴에서 고르거나 `/handoff claude`라고 입력하세요. 작업 중에 입력하면 현재 작업이 끝난 뒤 넘어갑니다. 대화 전체를 보내지 않고 작업 폴더 경로, 처음과 최근 요청, 최근 답변, 고친 파일 이름, 실패한 도구 결과를 추려서 전달합니다.

**커밋하기 전에 변경 내용을 검토합니다.** 줄 옆에 메모를 달아 에이전트에게 한꺼번에 보낼 수 있습니다. 스테이징과 커밋도 같은 화면에서 합니다.

![바뀐 줄 아래에 메모를 단 변경 내용 화면](docs/brand/review.jpg)

**먼저 쓸 계정을 추천합니다.** 남은 한도와 초기화 시각을 보고 순서를 매깁니다. 초기화 전에 바닥날 것 같은 한도는 미리 표시합니다.

![추천 순서로 놓인 계정 목록](docs/brand/accounts.jpg)

## 계정을 연결한다면

한도를 조회할 때 SeeAgents는 공개 문서에 없는 API를 씁니다. 각 회사의 공식 앱이 쓰는 API이고, 요청도 공식 앱과 같은 클라이언트 이름으로 보냅니다. 예고 없이 막힐 수 있고 이용약관에 어긋날 수도 있으니 연결하기 전에 약관을 확인하세요. 설정에서 회사별로 끌 수 있습니다.

로그인 토큰은 컴퓨터에 저장하며, 토큰을 발급한 회사에만 보냅니다. 앱이 읽고 보내는 것은 [PRIVACY.md](PRIVACY.md)에 모두 적었습니다.

SeeAgents는 개인 프로젝트이고 Anthropic, OpenAI, Google과 관계가 없습니다.

## 폰에서 보기 (실험실)

폰으로 세션을 보고 답하는 기능은 아직 시험 중이라 꺼져 있습니다. **설정 → 실험실**에서 켜면 **폰 연결** 메뉴가 생깁니다. 컴퓨터에 무료 앱 Tailscale을 설치하면 밖에서도 접속되고, 폰은 QR만 찍으면 됩니다. 방법은 [사용법](docs/GUIDE.ko.md#폰-연결)에 있습니다.

## 직접 빌드하기

Rust stable과 Node.js 22가 필요합니다. macOS는 Xcode 명령줄 도구, Windows는 MSVC 빌드 도구와 WebView2도 있어야 합니다.

```sh
npm ci
npm --prefix web ci
npm run tauri dev     # 설치 파일은 npm run tauri build
```

화면만 고칠 때는 `npm --prefix web run dev:mock`이 빠릅니다. 가짜 세션으로 화면만 띄웁니다.

`src/`가 Rust 백엔드와 CLI, `src-tauri/`가 데스크톱 창, `web/`이 React 화면입니다. 폰 쪽 코드는 `relay/`, `ios/`, `android/`에 있습니다. 테스트 방법은 [사용법](docs/GUIDE.ko.md#테스트)에 적었습니다.

## 코드 서명 정책

배포본은 태그한 커밋에서 GitHub Actions가 빌드하고, 유지관리자 [parkhb1181](https://github.com/parkhb1181)이 검토하고 승인합니다. 지금은 Windows 설치 파일에 서명이 없고 macOS 앱은 공증을 받지 않았습니다. [릴리스 절차](docs/RELEASE.md)

## 라이선스

[MIT](LICENSE). 계정 추천은 nocap에서, 세션 상태와 대화 기록을 읽는 코드는 agent-board에서 가져와 고쳤습니다. 출처는 [NOTICE](NOTICE)에 있습니다.

버그는 [이슈](https://github.com/parkhb1181/seeagents/issues)로, 보안 문제는 [SECURITY.md](SECURITY.md)에 적은 방법으로 알려 주세요.

<sub>화면은 모두 데모 데이터입니다. 제품 이름과 로고는 각 회사의 상표입니다.</sub>
