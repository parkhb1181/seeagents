# SeeAgents 안드로이드 앱

중계 서버가 제공하는 폰 웹 앱(`https://<relayHost>/`)을 **Trusted Web Activity(TWA)**로 감싼 앱입니다.
앱을 열면 Chrome이 주소창 없이 전체 화면으로 띄우고, 웹 푸시·저장소·서비스 워커는 Chrome과 똑같이 동작합니다.
Chrome이 없는 기기에서는 WebView로 대신 엽니다. 화면과 기능은 모두 웹 앱에 있으므로, 웹 앱을 고치면 앱을 다시
빌드하지 않아도 바로 반영됩니다.

- 데스크톱 QR(`https://<relayHost>/#p=…`)을 폰 카메라로 찍으면 이 앱이 열리며 바로 페어링됩니다.
- "알림 켜기"를 누르면 안드로이드 알림 권한을 묻고, 에이전트가 기다릴 때 푸시가 옵니다.
- 권한 요청(허용/거절)은 앱 맨 위에 뜹니다.

## 빌드

필요한 것: JDK 17(`brew install openjdk@17`), Android SDK(platform 36, build-tools).
`local.properties`에 `sdk.dir=/Users/<you>/Library/Android/sdk`를 둡니다(git에 넣지 않음).

```bash
cd android
export JAVA_HOME=/opt/homebrew/opt/openjdk@17/libexec/openjdk.jdk/Contents/Home
./gradlew assembleDebug                         # app/build/outputs/apk/debug/app-debug.apk
./gradlew assembleDebug -PrelayHost=relay.example.com   # 다른 중계 서버
```

## 중계 서버 쪽: assetlinks.json

주소창 없는 전체 화면은 Chrome이 `https://<relayHost>/.well-known/assetlinks.json`에서 이 앱의 서명을 확인해야
켜집니다(확인 전이나 실패 시에는 위에 주소 줄이 보입니다). 앱을 서명한 인증서의 SHA-256을 넣으세요.

```bash
keytool -list -v -keystore ~/.android/debug.keystore -storepass android -alias androiddebugkey | grep SHA256
```

```json
[{"relation":["delegate_permission/common.handle_all_urls"],
  "target":{"namespace":"android_app","package_name":"com.seeagents.phone",
            "sha256_cert_fingerprints":["<디버그 키 SHA256>","<릴리스 키 SHA256>"]}}]
```

Docker로 띄운 중계 서버라면(`--static-dir /web` 필요, `relay/README.md` 참고) 이 파일이 든 폴더를 `/web/.well-known`에 읽기 전용으로 붙입니다:
`-v /srv/seeagents-relay/well-known:/web/.well-known:ro`.
Play 스토어에 올릴 때는 **Play App Signing 키**의 SHA-256(Play Console → 앱 무결성)도 넣어야 합니다.

## 릴리스 서명

`android/keystore.properties`(git에 넣지 않음)가 있으면 릴리스 빌드에 그 키로 서명합니다.

```properties
storeFile=seeagents-release.jks
storePassword=...
keyAlias=seeagents
keyPassword=...
```

```bash
keytool -genkeypair -v -keystore seeagents-release.jks -alias seeagents -keyalg RSA -keysize 2048 -validity 10000
./gradlew bundleRelease     # Play 스토어용 app/build/outputs/bundle/release/app-release.aab
./gradlew assembleRelease   # 직접 설치용 APK
```

키와 비밀번호를 잃으면 같은 앱으로 업데이트할 수 없으니 따로 보관하세요.
이 저장소 주인의 릴리스 키(`android/seeagents-release.jks`, SHA-256 `46:B9:02:…:08:43`)는 이미 만들어져 있고
`relay.fcdetox.com`의 `assetlinks.json`에 등록돼 있습니다. 두 파일(`.jks`, `keystore.properties`)은 git에 없으니
다른 곳에도 백업해 두세요.

## iOS

iOS에는 TWA가 없습니다. 아이폰에서는 Safari로 QR 주소를 열고 공유 → **홈 화면에 추가**하면 같은 앱(PWA)이 되고,
iOS 16.4 이상에서는 웹 푸시도 받습니다. 앱스토어용 앱은 전체 Xcode와 Apple 개발자 계정이 필요합니다.
