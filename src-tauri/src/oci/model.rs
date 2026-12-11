//! OCI API 응답 타입과 파서. 네트워크 없이 테스트할 수 있도록
//! 모든 파서는 (HTTP 상태, 응답 본문)만 받는 순수 함수다.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// API 호출 실패 사유. UI에 그대로 보여 주는 문구라 한국어로 적는다.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ApiError {
    #[error("인증 실패(HTTP {status} {code}): {message} — tenancy·user OCID, 지문, 개인키, PC 시계를 확인하세요")]
    Auth { status: u16, code: String, message: String },
    #[error("권한 없음 또는 대상 없음(HTTP {status} {code}): {message} — IAM 정책을 확인하세요")]
    Permission { status: u16, code: String, message: String },
    #[error("요청 한도 초과(HTTP 429): {message} — 잠시 뒤 다시 시도합니다")]
    Throttled { message: String },
    #[error("OCI API 오류(HTTP {status} {code}): {message}")]
    Api { status: u16, code: String, message: String },
    #[error("네트워크 오류: {0}")]
    Network(String),
    #[error("응답 해석 실패: {0}")]
    Parse(String),
}

impl ApiError {
    /// 권한(IAM 정책) 문제로 보이는 오류. 선택 정보(공인 IP 등)는 이 경우 화면 일부에만 안내한다.
    pub fn is_permission(&self) -> bool {
        matches!(self, ApiError::Permission { .. })
    }
}

#[derive(Debug, Deserialize)]
struct OciErrorBody {
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
}

fn snippet(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return "(빈 응답)".to_string();
    }
    let mut s: String = trimmed.chars().take(200).collect();
    if trimmed.chars().count() > 200 {
        s.push('…');
    }
    s
}

/// 2xx가 아닌 응답을 오류로 분류한다. OCI 오류 본문은 `{"code": "...", "message": "..."}`.
pub fn classify_error(status: u16, body: &str) -> ApiError {
    let (code, message) = match serde_json::from_str::<OciErrorBody>(body) {
        Ok(b) if !b.code.is_empty() || !b.message.is_empty() => (b.code, b.message),
        _ => (String::new(), snippet(body)),
    };
    match status {
        401 => ApiError::Auth { status, code, message },
        // OCI는 권한이 없을 때도 대상이 없을 때도 404 NotAuthorizedOrNotFound를 돌려준다.
        403 | 404 => ApiError::Permission { status, code, message },
        429 => ApiError::Throttled { message },
        _ => ApiError::Api { status, code, message },
    }
}

pub fn parse_json<T: DeserializeOwned>(status: u16, body: &str) -> Result<T, ApiError> {
    if !(200..300).contains(&status) {
        return Err(classify_error(status, body));
    }
    serde_json::from_str(body).map_err(|e| ApiError::Parse(e.to_string()))
}

// ------------------------------------------------------------------ Identity

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Compartment {
    pub id: String,
    pub name: String,
}

