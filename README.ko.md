# KeyStitch Native

[English](./README.md) · **한국어**

```text
Ctrl ─── KeyStitch ─── ⌘
```

**키보드 하나로 두 대를 씁니다.**

> Windows PC의 키보드와 마우스, 클립보드를 Mac에서도 함께 씁니다.

[베타 설치](packaging/BETA.md) · [입력 테스트](macos-vhid/README.md) · [원본 프로젝트와 라이선스](#원본-프로젝트와-라이선스)

## 첫 글자

Mac에서 똑같은 키 네 개를 눌러도 입력 언어에 따라 결과가 달라집니다.

<kbd>r</kbd> <kbd>k</kbd> <kbd>s</kbd> <kbd>k</kbd>  →  한글 두벌식에서는 **가나**  ·  영문에서는 **rksk**

영문에서 한글로 전환하자마자 입력하면 **ㄱ** 대신 **r**이 찍힐 때가 있습니다.

> 단축키에서 손을 뗀 뒤에도 macOS는 여전히 입력 언어를 전환하고 있었습니다.

## 20 ms의 기다림

`Fn+F19` 단축키를 쓰는 설정에서는 Fn 키를 놓은 뒤 KeyStitch가 **20 ms** 기다렸다가 다음 키를 Mac의 가상 키보드로 보냅니다.

[Windows에서 Mac으로 입력을 재생한 실험](macos-vhid/README.md#actual-windows-to-mac-wire-and-browser-result)에서 입력 언어를 50번 전환하며 입력 이벤트 450개를 보냈습니다. **25회 모두** 예상한 문자열과 일치했습니다.

별도로 진행한 [실물 키보드 테스트](macos-vhid/README.md#physical-windows-keyboard-and-mouse-session)에서도 Windows 키보드로 입력한 **가나abc**가 Mac의 두 브라우저(Chrome, Safari)에 그대로 나타났습니다.

## 키 입력이 두 운영체제를 거치는 과정

```mermaid
flowchart LR
    A["Windows 키보드와 마우스"] --> B["입력기와 키 매핑"]
    B --> C["인증된 입력 전달"]
    C --> D["macOS Virtual HID"]
    D --> E["기본 키보드·포인터 이벤트"]
```

## 직접 구현한 부분

- macOS 가상 HID 키보드에서 입력 소스를 명시적으로 전환하고, 측정한 전환 시간에 맞춰 첫 키를 잠시 보류합니다.
- Windows에서 여러 형태로 들어오는 한영 키 신호를 통일하고 키보드와 마우스 버튼을 매핑했습니다. 재연결 시 눌린 키와 버튼의 해제 상태도 일관되게 처리합니다.
- 입력을 넘겨줄 때 상대 기기를 인증합니다. 클립보드는 양쪽이 서로 인증하는 별도 채널로 새 텍스트와 이미지를 전송합니다.
- Windows와 macOS에서 로그인 시 실행하고 필요하면 해제할 수 있는 에이전트와 로컬 베타 패키지를 만들었습니다.

## 구조와 검증 자료

| 영역 | 구현과 검증 |
| --- | --- |
| 입력 매핑 | [입력기 키 변환](src/ime_remap.rs), [마우스 매핑](src/mouse_mapping.rs), [입력 전달 상태](src/handoff.rs) |
| macOS 입력 | [가상 HID 백엔드](input-emulation/src/macos_vhid.rs), [네이티브 헬퍼](macos-vhid/helper.cpp) |
| 클립보드 | [클립보드 캡처와 전송](src/clipboard/) |
| 두 기기 간 검증 | [벤치마크와 Windows → Mac 실물 기기 테스트](macos-vhid/README.md) |
| 베타 설치 | [개인용 베타 설치와 복구](packaging/BETA.md) |

각 기록에는 해당 소스 버전에서 확인한 가상 HID 키보드와 입력기 처리 과정, 인증된 입력 이벤트 재생 결과, 실제 키보드·마우스 테스트가 담겨 있습니다.

## 소스 코드 검증

Windows GNU 환경에서 베타 소스를 새로 체크아웃해 라이브러리 단위 테스트 17개와 인증된 TCP·UDP 루프백 테스트 3개를 통과했습니다. 루프백 테스트는 합성 이벤트와 모의 입력 장치를 사용하며 시스템 클립보드에 접근하지 않습니다.

```text
test result: ok. 17 passed; 0 failed; 3 ignored
test result: ok. 3 passed; 0 failed; 0 ignored
```

전용 설정 GUI는 아직 제공하지 않습니다. 현재 베타의 동작은 네이티브 입력 처리 코드, 소스 테스트, 두 기기에서 수행한 실물 입력 실험 기록으로 확인할 수 있습니다.

```sh
cargo test --locked --no-default-features --lib
cargo test --locked --no-default-features --lib -- --ignored --test-threads=1
```

## 현재 상태

소스 버전은 **0.2.0-beta.1**입니다. 개인용 베타에서는 Windows가 입력을 보내고 macOS가 받습니다. Mac에서는 Karabiner Virtual HID 드라이버를 승인해야 합니다. 로컬 패키지는 평가용입니다. 서명한 공개 설치 프로그램, macOS 공증, 그래픽 설정 화면과 무인 배포는 향후 과제입니다.

설정, 네이티브 빌드, 이전 상태로 복구하는 절차는 [베타 안내서](packaging/BETA.md)에 있습니다. 이 버전에는 공개 설치 프로그램이 포함되어 있지 않습니다.

## 원본 프로젝트와 라이선스

KeyStitch Native는 Windows와 Mac을 오가며 안정적으로 입력할 수 있도록 [Lan Mouse](https://github.com/feschber/lan-mouse)를 기반으로 개발한 GPL-3.0-or-later 파생 프로젝트입니다. 저장소에는 원본 이력과 이후 KeyStitch 작업 이력을 보존했습니다. 이전에 Barrier 기반으로 만든 KeyStitch는 별도의 코드베이스입니다.

- [Lan Mouse](https://github.com/feschber/lan-mouse) 기준 커밋 [`d271ff6`](https://github.com/feschber/lan-mouse/commit/d271ff63b73976a015d2c7917ef3ebf605f0d81d)에서 출발했습니다.
- [원본 Lan Mouse 문서](UPSTREAM.md)에는 원본의 기능과 이 프로젝트에서 확장한 설정 예제가 있습니다.
- 소스 매니페스트에 명시된 라이선스는 [GPL-3.0-or-later](LICENSE)입니다.
