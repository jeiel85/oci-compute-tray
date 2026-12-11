//! OCI REST 클라이언트(Identity · Compute · Monitoring).
//! HTTP 왕복과 서명 헤더 부착만 담당하고, 응답 해석은 `model`, 서명은 `signer`의 순수 함수에 맡긴다.

pub mod model;
pub mod signer;

use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::de::DeserializeOwned;
use serde_json::json;

pub use model::{ApiError, Compartment, Instance, MetricData, Vnic, VnicAttachment};
use signer::{encode_component, http_date, RequestSigner};

/// 상용 리전(oc1) 도메인. 정부·전용 리전 realm은 지원하지 않는다.
const DOMAIN: &str = "oraclecloud.com";
const PAGE_LIMIT: u32 = 1000;
/// 목록이 비정상적으로 길어질 때 무한 루프를 막는 상한.
const MAX_PAGES: usize = 50;
const MAX_ATTEMPTS: u32 = 3;
/// 새로 등록한 API 키는 OCI 서버 전체에 퍼지기까지 시간이 걸려, 그동안 일부 요청만 401이 난다.
/// 401은 이만큼 쉬었다가 한 번만 다시 보낸다. 키가 정말 틀렸으면 이만큼 늦게 같은 오류가 난다.
const AUTH_RETRY_DELAY: Duration = Duration::from_secs(3);

/// 응답 상태를 보고 다시 보낼지와 기다릴 시간을 정한다.
/// `attempt`는 방금 보낸 시도 번호(1부터), `auth_retried`는 401로 이미 한 번 다시 보냈는지.
fn retry_delay(status: u16, attempt: u32, auth_retried: bool) -> Option<Duration> {
    match status {
        429 if attempt < MAX_ATTEMPTS => Some(Duration::from_secs(2u64.pow(attempt))),
        401 if !auth_retried => Some(AUTH_RETRY_DELAY),
        _ => None,
    }
}

/// 개인키(서명기)를 들고 있으므로 `Debug`를 구현하지 않는다(로그 유출 방지).
pub struct Client {
    http: reqwest::Client,
    signer: RequestSigner,
    region: String,
}

fn network(e: reqwest::Error) -> ApiError {
    ApiError::Network(e.without_url().to_string())
}

/// 경로 조각에 넣을 OCID. OCID는 영문·숫자·`.`·`-`·`_`·`:`로만 이뤄진다.
fn path_ocid(id: &str) -> Result<&str, ApiError> {
    if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) {
        Ok(id)
    } else {
        Err(ApiError::Parse(format!("잘못된 OCID 형식: {id}")))
    }
}

fn query(params: &[(&str, &str)]) -> String {
    params.iter().map(|(k, v)| format!("{k}={}", encode_component(v))).collect::<Vec<_>>().join("&")
}

