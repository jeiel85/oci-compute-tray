//! OCI API 요청 서명(HTTP Signature, draft-cavage 기반 OCI 변형)과 API 키 처리.
//! 네트워크와 무관한 순수 로직이라 단위 테스트로 검증한다.
//!
//! 규격: <https://docs.oracle.com/en-us/iaas/Content/API/Concepts/signingrequests.htm>
//! - GET/DELETE: `(request-target) host date`(본 구현은 `date`를 맨 앞에 둔 문서 예시 순서)
//! - POST/PUT: 위에 더해 `x-content-sha256 content-type content-length`
//! - 서명: RSA-SHA256(PKCS#1 v1.5) → base64
//!
//! 개인키 값은 어떤 오류 문구·로그에도 싣지 않는다.

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use md5::Md5;
use rsa::pkcs1::DecodeRsaPrivateKey as _;
use rsa::pkcs8::{DecodePrivateKey as _, EncodePrivateKey as _, EncodePublicKey as _};
use rsa::signature::{SignatureEncoding as _, Signer as _};
use rsa::traits::PublicKeyParts as _;
use rsa::PrivateKey;
use sha2::{Digest as _, Sha256};
use zeroize::Zeroizing;

/// 서명에 쓸 키와 keyId. 개인키를 들고 있으므로 `Debug`를 구현하지 않는다.
pub struct RequestSigner {
    key_id: String,
    signing_key: rsa::pkcs1v15::SigningKey<Sha256>,
}

/// 서명된 요청에 붙일 헤더 값.
pub struct SignedHeaders {
    pub date: String,
    pub authorization: String,
    /// 본문이 있는 요청에만 채운다.
    pub content_sha256: Option<String>,
}

/// 들여온 API 개인키. DER(PKCS#8)로 정규화해 자격 증명 관리자에 저장한다.
pub struct ImportedKey {
    pub pkcs8_der: Zeroizing<Vec<u8>>,
    pub fingerprint: String,
}

pub fn key_id(tenancy: &str, user: &str, fingerprint: &str) -> String {
    format!("{tenancy}/{user}/{fingerprint}")
}

/// HTTP 날짜 형식(RFC 7231 IMF-fixdate), 예: `Thu, 05 Jan 2014 21:31:40 GMT`.
pub fn http_date(t: chrono::DateTime<chrono::Utc>) -> String {
    t.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

pub fn content_sha256(body: &[u8]) -> String {
    B64.encode(Sha256::digest(body))
}

/// 서명 문자열과 `headers="..."` 목록을 만든다. `path_and_query`는 이미 RFC 3986으로 인코딩된 값이어야 한다.
pub fn signing_string(
    method: &str,
    host: &str,
    path_and_query: &str,
    date: &str,
    body: Option<(&str, usize, &str)>,
) -> (String, &'static str) {
    let method = method.to_ascii_lowercase();
    let mut s = format!("date: {date}\n(request-target): {method} {path_and_query}\nhost: {host}");
    match body {
        None => (s, "date (request-target) host"),
        Some((sha, len, content_type)) => {
            s.push_str(&format!("\ncontent-length: {len}\ncontent-type: {content_type}\nx-content-sha256: {sha}"));
            (s, "date (request-target) host content-length content-type x-content-sha256")
        }
    }
}

impl RequestSigner {
    pub fn from_pkcs8_der(der: &[u8], key_id: String) -> Result<Self, String> {
        let key = PrivateKey::from_pkcs8_der(der).map_err(|_| "저장된 개인키를 해석하지 못했습니다".to_string())?;
        Ok(Self { key_id, signing_key: rsa::pkcs1v15::SigningKey::<Sha256>::new(key) })
    }

    pub fn sign_raw(&self, data: &str) -> String {
        B64.encode(self.signing_key.sign(data.as_bytes()).to_bytes())
    }

    /// 요청 하나에 붙일 서명 헤더를 만든다. `body`는 POST 본문(JSON).
    pub fn sign(
        &self,
        method: &str,
        host: &str,
        path_and_query: &str,
        date: &str,
        body: Option<&[u8]>,
    ) -> SignedHeaders {
        let sha = body.map(content_sha256);
        let body_meta = body.zip(sha.as_deref()).map(|(b, s)| (s, b.len(), "application/json"));
        let (string, headers) = signing_string(method, host, path_and_query, date, body_meta);
        let signature = self.sign_raw(&string);
        let authorization = format!(
            "Signature version=\"1\",keyId=\"{}\",algorithm=\"rsa-sha256\",headers=\"{headers}\",signature=\"{signature}\"",
            self.key_id
        );
        SignedHeaders { date: date.to_string(), authorization, content_sha256: sha }
    }
}

/// 붙여넣은 PEM에서 첫 키 블록을 꺼낸다. OCI 콘솔이 내려 주는 키 파일은 END 줄 뒤에
/// `OCI_API_KEY` 같은 꼬리 문구가 붙어 있으므로, BEGIN~END 사이만 읽는다.
fn pem_block(text: &str) -> Option<(String, Zeroizing<Vec<u8>>)> {
    let begin = text.find("-----BEGIN ")?;
    let rest = &text[begin + 11..];
    let label_end = rest.find("-----")?;
    let label = rest[..label_end].trim().to_string();
    let body_start = &rest[label_end + 5..];
    let end_marker = format!("-----END {label}-----");
    let end = body_start.find(&end_marker)?;
    let body = &body_start[..end];
    // 암호화된 PKCS#1 PEM(Proc-Type 헤더)은 본문에 ':'가 들어간 헤더 줄이 있다.
    if body.contains("Proc-Type:") || body.contains("DEK-Info:") {
        return Some((format!("{label} (ENCRYPTED)"), Zeroizing::new(Vec::new())));
    }
    let b64: Zeroizing<String> = Zeroizing::new(body.chars().filter(|c| !c.is_whitespace()).collect());
    let der = B64.decode(b64.as_bytes()).ok()?;
    Some((label, Zeroizing::new(der)))
}

/// 공개키 지문: SubjectPublicKeyInfo DER의 MD5를 콜론으로 구분한 소문자 16진수.
fn fingerprint_of(key: &PrivateKey) -> Result<String, String> {
    let der = key
        .to_public_key()
        .to_public_key_der()
        .map_err(|_| "공개키를 만들지 못했습니다".to_string())?;
    let digest = Md5::digest(der.as_bytes());
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":"))
}

