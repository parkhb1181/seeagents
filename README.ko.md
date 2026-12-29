<p align="center"><img src="docs/images/logo.svg" width="88" alt=""></p>

<h1 align="center">SeeAgents</h1>

<p align="center">Claude Code, Codex, Antigravity 세션을 모아서 쓰는 데스크톱 앱</p>

<p align="center"><a href="https://github.com/parkhb1181/seeagents/releases/latest"><strong>다운로드</strong></a> · <a href="docs/GUIDE.ko.md">사용법</a> · <a href="CHANGELOG.md">변경 기록</a> · <a href="README.md">English</a></p>

<p align="center">
  <a href="https://github.com/parkhb1181/seeagents/releases/latest"><img src="https://img.shields.io/github/v/release/parkhb1181/seeagents?label=release&color=B6FF00" alt="최신 릴리스"></a>
  <a href="https://github.com/parkhb1181/seeagents/releases/latest"><img src="https://img.shields.io/badge/platform-macOS%20%7C%20Windows-0969da" alt="macOS, Windows"></a>
  <a href="https://tauri.app"><img src="https://img.shields.io/badge/built%20with-Tauri%202-24C8D8?logo=tauri&logoColor=white" alt="Tauri 2로 제작"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-2da44e" alt="MIT 라이선스"></a>
</p>

<p align="center">
  <a href="https://code.claude.com/docs/en/setup"><img src="web/src/assets/providers/claude.svg" width="20" height="20" align="top" alt=""></a> <b>Claude Code</b> &nbsp;&nbsp;&nbsp;
  <a href="https://developers.openai.com/codex/cli"><img src="web/src/assets/providers/openai.svg" width="20" height="20" align="top" alt=""></a> <b>Codex</b> &nbsp;&nbsp;&nbsp;
  <a href="https://antigravity.google/docs/getting-started/?tab=cli"><img src="web/src/assets/providers/gemini.svg" width="20" height="20" align="top" alt=""></a> <b>Antigravity</b>
</p>

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/images/hero-dark.webp"><img src="docs/images/hero-light.webp" alt="세션 세 개를 나란히 연 화면. Claude Code는 명령 실행 권한을 요청했고, Codex와 Antigravity는 작업 중입니다." width="100%"></picture>
</p>

컴퓨터에 있는 Claude Code, Codex, Antigravity 세션이 목록에 나옵니다. 터미널이나 다른 앱에서 시작한 세션도 나오고, 입력을 기다리는 세션에는 표시가 붙습니다. 여러 세션을 나란히 열어 두고 이어서 쓰거나 새로 시작할 수 있습니다.

SeeAgents에서 실행 중인 세션이 권한을 요청하면 해당 패널에서 허용하거나 거부할 수 있습니다. 터미널에서 실행 중인 세션은 보통 터미널에서 답합니다.

이미 설치한 CLI와 기존 구독을 그대로 사용합니다. SeeAgents 계정은 따로 없습니다.

## 기능

<table>
<tr>
<td width="38%" valign="middle">

### 변경 내용 검토

세션 패널에서 diff를 볼 수 있습니다. 줄에 메모를 달아 두었다가 메시지 하나로 모아 에이전트에게 보내면 됩니다. 스테이징, 커밋, 푸시도 여기서 하고, <code>gh</code>가 있으면 PR도 만들 수 있습니다.

</td>
<td width="62%">
<picture><source media="(prefers-color-scheme: dark)" srcset="docs/images/review-dark.webp"><img src="docs/images/review-light.webp" alt="바뀐 줄 아래에 메모를 단 변경 내용 화면" width="100%"></picture>
</td>
</tr>
<tr>
<td width="38%" valign="middle">

### 다른 에이전트로 넘기기

모델 메뉴에서 에이전트를 고르거나 <code>/handoff claude</code>를 입력하면 같은 폴더에서 새 세션이 시작됩니다. 새 세션에는 대화 일부와 최근 수정한 파일 이름이 전달됩니다.

</td>
<td width="62%">
<picture><source media="(prefers-color-scheme: dark)" srcset="docs/images/handoff-dark.webp"><img src="docs/images/handoff-light.webp" alt="이어서 작업할 다른 에이전트가 보이는 Codex 세션의 모델 메뉴" width="100%"></picture>
</td>
</tr>
<tr>
<td width="38%" valign="middle">

### 계정별 남은 한도

계정이 여러 개면 한도가 얼마나 남았고 언제 초기화되는지 볼 수 있습니다. 먼저 쓰면 좋은 계정이 맨 위에 옵니다. 초기화 전에 한도에 도달할 것 같으면 알려 줍니다.

</td>
<td width="62%">
<picture><source media="(prefers-color-scheme: dark)" srcset="docs/images/accounts-dark.webp"><img src="docs/images/accounts-light.webp" alt="추천 순서로 정렬된 계정과 남은 한도" width="100%"></picture>
</td>
</tr>
</table>

그 밖의 기능:

