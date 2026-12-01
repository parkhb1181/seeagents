<div align="center">

<img src="web/public/brand/seeagents-mark.svg" alt="" width="88" />

# SeeAgents

**돌리고 있는 AI 코딩 에이전트와, 그 에이전트가 띄운 하위 에이전트까지 한 창에서 봅니다.**

Windows · macOS · 한국어 · English · 日本語 · 简体中文 · [English README](README.md)

</div>

<p align="center">
  <img src="docs/screenshots/split-drag-preview.jpg" alt="왼쪽 세션 목록, 오른쪽 세션 칸, 세션을 칸 오른쪽 가장자리로 끌어 나란히 여는 모습" width="800" />
  <br />
  <sub>목록의 세션을 칸 위로 끌어 놓기: 가운데는 바꾸기, 양쪽 가장자리는 나누기. (데모 데이터)</sub>
</p>

---

터미널 하나에는 Claude Code, 다른 하나에는 Codex를 띄워 두면, 각각이 알아서 하위 에이전트를 돌립니다.
SeeAgents는 이 컴퓨터에 남는 세션 기록을 읽어서 실시간으로 보여 줍니다.

- **어떤 세션이 작업 중인지, 내 응답을 기다리는지, 실패했는지, 멈췄는지, 끝났는지** — 급한 순서대로.
- **하위 에이전트가 지금 무엇을 하는지** — 도구 사용 횟수, 건드린 파일, 경과 시간, 중복을 뺀 토큰 추정치를
  입력창 위 한 줄로 접어 두고, 필요할 때 펼쳐 봅니다.
- **분할 작업 공간** — 왼쪽 목록에서 세션을 끌어다 최대 4칸까지 틈 없이 나란히 띄웁니다.
- **Claude 같은 사이드바** — 새 세션 시작, 지난 대화 전체 내용 검색, 에이전트가 만든 파일(아티팩트), 예약 실행
  (한 번·매일·매주·몇 시간마다), 에이전트별로 설치된 스킬·플러그인 목록.
- **다음에 쓸 계정** — [nocap](https://github.com/hyukkyulee-samwon/nocap)에서 이어받은 여러 계정 한도 추천
  (5시간·주간 한도, 뱅크 리셋, 내 시간대 기준 리셋 시각).
- **표정이 있는 트레이 아이콘** — 가장 급한 상태를 표정으로 알려 줍니다: 대기, 작업 중, 응답 필요(!),
  완료(^^), 실패(××).

- **폰으로 보기** — 사이드바의 **모바일 연결**에서 QR을 찍으면 열린 페이지가 바로 연결합니다. Android는 그 페이지에서
  앱([APK](https://github.com/parkhb1181/seeagents/releases/latest/download/seeagents-android.apk), 스토어 필요 없음)을
  받고, iPhone은 홈 화면에 추가합니다. 폰에서 같은 화면으로 보고, 메시지를 보내고,
  멈추고, 자리를 비웠을 때 권한 요청에 답합니다. 같은 Wi-Fi에서는 바로, 밖에서는 직접 띄운 중계 서버(`relay/`)를
  거치며, 오가는 내용은 폰과 이 컴퓨터만 풀 수 있게 암호화됩니다. 자세한 내용: [docs/MOBILE.md](docs/MOBILE.md).

모든 데이터는 이 컴퓨터 안에만 있습니다. 기록은 읽기만 하며, 대화 내용은 밖으로 나가지 않습니다.
자세한 내용은 [PRIVACY.md](PRIVACY.md)를 보세요.

## 설치

**Releases**에서 최신 설치 파일을 받으세요.

| 플랫폼 | 파일 |
| --- | --- |
| Windows 10/11 (x64) | `SeeAgents_<버전>_x64-setup.exe` 또는 `SeeAgents_<버전>_x64_en-US.msi` |
| macOS 13+ (Apple Silicon) | `SeeAgents_<버전>_aarch64.dmg` |

처음 실행하면 이 컴퓨터에 이미 로그인된 Claude Code · Codex · Antigravity 계정을 찾아 줍니다.
계정은 각 서비스의 브라우저 로그인으로 더 추가할 수 있습니다.

## 상태를 판단하는 방법

| 상태 | 뜻 |
| --- | --- |
| 작업 중 | 세션을 쓰는 프로세스가 살아 있고 최근에 기록이 바뀜 |
| 응답 필요 | 도구 호출이 대기 중이고 에이전트 프로세스가 쉬는 중이라고 보고함 (권한 요청·질문) |
| 실패 | API 또는 실행 오류로 끝남 |
| 멈춤 | 살아 있는 프로세스도 새 기록도 30분 동안 없음 (설정에서 변경) |
| 완료 | 최종 응답을 보냄. 30분 뒤 목록에서 빠짐 (설정에서 변경) |

다른 프로그램의 권한 요청에는 SeeAgents가 대신 답할 수 없습니다. 대신 "창으로 이동"으로 그 터미널이나 앱을
앞으로 가져옵니다.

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
npm --prefix web run build
cargo build --release            # 백엔드 + CLI: ./target/release/seeagents
cargo test && (cd web && npx vitest run) && (cd src-tauri && cargo test)
```

백엔드 없이 화면만 작업할 때: `cd web && npm run dev:mock` (데모 데이터)

Windows에서는 짧은 경로에 두거나 `CARGO_TARGET_DIR`을 지정하세요(예:
`CARGO_TARGET_DIR=C:/t/seeagents npm run tauri build`). 경로가 길면 MSVC 링커가 `LNK1104`로 실패할 수
있습니다.

릴리스 방법(태그, 업데이트 서명 키, 코드 서명): [docs/RELEASE.md](docs/RELEASE.md)

## 크레딧과 라이선스

MIT. SeeAgents는 [nocap](https://github.com/hyukkyulee-samwon/nocap)(MIT)에서 출발했고 agent-board의 상태·기록
판단 로직을 옮겨 왔습니다. [NOTICE](NOTICE), [LICENSE](LICENSE)를 보세요. 보안 제보: [SECURITY.md](SECURITY.md).
