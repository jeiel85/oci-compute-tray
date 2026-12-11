//! 앱 설정(JSON 파일)과 API 개인키(Windows 자격 증명 관리자) 저장.
//! 개인키는 설정 파일·로그·IPC 응답에 절대 싣지 않는다.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::status::Expected;

/// 자격 증명 관리자의 대상 이름은 `{user}.{service}` = `api-key.oci-compute-tray`.
const KEYRING_SERVICE: &str = "oci-compute-tray";
const KEYRING_USER: &str = "api-key";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub tenancy_ocid: String,
    pub user_ocid: String,
    /// API 키 지문(`aa:bb:…` 16바이트). 키를 저장하면 키에서 계산한 값으로 채운다.
    pub fingerprint: String,
    /// 조회할 리전 식별자(예: `ap-chuncheon-1`). Always Free 자원은 홈 리전에 있다.
    pub region: String,
    pub refresh_minutes: u32,
    /// 유휴 기준(20%)에 이만큼(%p) 더한 값보다 낮으면 "근접" 경고.
    pub idle_margin_pct: f64,
    /// 실행 중이어야 하는 인스턴스. 멈추거나 사라지면 오류.
    pub expected_running: Vec<Expected>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            tenancy_ocid: String::new(),
            user_ocid: String::new(),
            fingerprint: String::new(),
            region: String::new(),
            refresh_minutes: 10,
            idle_margin_pct: 5.0,
            expected_running: Vec::new(),
        }
    }
}

fn is_ocid(s: &str, kind: &str) -> bool {
    s.starts_with(&format!("ocid1.{kind}."))
        && s.len() <= 255
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

pub fn is_fingerprint(s: &str) -> bool {
    let parts: Vec<&str> = s.split(':').collect();
    parts.len() == 16 && parts.iter().all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()))
}

pub fn is_region(s: &str) -> bool {
    !s.is_empty() && s.len() <= 40 && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && s.contains('-')
}

impl Settings {
    /// 저장 전 검사. 빈 칸은 허용하되(설정 중), 채운 값은 형식이 맞아야 한다.
    pub fn validate(&self) -> Result<(), String> {
        if !self.tenancy_ocid.is_empty() && !is_ocid(&self.tenancy_ocid, "tenancy") {
            return Err("테넌시 OCID는 'ocid1.tenancy.'로 시작해야 합니다".into());
        }
        if !self.user_ocid.is_empty() && !is_ocid(&self.user_ocid, "user") {
            return Err("사용자 OCID는 'ocid1.user.'로 시작해야 합니다".into());
        }
        if !self.fingerprint.is_empty() && !is_fingerprint(&self.fingerprint) {
            return Err("지문은 'aa:bb:…' 형식의 16바이트 16진수여야 합니다".into());
        }
        if !self.region.is_empty() && !is_region(&self.region) {
            return Err("리전은 'ap-chuncheon-1' 같은 리전 식별자여야 합니다".into());
        }
        if !(1..=1440).contains(&self.refresh_minutes) {
            return Err("새로고침 주기는 1~1440분 사이여야 합니다".into());
        }
        if !(0.0..=50.0).contains(&self.idle_margin_pct) {
            return Err("회수 위험 여유는 0~50%p 사이여야 합니다".into());
        }
        if self.expected_running.iter().any(|e| !is_ocid(&e.id, "instance")) {
            return Err("감시 대상 인스턴스 ID 형식이 잘못되었습니다".into());
        }
        Ok(())
    }

    pub fn normalized(mut self) -> Self {
        self.tenancy_ocid = self.tenancy_ocid.trim().to_string();
        self.user_ocid = self.user_ocid.trim().to_string();
        self.fingerprint = self.fingerprint.trim().to_ascii_lowercase();
        self.region = self.region.trim().to_ascii_lowercase();
        self
    }

