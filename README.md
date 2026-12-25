# KeyStitch Native

**한국어** · [English](./README.en.md)

```text
Ctrl ─── KeyStitch ─── ⌘
```

Windows PC와 Mac을 키보드·마우스 하나로 함께 쓰기 위한 네이티브 입력 공유 도구입니다. Rust 기반 [Lan Mouse](https://github.com/feschber/lan-mouse)를 바탕으로, Windows–Mac 환경에서 반복적으로 문제가 되는 한영 전환과 입력 호환성 문제를 해결하는 데 초점을 맞췄습니다.

[베타 설치 가이드](packaging/BETA.md) · [입력 테스트 기록](macos-vhid/README.md) · [원본과 라이선스](#원본-프로젝트와-라이선스)

## 왜 새로운 방식이 필요했나요?

Windows PC와 Mac을 네트워크로 묶어 키보드·마우스를 공유하는 소프트웨어 KVM(Barrier, Input Leap, Lan Mouse 등)은 마우스 커서는 자연스럽게 넘어가지만, **한영 전환이 계속 문제를 일으킵니다.**

- Windows에서는 키보드 배열에 따라 오른쪽 Alt와 한영 키 신호가 제각각 들어옵니다.
- macOS 쪽에서 일반 소프트웨어 이벤트(CoreGraphics)로 원격 키를 넣으면 입력 소스 전환이 안정적으로 동작하지 않는 경우가 많습니다.
- 전환 단축키를 누른 직후 바로 타이핑하면, macOS가 아직 입력 소스를 바꾸는 중이라 **첫 글자가 영문으로 새어 나옵니다.**

<kbd>r</kbd> <kbd>k</kbd> <kbd>s</kbd> <kbd>k</kbd> → 한글 두벌식 **가나** · 영문 **rksk**  
*(영문에서 한글로 전환하자마자 입력할 때 **ㄱ** 대신 **r**이 먼저 찍히는 현상)*

기존 Barrier 기반 실험([KeyStitch](https://github.com/johneybi/keystitch))이나 일반 원격 이벤트 주입만으로는 이 문제를 끝까지 잡기 어려웠습니다.

## 해결 방식: macOS Virtual HID + 20 ms 가드

키보드 입력을 기존 소프트웨어 이벤트 주입 대신 **Karabiner Virtual HID 드라이버를 통한 가상 하드웨어 키보드(`macos-vhid`)**로 전달하는 방식으로 바꿨습니다. 입력 소스 전환 자체는 macOS가 원래 방식대로 처리하게 두고, 전환 타이밍만 맞춥니다.

1. Windows에서 들어오는 한영·오른쪽 Alt 신호를 하나의 규칙으로 정리해 Mac으로 보냅니다.
2. `Fn+F19` 전환 단축키를 보낸 뒤 **20 ms**만 기다렸다가 다음 키를 Mac 가상 키보드로 전달합니다.

```mermaid
flowchart LR
    A["Windows 키보드 · 마우스"] --> B["한영 · 키 · 버튼 매핑"]
    B --> C["인증된 입력 전송"]
    C --> D["macOS Virtual HID<br/>(전환 후 20 ms 가드)"]
    D --> E["macOS 네이티브 입력"]
```

- [Windows → Mac 와이어 재생 테스트](macos-vhid/README.md#actual-windows-to-mac-wire-and-browser-result): 한영 전환 50회·입력 이벤트 450개를 돌려 **25회 모두** 기대한 문자열과 일치했습니다.
- [실물 키보드 테스트](macos-vhid/README.md#physical-windows-keyboard-and-mouse-session): Windows 키보드로 입력한 **가나abc**가 Mac의 Chrome과 Safari 모두에 오타 없이 입력됐습니다.

## 함께 해결한 기능

- **Windows 키·마우스 버튼 매핑과 상태 복구**: 키보드와 마우스 사이드 버튼(뒤로·앞으로)을 Mac에 맞게 매핑하고, 연결이 끊겼다 다시 붙어도 키가 눌린 채 남지 않도록 해제 상태를 정리합니다.
- **인증된 입력 전달과 클립보드 공유**: 기기 지문(fingerprint)으로 상대 기기를 인증해 입력을 주고받고, 텍스트와 이미지는 별도의 상호 인증 채널로 공유합니다.
- **백그라운드 자동 실행과 로컬 베타 패키징**: Windows와 macOS에서 로그인할 때 백그라운드로 자동 실행하고, 필요하면 깔끔하게 중지·해제할 수 있는 `keystitch-agent`와 설치 스크립트를 묶었습니다.

## 구조와 참고 문서

| 영역 | 코드 / 문서 |
| --- | --- |
| 입력 매핑 · 핸드오프 | [IME 리매핑](src/ime_remap.rs), [마우스 매핑](src/mouse_mapping.rs), [핸드오프 상태](src/handoff.rs) |
| macOS Virtual HID | [Virtual HID 백엔드](input-emulation/src/macos_vhid.rs), [네이티브 헬퍼](macos-vhid/helper.cpp) |
| 클립보드 | [클립보드 캡처 · 전송](src/clipboard/) |
| 두 기기 간 테스트 | [벤치마크와 실물 기기 검증 기록](macos-vhid/README.md) |
| 베타 설치 · 복구 | [개인용 베타 설치 가이드](packaging/BETA.md) |

## 테스트

Windows GNU 환경에서 라이브러리 단위 테스트 17개와 인증된 TCP·UDP 루프백 테스트 3개가 통과했습니다.

```sh
cargo test --locked --no-default-features --lib
cargo test --locked --no-default-features --lib -- --ignored --test-threads=1
```

## 현재 상태

- **버전**: `0.2.0-beta.1` (Windows 송신 → macOS 수신 개인용 베타)
- **사전 준비**: Mac에 승인된 Karabiner Virtual HID 드라이버가 필요합니다. 설정·빌드·복구 절차는 [베타 설치 가이드](packaging/BETA.md)를 참고해 주세요.
- **추후 작업**: 전용 설정 GUI, 서명된 공개 설치 파일, macOS 공증은 아직 포함되지 않았습니다.

## 원본 프로젝트와 라이선스

[Lan Mouse](https://github.com/feschber/lan-mouse)의 커밋 [`d271ff6`](https://github.com/feschber/lan-mouse/commit/d271ff63b73976a015d2c7917ef3ebf605f0d81d)에서 출발한 파생 프로젝트입니다. 원본 기능과 확장 설정 예제는 [UPSTREAM.md](UPSTREAM.md)에 남겨 두었습니다. 이전에 Barrier 기반으로 만든 [KeyStitch](https://github.com/johneybi/keystitch)는 별도 코드베이스입니다.

이 프로젝트는 원본과 동일하게 [GNU GPL-3.0-or-later](LICENSE) 라이선스를 따릅니다.