/// PEM 개인키를 읽어 검증하고 PKCS#8 DER과 지문을 돌려준다.
/// PKCS#8(`BEGIN PRIVATE KEY`, OCI 콘솔 기본)과 PKCS#1(`BEGIN RSA PRIVATE KEY`)을 받는다.
pub fn import_private_key(pem: &str) -> Result<ImportedKey, String> {
    let (label, der) = pem_block(pem).ok_or_else(|| {
        "PEM 개인키를 찾지 못했습니다. '-----BEGIN PRIVATE KEY-----'부터 '-----END PRIVATE KEY-----'까지 모두 붙여넣으세요"
            .to_string()
    })?;
    let key = match label.as_str() {
        "PRIVATE KEY" => PrivateKey::from_pkcs8_der(&der).map_err(|_| "PKCS#8 개인키를 해석하지 못했습니다(RSA 키인지 확인)".to_string())?,
        "RSA PRIVATE KEY" => PrivateKey::from_pkcs1_der(&der).map_err(|_| "PKCS#1 RSA 개인키를 해석하지 못했습니다".to_string())?,
        l if l.contains("ENCRYPTED") => {
            return Err("암호(passphrase)가 걸린 키는 지원하지 않습니다. 암호 없는 키를 쓰세요".into())
        }
        "PUBLIC KEY" => return Err("공개키입니다. 개인키(private key) 파일 내용을 붙여넣으세요".into()),
        _ => return Err(format!("지원하지 않는 PEM 형식입니다({label}). RSA 개인키를 붙여넣으세요")),
    };
    let bits = key.size() * 8;
    if bits < 2048 {
        return Err(format!("RSA 키 길이가 {bits}비트입니다. OCI는 2048비트 이상을 요구합니다"));
    }
    let fingerprint = fingerprint_of(&key)?;
    let doc = key.to_pkcs8_der().map_err(|_| "개인키를 정규화하지 못했습니다".to_string())?;
    Ok(ImportedKey { pkcs8_der: Zeroizing::new(doc.as_bytes().to_vec()), fingerprint })
}

/// 저장된 DER에서 지문만 다시 계산한다(설정 화면 표시·불일치 검사용).
pub fn fingerprint_of_der(der: &[u8]) -> Result<String, String> {
    let key = PrivateKey::from_pkcs8_der(der).map_err(|_| "저장된 개인키를 해석하지 못했습니다".to_string())?;
    fingerprint_of(&key)
}

/// RFC 3986 unreserved 문자 외에는 퍼센트 인코딩한다(쿼리 값용).
pub fn encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use rsa::pkcs1v15::{Signature, VerifyingKey};
    use rsa::signature::Verifier as _;

    /// 서명 문서에 실린 예제 키(1024비트, 공개된 테스트 전용 값).
    pub const DOC_KEY_PKCS1: &str = "-----BEGIN RSA PRIVATE KEY-----