    /// 조회에 필요한 값이 비어 있으면 그 이름들을 돌려준다.
    pub fn missing(&self) -> Vec<&'static str> {
        let mut m = Vec::new();
        if self.tenancy_ocid.is_empty() {
            m.push("테넌시 OCID");
        }
        if self.user_ocid.is_empty() {
            m.push("사용자 OCID");
        }
        if self.fingerprint.is_empty() {
            m.push("지문");
        }
        if self.region.is_empty() {
            m.push("리전");
        }
        m
    }
}

/// OCI 콘솔이 API 키를 추가한 직후 보여 주는 "구성 파일 미리보기"에서 값을 뽑는다.
/// `key_file` 같은 다른 줄은 무시한다. 비밀 값은 들어 있지 않다.
#[derive(Debug, Default, PartialEq, Serialize)]
pub struct ConfigPreview {
    pub tenancy_ocid: Option<String>,
    pub user_ocid: Option<String>,
    pub fingerprint: Option<String>,
    pub region: Option<String>,
}

pub fn parse_config_preview(text: &str) -> Result<ConfigPreview, String> {
    let mut p = ConfigPreview::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim().to_string();
        match k.trim() {
            "tenancy" => p.tenancy_ocid = Some(v),
            "user" => p.user_ocid = Some(v),
            "fingerprint" => p.fingerprint = Some(v.to_ascii_lowercase()),
            "region" => p.region = Some(v.to_ascii_lowercase()),
            _ => {}
        }
    }
    if p == ConfigPreview::default() {
        return Err("tenancy=, user=, fingerprint=, region= 줄을 찾지 못했습니다".into());
    }
    Ok(p)
}

/// 설정 파일을 읽는다. 파일이 없으면 기본값, 깨졌으면 기본값과 함께 경고 문구를 돌려준다.
pub fn load(path: &Path) -> (Settings, Option<String>) {
    match fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Settings>(&text) {
            Ok(s) if s.validate().is_ok() => (s.normalized(), None),
            Ok(_) | Err(_) => (
                Settings::default(),
                Some(format!(
                    "설정 파일({})을 읽지 못해 기본값을 씁니다. 설정을 다시 저장하면 덮어씁니다.",
                    path.display()
                )),
            ),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Settings::default(), None),
        Err(e) => (Settings::default(), Some(format!("설정 파일을 열지 못해 기본값을 씁니다: {e}"))),
    }
}

pub fn save(path: &Path, settings: &Settings) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("설정 폴더를 만들지 못했습니다: {e}"))?;
    }
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|e| format!("설정을 쓰지 못했습니다: {e}"))?;
    fs::rename(&tmp, path).map_err(|e| format!("설정을 저장하지 못했습니다: {e}"))
}

fn entry() -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER).map_err(|e| e.to_string())
}