impl Client {
    pub fn new(signer: RequestSigner, region: String) -> Result<Self, ApiError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .user_agent(concat!("oci-compute-tray/", env!("CARGO_PKG_VERSION")))
            .https_only(true)
            .build()
            .map_err(network)?;
        Ok(Self { http, signer, region })
    }

    fn host(&self, service: &str) -> String {
        match service {
            // Identity는 SDK 기본값과 같은 `identity.{region}.oci.oraclecloud.com`을 쓴다.
            "identity" => format!("identity.{}.oci.{DOMAIN}", self.region),
            other => format!("{other}.{}.{DOMAIN}", self.region),
        }
    }

    /// 서명한 요청 하나를 보낸다. 429면 잠깐 쉬었다가 다시 보내고(최대 3회),
    /// 401이면 한 번만 다시 보낸다(`retry_delay`). 다시 보낼 때마다 날짜를 새로 넣어 서명한다.
    async fn send(&self, method: &str, host: &str, path_and_query: &str, body: Option<&[u8]>) -> Result<(u16, String, Option<String>), ApiError> {
        let url = format!("https://{host}{path_and_query}");
        let mut attempt = 0;
        let mut auth_retried = false;
        loop {
            attempt += 1;
            let signed = self.signer.sign(method, host, path_and_query, &http_date(Utc::now()), body);
            let mut req = match method {
                "POST" => self.http.post(&url),
                _ => self.http.get(&url),
            }
            .header("date", &signed.date)
            .header("authorization", &signed.authorization)
            .header("accept", "application/json");
            if let (Some(b), Some(sha)) = (body, &signed.content_sha256) {
                req = req
                    .header("x-content-sha256", sha)
                    .header("content-type", "application/json")
                    // content-length는 reqwest가 본문 길이로 채운다(서명한 값과 같다).
                    .body(b.to_vec());
            }
            let resp = req.send().await.map_err(network)?;
            let status = resp.status().as_u16();
            let next = resp.headers().get("opc-next-page").and_then(|v| v.to_str().ok()).map(str::to_string);
            let text = resp.text().await.map_err(network)?;
            if let Some(wait) = retry_delay(status, attempt, auth_retried) {
                if status == 401 {
                    auth_retried = true;
                }
                tokio::time::sleep(wait).await;
                continue;
            }
            return Ok((status, text, next));
        }
    }

    /// `opc-next-page`를 따라가며 목록 전체를 모은다.
    async fn list<T: DeserializeOwned>(&self, service: &str, path: &str, params: &[(&str, &str)]) -> Result<Vec<T>, ApiError> {
        let host = self.host(service);
        let mut out = Vec::new();
        let mut page: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let limit = PAGE_LIMIT.to_string();
            let mut p: Vec<(&str, &str)> = params.to_vec();
            p.push(("limit", &limit));
            if let Some(pg) = &page {
                p.push(("page", pg));
            }
            let (status, body, next) = self.send("GET", &host, &format!("{path}?{}", query(&p)), None).await?;
            out.extend(model::parse_json::<Vec<T>>(status, &body)?);
            match next {
                Some(n) if !n.is_empty() => page = Some(n),
                _ => return Ok(out),
            }
        }
        Err(ApiError::Parse(format!("목록이 {MAX_PAGES}페이지를 넘어 중단했습니다")))
    }

    /// 테넌시 아래 접근 가능한 활성 컴파트먼트 전체(루트 제외).
    pub async fn compartments(&self, tenancy: &str) -> Result<Vec<Compartment>, ApiError> {
        self.list(
            "identity",
            "/20160918/compartments",
            &[
                ("compartmentId", tenancy),
                ("compartmentIdInSubtree", "true"),
                ("accessLevel", "ACCESSIBLE"),
                ("lifecycleState", "ACTIVE"),
            ],
        )
        .await
    }

    pub async fn instances(&self, compartment: &str) -> Result<Vec<Instance>, ApiError> {
        self.list("iaas", "/20160918/instances", &[("compartmentId", compartment)]).await
    }

    pub async fn vnic_attachments(&self, compartment: &str) -> Result<Vec<VnicAttachment>, ApiError> {
        self.list("iaas", "/20160918/vnicAttachments", &[("compartmentId", compartment)]).await
    }

    pub async fn vnic(&self, vnic_id: &str) -> Result<Vnic, ApiError> {
        let host = self.host("iaas");
        let (status, body, _) = self.send("GET", &host, &format!("/20160918/vnics/{}", path_ocid(vnic_id)?), None).await?;
        model::parse_json(status, &body)
    }

    /// 테넌시 전체(하위 컴파트먼트 포함)의 `oci_computeagent` 지표를 MQL로 집계해 가져온다.
    pub async fn metrics(
        &self,
        tenancy: &str,
        mql: &str,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        resolution: &str,
    ) -> Result<Vec<MetricData>, ApiError> {
        let host = self.host("telemetry");
        let path = format!(
            "/20180401/metrics/actions/summarizeMetricsData?{}",
            query(&[("compartmentId", tenancy), ("compartmentIdInSubtree", "true")])
        );
        let body = json!({
            "namespace": "oci_computeagent",
            "query": mql,
            "startTime": start.to_rfc3339_opts(SecondsFormat::Secs, true),
            "endTime": end.to_rfc3339_opts(SecondsFormat::Secs, true),
            "resolution": resolution,
        })
        .to_string();
        let (status, text, _) = self.send("POST", &host, &path, Some(body.as_bytes())).await?;
        model::parse_json(status, &text)
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn retries_401_once_and_429_up_to_limit() {
        assert_eq!(retry_delay(401, 1, false), Some(AUTH_RETRY_DELAY));
        assert_eq!(retry_delay(401, 2, true), None, "401은 한 번만 다시 보낸다");
        assert_eq!(retry_delay(429, 1, false), Some(Duration::from_secs(2)));
        assert_eq!(retry_delay(429, 2, true), Some(Duration::from_secs(4)));
        assert_eq!(retry_delay(429, MAX_ATTEMPTS, false), None);
        for s in [200, 403, 404, 500] {
            assert_eq!(retry_delay(s, 1, false), None, "{s}은 다시 보내지 않는다");
        }
    }

    use super::*;

    #[test]
    fn ocid_path_guard() {
        assert!(path_ocid("ocid1.vnic.oc1.ap-chuncheon-1.abc_def").is_ok());
        assert!(path_ocid("../x").is_err());
        assert!(path_ocid("a/b").is_err());
        assert!(path_ocid("").is_err());
    }

    #[test]
    fn query_keeps_order_and_encodes() {
        assert_eq!(
            query(&[("compartmentId", "ocid1.tenancy.oc1..x"), ("page", "a b/c")]),
            "compartmentId=ocid1.tenancy.oc1..x&page=a%20b%2Fc"
        );
    }
}