MIICXgIBAAKBgQDCFENGw33yGihy92pDjZQhl0C36rPJj+CvfSC8+q28hxA161QF
NUd13wuCTUcq0Qd2qsBe/2hFyc2DCJJg0h1L78+6Z4UMR7EOcpfdUE9Hf3m/hs+F
UR45uBJeDK1HSFHD8bHKD6kv8FPGfJTotc+2xjJwoYi+1hqp1fIekaxsyQIDAQAB
AoGBAJR8ZkCUvx5kzv+utdl7T5MnordT1TvoXXJGXK7ZZ+UuvMNUCdN2QPc4sBiA
QWvLw1cSKt5DsKZ8UETpYPy8pPYnnDEz2dDYiaew9+xEpubyeW2oH4Zx71wqBtOK
kqwrXa/pzdpiucRRjk6vE6YY7EBBs/g7uanVpGibOVAEsqH1AkEA7DkjVH28WDUg
f1nqvfn2Kj6CT7nIcE3jGJsZZ7zlZmBmHFDONMLUrXR/Zm3pR5m0tCmBqa5RK95u
412jt1dPIwJBANJT3v8pnkth48bQo/fKel6uEYyboRtA5/uHuHkZ6FQF7OUkGogc
mSJluOdc5t6hI1VsLn0QZEjQZMEOWr+wKSMCQQCC4kXJEsHAve77oP6HtG/IiEn7
kpyUXRNvFsDE0czpJJBvL/aRFUJxuRK91jhjC68sA7NsKMGg5OXb5I5Jj36xAkEA
gIT7aFOYBFwGgQAQkWNKLvySgKbAZRTeLBacpHMuQdl1DfdntvAyqpAZ0lY0RKmW
G6aFKaqQfOXKCyWoUiVknQJAXrlgySFci/2ueKlIE1QqIiLSZ8V8OlpFLRnb1pzI
7U1yQXnTAEFYM560yJlzUpOb1V4cScGd365tiSMvxLOvTA==
-----END RSA PRIVATE KEY-----";

    /// 문서 예제 GET 요청의 서명 문자열(문서에서 줄바꿈 래핑만 걷어 냄).
    const DOC_GET_PATH: &str = "/20160918/instances?availabilityDomain=Pjwf%3A%20PHX-AD-1&compartmentId=ocid1.compartment.oc1..aaaaaaaam3we6vgnherjq5q2idnccdflvjsnog7mlr6rtdb25gilchfeyjxa&displayName=TeamXInstances&volumeId=ocid1.volume.oc1.phx.abyhqljrgvttnlx73nmrwfaux7kcvzfs3s66izvxf2h4lgvyndsdsnoiwr5q";
    const DOC_DATE: &str = "Thu, 05 Jan 2014 21:31:40 GMT";

    fn doc_key() -> PrivateKey {
        let (_, der) = pem_block(DOC_KEY_PKCS1).unwrap();
        PrivateKey::from_pkcs1_der(&der).unwrap()
    }

    /// 문서 예제 키(1024비트)로 서명기를 만든다. 실제 앱은 2048비트 미만을 거부하므로 테스트에서만 우회한다.
    fn doc_signer() -> RequestSigner {
        let der = doc_key().to_pkcs8_der().unwrap();
        RequestSigner::from_pkcs8_der(der.as_bytes(), "ocid1.tenancy.oc1..t/ocid1.user.oc1..u/aa:bb".into()).unwrap()
    }

    #[test]
    fn get_signing_string_matches_doc_example() {
        let (s, headers) = signing_string("GET", "iaas.us-phoenix-1.oraclecloud.com", DOC_GET_PATH, DOC_DATE, None);
        let expected = format!(
            "date: {DOC_DATE}\n(request-target): get {DOC_GET_PATH}\nhost: iaas.us-phoenix-1.oraclecloud.com"
        );
        assert_eq!(s, expected);
        assert_eq!(headers, "date (request-target) host");
    }

    #[test]
    fn post_signing_string_has_body_headers_in_declared_order() {
        let (s, headers) = signing_string(
            "POST",
            "iaas.us-phoenix-1.oraclecloud.com",
            "/20160918/volumeAttachments",
            DOC_DATE,
            Some(("V9Z20UJTvkvpJ50flBzKE32+6m2zJjweHpDMX/U4Uy0=", 316, "application/json")),
        );
        assert_eq!(
            s,
            "date: Thu, 05 Jan 2014 21:31:40 GMT\n(request-target): post /20160918/volumeAttachments\n\
             host: iaas.us-phoenix-1.oraclecloud.com\ncontent-length: 316\ncontent-type: application/json\n\
             x-content-sha256: V9Z20UJTvkvpJ50flBzKE32+6m2zJjweHpDMX/U4Uy0="
        );
        // headers 목록 순서와 서명 문자열 줄 순서가 같아야 한다.
        let order: Vec<&str> = s.lines().map(|l| l.split(": ").next().unwrap()).collect();
        assert_eq!(order.join(" "), headers);
    }

    #[test]
    fn signature_matches_openssl_known_answer() {
        // 기대값은 `openssl dgst -sha256 -sign doc_key.pem`으로 같은 서명 문자열을 서명해 얻었다.
        let (s, _) = signing_string("GET", "iaas.us-phoenix-1.oraclecloud.com", DOC_GET_PATH, DOC_DATE, None);
        assert_eq!(doc_signer().sign_raw(&s), OPENSSL_GET_SIGNATURE);
    }

    pub const OPENSSL_GET_SIGNATURE: &str = include_str!("testdata/doc_get_signature.txt");

    #[test]
    fn signature_verifies_and_header_is_well_formed() {
        let signer = doc_signer();
        let body = br#"{"a":1}"#;
        let h = signer.sign("POST", "telemetry.ap-chuncheon-1.oraclecloud.com", "/20180401/x?y=1", DOC_DATE, Some(body));
        assert_eq!(h.content_sha256.as_deref(), Some(content_sha256(body).as_str()));
        assert!(h.authorization.starts_with("Signature version=\"1\",keyId=\"ocid1.tenancy.oc1..t/ocid1.user.oc1..u/aa:bb\",algorithm=\"rsa-sha256\",headers=\"date (request-target) host content-length content-type x-content-sha256\",signature=\""));
        let sig_b64 = h.authorization.rsplit("signature=\"").next().unwrap().trim_end_matches('"');
        let sig = Signature::try_from(B64.decode(sig_b64).unwrap().as_slice()).unwrap();
        let (s, _) = signing_string(
            "POST",
            "telemetry.ap-chuncheon-1.oraclecloud.com",
            "/20180401/x?y=1",
            DOC_DATE,
            Some((&content_sha256(body), body.len(), "application/json")),
        );
        let public = doc_key().to_public_key();
        VerifyingKey::<Sha256>::new(public).verify(s.as_bytes(), &sig).unwrap();
    }

    #[test]
    fn content_sha256_of_empty_body() {
        assert_eq!(content_sha256(b""), "47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=");
    }

    #[test]
    fn http_date_format() {
        let t = chrono::DateTime::parse_from_rfc3339("2014-01-05T21:31:40Z").unwrap().with_timezone(&chrono::Utc);
        // 문서 예시 "Thu, 05 Jan 2014"는 요일이 틀렸다(2014-01-05는 일요일). 서명 문자열 테스트는 문서 값을 그대로 쓴다.
        assert_eq!(http_date(t), "Sun, 05 Jan 2014 21:31:40 GMT");
    }

    #[test]
    fn import_rejects_short_doc_key_and_bad_input_without_echoing_it() {
        let err = import_private_key(DOC_KEY_PKCS1).err().unwrap();
        assert!(err.contains("1024"), "{err}");
        assert!(import_private_key("no pem here").is_err());
        let pubkey = "-----BEGIN PUBLIC KEY-----\nMIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDCFENGw33yGihy92pDjZQhl0C3\n-----END PUBLIC KEY-----";
        assert!(import_private_key(pubkey).err().unwrap().contains("공개키"));
        let enc = "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00\n\nAAAA\n-----END RSA PRIVATE KEY-----";
        assert!(import_private_key(enc).err().unwrap().contains("암호"));
        let garbage = "-----BEGIN PRIVATE KEY-----\nc2VjcmV0LXZhbHVl\n-----END PRIVATE KEY-----";
        let err = import_private_key(garbage).err().unwrap();
        assert!(!err.contains("c2VjcmV0"), "오류 문구에 키 내용을 싣지 않는다");
    }

    #[test]
    fn import_2048_key_with_oci_trailer_and_fingerprint() {
        let pem = include_str!("testdata/test_key_2048.pem");
        // OCI 콘솔이 내려 주는 파일처럼 끝에 꼬리 문구가 붙어 있어도 읽는다.
        let with_trailer = format!("{pem}\nOCI_API_KEY\n");
        let k = import_private_key(&with_trailer).unwrap();
        assert_eq!(k.fingerprint, include_str!("testdata/test_key_2048.fingerprint").trim());
        assert_eq!(fingerprint_of_der(&k.pkcs8_der).unwrap(), k.fingerprint);
        // DER 크기: Windows 자격 증명 blob 한도(2560바이트) 안이어야 한다.
        assert!(k.pkcs8_der.len() < 2560);
    }

    #[test]
    fn query_encoding() {
        assert_eq!(encode_component("Pjwf: PHX-AD-1"), "Pjwf%3A%20PHX-AD-1");
        assert_eq!(encode_component("ocid1.compartment.oc1..abc"), "ocid1.compartment.oc1..abc");
        assert_eq!(encode_component("a/b+c="), "a%2Fb%2Bc%3D");
    }
}