/// 저장된 개인키(PKCS#8 DER). 자격 증명 blob 한도(2560바이트) 때문에 PEM 대신 DER로 둔다.
pub fn load_key() -> Result<Option<Zeroizing<Vec<u8>>>, String> {
    match entry()?.get_secret() {
        Ok(k) => Ok(Some(Zeroizing::new(k))),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

pub fn store_key(pkcs8_der: &[u8]) -> Result<(), String> {
    entry()?
        .set_secret(pkcs8_der)
        .map_err(|e| format!("자격 증명 관리자에 저장하지 못했습니다: {e}"))
}

pub fn delete_key() -> Result<(), String> {
    match entry()?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(format!("키를 지우지 못했습니다: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled() -> Settings {
        Settings {
            tenancy_ocid: "ocid1.tenancy.oc1..aaaaaaaabc".into(),
            user_ocid: "ocid1.user.oc1..aaaaaaaaxyz".into(),
            fingerprint: "2b:7f:ae:eb:65:d8:69:24:ce:b2:af:c3:bc:08:e4:10".into(),
            region: "ap-chuncheon-1".into(),
            ..Settings::default()
        }
    }

    #[test]
    fn defaults_are_valid_but_incomplete() {
        let d = Settings::default();
        assert!(d.validate().is_ok());
        assert_eq!(d.missing().len(), 4);
        assert!(filled().validate().is_ok());
        assert!(filled().missing().is_empty());
    }

    #[test]
    fn validation_rules() {
        let ok = filled();
        assert!(Settings { tenancy_ocid: "ocid1.user.oc1..x".into(), ..ok.clone() }.validate().is_err());
        assert!(Settings { user_ocid: "ocid1.user.oc1..x y".into(), ..ok.clone() }.validate().is_err());
        assert!(Settings { fingerprint: "2b:7f".into(), ..ok.clone() }.validate().is_err());
        assert!(Settings { region: "Seoul".into(), ..ok.clone() }.validate().is_err());
        assert!(Settings { refresh_minutes: 0, ..ok.clone() }.validate().is_err());
        assert!(Settings { idle_margin_pct: f64::NAN, ..ok.clone() }.validate().is_err());
        let bad_expected = vec![Expected { id: "../x".into(), name: "n".into() }];
        assert!(Settings { expected_running: bad_expected, ..ok.clone() }.validate().is_err());
        let s = Settings { fingerprint: " 2B:7F:AE:EB:65:D8:69:24:CE:B2:AF:C3:BC:08:E4:10 ".into(), region: " AP-CHUNCHEON-1".into(), ..ok };
        let n = s.normalized();
        assert_eq!(n.fingerprint, "2b:7f:ae:eb:65:d8:69:24:ce:b2:af:c3:bc:08:e4:10");
        assert_eq!(n.region, "ap-chuncheon-1");
        assert!(n.validate().is_ok());
    }

    #[test]
    fn config_preview_parsing() {
        let text = "[DEFAULT]\nuser=ocid1.user.oc1..aaaa\nfingerprint=2B:7F:AE:EB:65:D8:69:24:CE:B2:AF:C3:BC:08:E4:10\n\
                    tenancy=ocid1.tenancy.oc1..bbbb\nregion=ap-chuncheon-1\nkey_file=<path to your private keyfile> # TODO\n";
        let p = parse_config_preview(text).unwrap();
        assert_eq!(p.user_ocid.as_deref(), Some("ocid1.user.oc1..aaaa"));
        assert_eq!(p.tenancy_ocid.as_deref(), Some("ocid1.tenancy.oc1..bbbb"));
        assert_eq!(p.fingerprint.as_deref(), Some("2b:7f:ae:eb:65:d8:69:24:ce:b2:af:c3:bc:08:e4:10"));
        assert_eq!(p.region.as_deref(), Some("ap-chuncheon-1"));
        assert!(parse_config_preview("hello").is_err());
    }

    #[test]
    fn load_save_roundtrip_and_corruption() {
        let dir = std::env::temp_dir().join(format!("oct-test-{}", std::process::id()));
        let path = dir.join("settings.json");
        let _ = fs::remove_dir_all(&dir);

        let (s, warn) = load(&path);
        assert_eq!(s, Settings::default());
        assert!(warn.is_none(), "파일이 없으면 경고 없이 기본값");

        let custom = Settings {
            expected_running: vec![Expected { id: "ocid1.instance.oc1.ap-chuncheon-1.x".into(), name: "web".into() }],
            ..filled()
        };
        save(&path, &custom).unwrap();
        assert_eq!(load(&path), (custom, None));
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("PRIVATE"), "설정 파일에는 키가 없다");

        fs::write(&path, "{broken").unwrap();
        let (s, warn) = load(&path);
        assert_eq!(s, Settings::default());
        assert!(warn.is_some());

        fs::write(&path, r#"{"refresh_minutes": 3}"#).unwrap();
        assert_eq!(load(&path).0.refresh_minutes, 3);
        assert_eq!(load(&path).0.idle_margin_pct, 5.0);

        let _ = fs::remove_dir_all(&dir);
    }
}
