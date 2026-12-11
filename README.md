# OCI Compute Tray

Windows 트레이에 상주하면서 내 OCI(Oracle Cloud Infrastructure) 계정의 Compute 인스턴스 상태를 보여 주는 가벼운 데스크톱 앱입니다.

- **트레이 아이콘 색**으로 전체 상태 요약: 초록(정상) · 주황(경고) · 빨강(오류) · 회색(설정 필요)
- 툴팁·트레이 메뉴 첫 줄에 한 줄 요약, 메뉴에 **지금 새로고침 / 대시보드 열기 / 종료**
- 아이콘을 왼쪽 클릭하면 대시보드 창이 열립니다. 창을 닫아도 앱은 트레이에 남습니다.
- 주기적 새로고침(기본 10분, 설정에서 1~1440분)

소개 페이지: <https://jeiel85.github.io/oci-compute-tray/>

## 설치

[최신 릴리스](https://github.com/jeiel85/oci-compute-tray/releases/latest)에서 `OCI-Compute-Tray-setup.exe`(설치 프로그램)를 받아 실행합니다.
설치 없이 쓰려면 같은 곳의 `oci-compute-tray.exe`(포터블)를 받아 실행합니다. Windows 10/11 x64, WebView2 런타임이 필요합니다(Windows 11 기본 포함).

- 코드 서명 인증서가 없어 처음 실행할 때 SmartScreen 경고가 뜰 수 있습니다. **추가 정보 → 실행**을 누릅니다.
- 받은 파일은 릴리스의 `SHA256SUMS.txt`와 비교해 확인할 수 있습니다(`Get-FileHash <파일>`).
- 설치 후 OCI 쪽 준비와 앱 입력은 아래 [OCI 콘솔에서 할 일](#oci-콘솔에서-할-일-사용자가-직접)을 따릅니다.

## 대시보드에 보이는 것

| 영역 | 내용 | 출처 API |
| --- | --- | --- |
| 요약 카드 | 인스턴스 수(실행/그 외), 감시 중인 인스턴스 실행 여부, 유휴 회수 위험 수, 실행 중 인스턴스의 24시간 평균 CPU·메모리 | 아래 전부 |
| 인스턴스 목록 | 이름, 상태(RUNNING/STOPPED 등), shape(OCPU·메모리), 가용 도메인, 컴파트먼트, 공인 IP, 최근 24시간 CPU·메모리 스파크라인(1시간 평균) | Compute `ListInstances`, `ListVnicAttachments`, `GetVnic`, Monitoring `SummarizeMetricsData` |
| 상세(펼치기) | 7일 유휴 판정(CPU 95백분위·네트워크·메모리 게이지와 기준선), 지표 기간, 대역폭·장애 도메인·생성일·사설 IP·OCID, **실행 중이어야 함** 감시 토글, 콘솔 열기 | 같음 |

조회 범위는 설정한 **리전 하나**의 테넌시 전체(접근 가능한 모든 하위 컴파트먼트 포함)입니다.
종료(TERMINATED)된 인스턴스는 목록에서 뺍니다.

### 상태 판정

| 상황 | 트레이 |
| --- | --- |
| 설정 미완료(OCID·리전·지문·개인키 중 하나라도 없음) | 회색 |
| 조회 실패(인증·네트워크·권한 오류) — 원인을 창 상단에 그대로 표시 | 빨강 |
| **실행 중이어야 함**으로 표시한 인스턴스가 STOPPED·STOPPING·TERMINATING·TERMINATED이거나 목록에서 사라짐 | 빨강 |
| 감시 인스턴스가 STARTING 등 전환 중 | 주황 |
| Always Free 인스턴스가 유휴 회수 기준을 충족하거나 근접 | 주황 |
| 그 외 | 초록 |

공인 IP는 선택 정보라, VNIC를 읽을 권한이 없으면 창에 안내만 하고 상태는 바꾸지 않습니다.

## 유휴 회수 기준

출처: Oracle Cloud Infrastructure Documentation, **Always Free Resources** › Compute › *Idle Compute Instances* ›
"Reclamation of Idle Compute Instances"
<https://docs.oracle.com/en-us/iaas/Content/FreeTier/freetier_topic-Always_Free_Resources.htm> (2026-12-11 확인)

문서 내용(요약): Always Free 컴퓨트 인스턴스는 **7일 동안** 다음이 모두 참이면 유휴로 보고 Oracle이 회수할 수 있습니다.

- CPU 사용률 **95백분위가 20% 미만**
- 네트워크 사용률 **20% 미만**
- 메모리 사용률 **20% 미만** — **A1 shape에만** 적용

문서가 밝히지 않은 부분은 이 앱이 아래처럼 해석합니다(근거는 [DECISIONS.md](DECISIONS.md) D3).

| 항목 | 이 앱의 계산 |
| --- | --- |
| 대상 | shape가 `VM.Standard.E2.1.Micro` 또는 `VM.Standard.A1.Flex`이고 RUNNING인 인스턴스 |
| CPU | `oci_computeagent` `CpuUtilization` 5분 평균값들의 7일 95백분위 |
| 네트워크 | `NetworksBytesIn`/`NetworksBytesOut`(누적 카운터)의 5분 `rate()` 7일 평균 중 큰 쪽 × 8 ÷ shape 대역폭(`networkingBandwidthInGbps`) |
| 메모리 | `MemoryUtilization` 7일 평균(A1만 판정에 사용, 다른 shape는 참고 표시) |
| 기준 충족 | 판정에 쓰는 모든 항목 < 20% → 경고 "회수 기준 충족" |
| 근접 | 모든 항목 < 20% + 여유(기본 5%p, 설정) → 경고 "회수 기준 근접" |
| 판정 보류 | CPU 지표가 없거나 6일치 미만이면 경고하지 않고 이유를 표시 |

지표는 인스턴스의 **Oracle Cloud Agent › Compute Instance Monitoring** 플러그인이 보냅니다(Oracle 제공 이미지는 기본 켜짐).
지표가 없으면 상세에 그 안내가 나옵니다.

## OCI 콘솔에서 할 일 (사용자가 직접)

이 앱은 OCI CLI 설정(`~/.oci/config`)을 읽지 않습니다. API 서명 키를 앱 설정에 직접 넣습니다.

### 1. (권장) 읽기 전용 사용자·그룹·정책 만들기

관리자 계정의 키를 그대로 써도 동작하지만, 이 앱에는 읽기 권한만 있으면 됩니다.

1. **ID 및 보안 › 도메인 › Default › 사용자** → 사용자 만들기(예: `oci-compute-tray`).
2. **그룹** → 그룹 만들기(예: `OciComputeTrayReaders`) → 위 사용자를 구성원으로 추가
3. **ID 및 보안 › 정책** → 루트 컴파트먼트에서 정책 만들기 → 수동 편집기에 아래를 붙여넣기

```text
Allow group 'Default'/'OciComputeTrayReaders' to inspect compartments in tenancy
Allow group 'Default'/'OciComputeTrayReaders' to read instances in tenancy
Allow group 'Default'/'OciComputeTrayReaders' to inspect vnic-attachments in tenancy
Allow group 'Default'/'OciComputeTrayReaders' to inspect vnics in tenancy
Allow group 'Default'/'OciComputeTrayReaders' to read metrics in tenancy
```

| 정책 | 쓰는 API | 근거(정책 참조 문서) |
| --- | --- | --- |
| `inspect compartments` | `ListCompartments` | Identity 정책 참조 |
| `read instances` | `ListInstances` | Core Services 정책 참조: `ListInstances`는 **read**(INSPECT + INSTANCE_READ)에 속합니다. `inspect instances`로는 목록을 못 읽습니다 |
| `inspect vnic-attachments` | `ListVnicAttachments` | Core Services: VNIC_ATTACHMENT_READ(inspect) |
| `inspect vnics` | `GetVnic` | Core Services: VNIC_READ(inspect) — 없으면 공인 IP만 빠집니다 |
| `read metrics` | `SummarizeMetricsData` | Monitoring 정책 참조: METRIC_INSPECT + METRIC_READ |

- 정책 참조: <https://docs.oracle.com/en-us/iaas/Content/Identity/Reference/corepolicyreference.htm>,
  <https://docs.oracle.com/en-us/iaas/Content/Identity/Reference/monitoringpolicyreference.htm>
- 아이덴티티 도메인이 없는 예전 테넌시는 `'Default'/` 없이 `Allow group OciComputeTrayReaders to ...`로 씁니다.
- `read instances`는 인스턴스 메타데이터(SSH 공개키 등)도 읽을 수 있는 권한입니다. 앱은 메타데이터를 쓰지도 표시하지도 않습니다.

### 2. API 키 만들기

1. 키를 쓸 사용자의 상세 화면(1번 사용자라면 도메인 › 사용자 › `oci-compute-tray`, 내 계정이라면 오른쪽 위 프로필 아이콘 › **내 프로필**) → **토큰 및 키** 탭 › **API 키** → **API 키 추가**
   - 콘솔 메뉴의 **시크릿 관리**(Vault)는 다른 기능이라 쓰지 않습니다. 같은 탭의 **인증 토큰**도 쓰지 않습니다.
2. **API 키 쌍 생성** → **개인 키 다운로드**(`.pem`) → **추가**
3. 나타나는 **구성 파일 미리보기**(`[DEFAULT] user=… fingerprint=… tenancy=… region=…`)를 복사해 둡니다.

### 3. 앱에 넣기

1. 트레이 아이콘 → 대시보드 → ⚙ 설정
2. **연결 정보** › "구성 파일 미리보기로 한 번에 채우기"에 3번에서 복사한 내용을 붙여넣고 **아래 칸에 채우기** → **설정 저장**
   - 리전은 인스턴스가 있는 리전(예: `ap-osaka-1`)이어야 합니다. 미리보기의 `region=`은 홈 리전이므로 다르면 직접 고칩니다. Always Free 인스턴스는 홈 리전에만 만들 수 있습니다.
3. **API 개인키**에 다운로드한 `.pem` 파일 내용 전체를 붙여넣고 **키 저장**
   - PKCS#8(`BEGIN PRIVATE KEY`, 콘솔 기본)과 PKCS#1(`BEGIN RSA PRIVATE KEY`)을 받습니다. 파일 끝의 `OCI_API_KEY` 줄은 있어도 됩니다.
   - 암호(passphrase)가 걸린 키, 2048비트 미만 키는 거부합니다.
   - 키에서 계산한 지문이 설정의 지문과 다르면 저장하지 않습니다(다른 키를 붙여넣은 실수 방지).
4. 목록에서 항상 켜져 있어야 하는 인스턴스를 펼쳐 **실행 중이어야 함**을 켭니다.

**키를 막 추가했을 때**: 새 키가 OCI 서버 전체에 퍼지기까지 몇 분 걸려, 그동안 일부 요청만 `401 NotAuthenticated`가 날 수 있습니다. 앱은 401을 3초 뒤 한 번 다시 보내며, 그래도 남으면 몇 분 뒤 새로고침합니다. 계속 401이면 OCID·지문·PC 시계를 확인합니다.

**개인키 보관**: Windows 자격 증명 관리자(대상 이름 `api-key.oci-compute-tray`)에만 PKCS#8 DER로 저장합니다.
설정 파일·로그·화면·명령줄에는 나타나지 않으며, 설정에서 삭제할 수 있습니다. 다운로드한 `.pem` 파일은 앱에 넣은 뒤 지우거나 안전한 곳에 옮겨 두세요.

## 빌드 · 실행

필요: Rust(stable, MSVC), Node.js(Tauri CLI용), WebView2 런타임(Windows 11 기본 포함)

```powershell
npm install
npm run build        # = tauri build --no-bundle → src-tauri\target\release\oci-compute-tray.exe
npm run dev          # 개발 실행
cd src-tauri; cargo test   # 단위 테스트(네트워크 없이)
```

설치 프로그램(NSIS)이 필요하면 `npx tauri build`(번들 포함)를 씁니다.

**릴리스**: `package.json`·`src-tauri/Cargo.toml`·`src-tauri/tauri.conf.json`의 버전을 함께 올리고 `CHANGELOG.md`에 `## vX.Y.Z` 절을 쓴 뒤
`vX.Y.Z` 태그를 푸시하면 `.github/workflows/release.yml`이 테스트 → 설치 프로그램·포터블 exe 빌드 → GitHub 릴리스를 만듭니다.
소개 페이지(`docs/`)는 GitHub Pages(main 브랜치 `/docs`)로 배포됩니다. 아이콘 원본은 `assets/make-icon.ps1`로 그리고
`npx tauri icon assets/icon-source.png -o src-tauri/icons`로 크기별 파일을 만듭니다.

- 설정 파일: `%APPDATA%\com.jeiel85.ocicomputetray\settings.json` (OCID·리전·지문·감시 목록 — 비밀 값 없음)
- Windows 시작 시 자동 실행: 설정의 스위치로 켭니다(기본 꺼짐).
- 앱은 하나만 실행됩니다. 이미 실행 중일 때 다시 실행하면 기존 창이 열립니다.
- 상용 리전(realm `oc1`, `*.oraclecloud.com`)만 지원합니다.

## 아키텍처

**패턴: 계층형 MVC 변형** — 같은 성격의 cloudflare-workers-tray 앱 뼈대(트레이 셸·설정·자격 증명·새로고침 루프)를 그대로 씁니다.
화면이 하나이고 상태가 "주기적으로 새로 만든 스냅숏 하나"라서 MVVM 바인딩이나 Clean Architecture의 포트·어댑터 계층은
얻는 것보다 비용이 큽니다. 대신 **I/O와 판단 로직을 분리**해 서명·응답 파싱·상태 판정은 네트워크·Tauri 없이 단위 테스트합니다.

```
ui/ (View)          ── IPC invoke / "snapshot" 이벤트 ──  src-tauri/src/lib.rs (Controller)
tray.rs (View)      ◀─ 상태 반영 ───────────────────────┘     │
                                                              ├─ oci/mod.rs     (데이터 접근: HTTP·페이지네이션)
                                                              ├─ oci/signer.rs  (요청 서명·키 처리, 순수)
                                                              ├─ oci/model.rs   (응답 타입·파서, 순수)
                                                              ├─ status.rs      (Model: 유휴 판정·상태·스냅숏, 순수)
                                                              └─ settings.rs    (설정 파일·자격 증명 관리자)
```

| 모듈 | 책임 |
| --- | --- |
| `src-tauri/src/oci/signer.rs` | OCI HTTP Signature(서명 문자열·`Authorization` 헤더), PEM 개인키 읽기·검증·지문 계산. 개인키를 들고 있어 `Debug` 미구현, 오류 문구에 키 내용을 싣지 않음 |
| `src-tauri/src/oci/model.rs` | 응답 타입과 `(HTTP 상태, 본문) → 결과` 순수 파서. 인증(401)/권한(404 NotAuthorizedOrNotFound)/한도(429)/기타 오류 분류, 지표를 인스턴스별 시계열로 묶기 |
| `src-tauri/src/oci/mod.rs` | Identity·Compute·Monitoring REST 호출만 담당. 서명 헤더 부착, `opc-next-page` 페이지네이션, 429 재시도(최대 3회), 401 재시도(3초 뒤 1회 — 새 키가 OCI에 퍼지는 동안 일부 요청만 401이 나는 것을 흡수) |
| `src-tauri/src/status.rs` | 원자료를 화면용 `Snapshot`으로 집계: 7일 유휴 판정, 감시 인스턴스 판정, 24시간 시간별 버킷, 요약 문구·툴팁 |
| `src-tauri/src/settings.rs` | 설정 JSON 읽기/검증/원자적 저장, 구성 파일 미리보기 파싱, 개인키의 자격 증명 관리자 저장·삭제 |
| `src-tauri/src/tray.rs` | 트레이 아이콘(상태 색을 코드로 그림)·메뉴·툴팁 |
| `src-tauri/src/lib.rs` | 앱 조립: 공유 상태, 새로고침 루프(주기 + 수동 깨우기), 조회 순서, IPC 명령, 창 닫기→숨기기, 링크 열기(정해진 형태만) |
| `ui/` | 프레임워크 없는 HTML/CSS/JS 대시보드. 받은 스냅숏을 그리기만 하고 판단하지 않음. 라이트/다크 자동 |

데이터 흐름(새로고침 1회):
1. `ListCompartments`(테넌시 하위 전체) → 루트 + 하위 컴파트먼트마다 `ListInstances`를 동시에
2. 같은 시각에 `SummarizeMetricsData` 4회(CPU·메모리·네트워크 수신·송신, 테넌시 전체 `compartmentIdInSubtree=true`, 최근 7일, 5분 해상도)
3. 실행 중 인스턴스가 있으면 `ListVnicAttachments` → `GetVnic`(주 VNIC의 공인 IP)
4. `status::build_snapshot`이 판정 → `lib.rs`가 트레이와 창에 같은 스냅숏을 전달

설계 결정(SDK 미사용 이유 등)은 [DECISIONS.md](DECISIONS.md)에 있습니다.

## 라이선스

[MIT](LICENSE)