- 에이전트가 입력을 기다리거나 실패하면 알림 (작업 완료 알림은 설정에서 켜기)
- 세션별 하위 에이전트 목록과 진행 상황
- Claude Code, Codex 대화 되감기와 Git 체크포인트로 파일 복원
- 지난 세션 내용 검색
- 세션 폴더에서 열리는 터미널
- 한도 확인과 작업 위임에 쓰는 [CLI](docs/GUIDE.ko.md#cli)와 MCP 서버
- 폰 브라우저로 접속 (실험 기능, [연결 방법](docs/GUIDE.ko.md#폰-연결))

화면 언어는 한국어, 영어, 일본어, 중국어 간체입니다.

## 설치

| | 다운로드 | 요구 사양 |
| --- | --- | --- |
| **macOS** | [`.dmg`](https://github.com/parkhb1181/seeagents/releases/latest) | macOS 13 이상, Apple Silicon |
| **Windows** | [`-setup.exe` 또는 `.msi`](https://github.com/parkhb1181/seeagents/releases/latest) | Windows 10 또는 11, x64 |

아래 중 하나는 설치하고 로그인해 두세요. 지난 세션을 보기만 할 때는 없어도 됩니다.

| 에이전트 | 명령어 |
| --- | --- |
| <img src="web/src/assets/providers/claude.svg" width="16" height="16" align="top" alt=""> [Claude Code](https://code.claude.com/docs/en/setup) | `claude` |
| <img src="web/src/assets/providers/openai.svg" width="16" height="16" align="top" alt=""> [Codex](https://developers.openai.com/codex/cli) | `codex` |
| <img src="web/src/assets/providers/gemini.svg" width="16" height="16" align="top" alt=""> [Antigravity CLI](https://antigravity.google/docs/getting-started/?tab=cli) | `agy` |

<details>
<summary><strong>처음 실행할 때 보안 경고가 뜨는 경우</strong></summary>

<br>

Windows 설치 파일에는 아직 코드 서명이 없고, macOS 앱은 공증을 받지 않았습니다.

- **macOS**: 경고를 닫고 **시스템 설정 → 개인정보 보호 및 보안** 아래쪽에서 **그래도 열기**를 누릅니다.
- **Windows**: **추가 정보 → 실행**을 누릅니다.

설치 파일의 SHA-256은 [릴리스](https://github.com/parkhb1181/seeagents/releases/latest)마다 적혀 있습니다. 업데이트 파일은 서명되어 있고, 앱이 서명을 확인한 뒤 설치합니다.

</details>

앱을 열면 왼쪽에 세션 목록이 나옵니다. 세션을 패널 가장자리로 끌어다 놓으면 화면이 나뉩니다.

## 개인정보

SeeAgents는 컴퓨터에 있는 세션 기록을 읽습니다. 사용 통계를 외부로 보내지 않습니다. 로그인 토큰은 발급한 서비스에만 보냅니다. 무엇을 읽고 저장하고 보내는지는 [PRIVACY.md](PRIVACY.md)에 적어 두었습니다.

> [!NOTE]
> 계정 연결은 선택 사항입니다. 하나라도 연결하면 설정에서 켜 둔 서비스의 다른 계정도 이 컴퓨터에서 찾아 추가합니다. 직접 삭제한 계정은 제외합니다. 한도를 조회할 때는 공식 앱이 쓰는 문서화되지 않은 API를 같은 클라이언트 이름으로 호출합니다. 이 API는 예고 없이 바뀔 수 있고, 이렇게 사용하는 것이 서비스 이용약관에 어긋날 수도 있습니다.

## 개발

Rust stable(1.85 이상)과 Node.js 22가 필요합니다. macOS는 Xcode 명령줄 도구, Windows는 MSVC 빌드 도구와 WebView2도 있어야 합니다. 백엔드는 Rust, 화면은 React와 TypeScript로 작성했습니다.

```sh
npm ci && npm --prefix web ci
npm run tauri dev      # 실행
npm run tauri build    # 설치 파일 만들기
```

`npm --prefix web run dev:mock`은 예제 세션으로 화면만 띄웁니다. 테스트 방법은 [사용법](docs/GUIDE.ko.md#테스트)에, 로컬 API는 [API.md](docs/API.md)에 있습니다.

버그 제보와 기능 제안은 [이슈](https://github.com/parkhb1181/seeagents/issues)에 남겨 주세요. 보안 문제는 [SECURITY.md](SECURITY.md)의 안내에 따라 제보해 주세요.

## 코드 서명 정책

릴리스는 태그한 커밋에서 GitHub Actions가 빌드하고, 메인테이너 [parkhb1181](https://github.com/parkhb1181)이 검토해 승인합니다. Windows 설치 파일은 아직 서명이 없고, macOS 앱은 공증을 받지 않았습니다. [릴리스 절차](docs/RELEASE.md)

## 라이선스

[MIT](LICENSE). nocap과 agent-board를 바탕으로 만들었습니다. 자세한 출처는 [NOTICE](NOTICE)에 있습니다.

<sub>SeeAgents는 Anthropic, OpenAI, Google과 무관합니다. 제품 이름과 로고의 권리는 각 소유자에게 있습니다. 스크린샷에는 예시 데이터를 사용했습니다.</sub>