// ------------------------------------------------------------------ Compute

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShapeConfig {
    pub ocpus: Option<f64>,
    #[serde(rename = "memoryInGBs")]
    pub memory_in_gbs: Option<f64>,
    pub networking_bandwidth_in_gbps: Option<f64>,
    pub baseline_ocpu_utilization: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Instance {
    pub id: String,
    #[serde(default)]
    pub display_name: String,
    pub compartment_id: String,
    pub lifecycle_state: String,
    pub shape: String,
    #[serde(default)]
    pub shape_config: Option<ShapeConfig>,
    #[serde(default)]
    pub availability_domain: String,
    #[serde(default)]
    pub fault_domain: Option<String>,
    #[serde(default)]
    pub region: String,
    pub time_created: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VnicAttachment {
    pub instance_id: String,
    pub vnic_id: Option<String>,
    pub lifecycle_state: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Vnic {
    pub public_ip: Option<String>,
    pub private_ip: Option<String>,
    #[serde(default)]
    pub is_primary: Option<bool>,
}

// ------------------------------------------------------------------ Monitoring

#[derive(Debug, Clone, Deserialize)]
pub struct Datapoint {
    pub timestamp: DateTime<Utc>,
    pub value: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricData {
    #[serde(default)]
    pub dimensions: HashMap<String, String>,
    #[serde(default)]
    pub aggregated_datapoints: Vec<Datapoint>,
}

/// 인스턴스(resourceId) → 시간순 데이터 포인트. 같은 인스턴스의 스트림이 여러 개
/// (예: 이미지 변경으로 차원이 달라짐)면 합치고, 같은 시각은 큰 값을 남긴다.
pub type SeriesByResource = HashMap<String, Vec<(DateTime<Utc>, f64)>>;

pub fn group_by_resource(data: Vec<MetricData>) -> SeriesByResource {
    let mut out: SeriesByResource = HashMap::new();
    for stream in data {
        let Some(id) = stream.dimensions.get("resourceId") else { continue };
        let series = out.entry(id.clone()).or_default();
        series.extend(stream.aggregated_datapoints.into_iter().filter(|d| d.value.is_finite()).map(|d| (d.timestamp, d.value)));
    }
    for series in out.values_mut() {
        series.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)));
        series.dedup_by(|later, earlier| later.0 == earlier.0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_classification() {
        let body = r#"{"code":"NotAuthenticated","message":"The required information to complete authentication was not provided or was incorrect."}"#;
        let e = classify_error(401, body);
        assert!(matches!(&e, ApiError::Auth { code, .. } if code == "NotAuthenticated"));
        assert!(e.to_string().contains("시계"));

        let e = classify_error(404, r#"{"code":"NotAuthorizedOrNotFound","message":"Authorization failed or requested resource not found."}"#);
        assert!(e.is_permission());
        assert!(matches!(classify_error(429, r#"{"code":"TooManyRequests","message":"User-rate limit exceeded."}"#), ApiError::Throttled { .. }));

        let e = classify_error(502, "<html>Bad Gateway</html>");
        assert_eq!(e, ApiError::Api { status: 502, code: String::new(), message: "<html>Bad Gateway</html>".into() });
        assert!(matches!(classify_error(500, ""), ApiError::Api { ref message, .. } if message == "(빈 응답)"));
    }

    #[test]
    fn parse_instances() {
        // ListInstances 응답 축약본(필드 이름은 OCI SDK 모델 기준).
        let body = r#"[
          {"id":"ocid1.instance.oc1.ap-chuncheon-1.aaa","displayName":"web","compartmentId":"ocid1.tenancy.oc1..t",
           "lifecycleState":"RUNNING","shape":"VM.Standard.A1.Flex",
           "shapeConfig":{"ocpus":4.0,"memoryInGBs":24.0,"networkingBandwidthInGbps":4.0,"vcpus":4,"gpus":0},
           "availabilityDomain":"abcd:AP-CHUNCHEON-1-AD-1","faultDomain":"FAULT-DOMAIN-2","region":"ap-chuncheon-1",
           "timeCreated":"2025-01-02T03:04:05.678Z","metadata":{"ssh_authorized_keys":"ssh-rsa AAA"},"extendedMetadata":{}},
          {"id":"ocid1.instance.oc1.ap-chuncheon-1.bbb","displayName":"micro","compartmentId":"ocid1.compartment.oc1..c",
           "lifecycleState":"STOPPED","shape":"VM.Standard.E2.1.Micro","availabilityDomain":"abcd:AP-CHUNCHEON-1-AD-1",
           "region":"ap-chuncheon-1","timeCreated":"2025-01-02T03:04:05Z"}
        ]"#;
        let list: Vec<Instance> = parse_json(200, body).unwrap();
        assert_eq!(list.len(), 2);
        let a = &list[0];
        assert_eq!(a.display_name, "web");
        let sc = a.shape_config.as_ref().unwrap();
        assert_eq!((sc.ocpus, sc.memory_in_gbs, sc.networking_bandwidth_in_gbps), (Some(4.0), Some(24.0), Some(4.0)));
        assert!(list[1].shape_config.is_none());
        assert_eq!(list[1].lifecycle_state, "STOPPED");
    }

    #[test]
    fn parse_vnics() {
        let atts: Vec<VnicAttachment> = parse_json(
            200,
            r#"[{"id":"x","instanceId":"i1","vnicId":"v1","lifecycleState":"ATTACHED","availabilityDomain":"a","compartmentId":"c","subnetId":"s","timeCreated":"2025-01-01T00:00:00Z"},
                {"id":"y","instanceId":"i2","vnicId":null,"lifecycleState":"ATTACHING"}]"#,
        )
        .unwrap();
        assert_eq!(atts[0].vnic_id.as_deref(), Some("v1"));
        assert!(atts[1].vnic_id.is_none());
        let v: Vnic = parse_json(200, r#"{"id":"v1","publicIp":"203.0.113.7","privateIp":"10.0.0.2","isPrimary":true,"macAddress":"00:00"}"#).unwrap();
        assert_eq!(v.public_ip.as_deref(), Some("203.0.113.7"));
        let v: Vnic = parse_json(200, r#"{"id":"v2","privateIp":"10.0.0.3"}"#).unwrap();
        assert!(v.public_ip.is_none());
    }

    #[test]
    fn parse_and_group_metrics() {
        let body = r#"[
          {"namespace":"oci_computeagent","compartmentId":"c","name":"CpuUtilization",
           "dimensions":{"resourceId":"i1","imageId":"img1"},"metadata":{},"resolution":"5m",
           "aggregatedDatapoints":[{"timestamp":"2025-01-01T00:05:00Z","value":3.5},{"timestamp":"2025-01-01T00:00:00Z","value":2.0}]},
          {"namespace":"oci_computeagent","compartmentId":"c","name":"CpuUtilization",
           "dimensions":{"resourceId":"i1","imageId":"img2"},
           "aggregatedDatapoints":[{"timestamp":"2025-01-01T00:05:00Z","value":9.0},{"timestamp":"2025-01-01T00:10:00Z","value":1.0}]},
          {"namespace":"oci_computeagent","name":"CpuUtilization","dimensions":{"other":"x"},"aggregatedDatapoints":[]}
        ]"#;
        let data: Vec<MetricData> = parse_json(200, body).unwrap();
        let g = group_by_resource(data);
        assert_eq!(g.len(), 1, "resourceId가 없는 스트림은 버린다");
        let s = &g["i1"];
        let values: Vec<f64> = s.iter().map(|p| p.1).collect();
        assert_eq!(values, vec![2.0, 9.0, 1.0], "시간순, 같은 시각은 큰 값");
    }

    #[test]
    fn non_2xx_is_error_even_with_json_body() {
        let r: Result<Vec<Instance>, _> = parse_json(400, r#"{"code":"InvalidParameter","message":"bad"}"#);
        assert_eq!(r.unwrap_err(), ApiError::Api { status: 400, code: "InvalidParameter".into(), message: "bad".into() });
    }
}
