//! 가져온 원자료를 화면·트레이가 바로 쓰는 스냅숏으로 집계하고 상태를 판정한다.
//! 네트워크·Tauri에 의존하지 않는 순수 로직이라 단위 테스트로 검증한다.
//!
//! Always Free 유휴 회수 기준(출처: README "유휴 회수 기준" 절):
//! 7일 동안 CPU 사용률 95백분위 < 20%, 네트워크 사용률 < 20%, 메모리 사용률 < 20%(A1 shape만).

use std::collections::HashMap;

use chrono::{DateTime, Duration, DurationRound, Utc};
use serde::Serialize;

use crate::oci::model::SeriesByResource;
use crate::oci::{ApiError, Compartment, Instance, Vnic};

/// 스파크라인 버킷 수(1시간 단위, 최근 24시간).
pub const HOURS: usize = 24;
/// Oracle이 정한 유휴 판정 기준(%)과 기간(일).
pub const IDLE_THRESHOLD_PCT: f64 = 20.0;
pub const IDLE_WINDOW_DAYS: i64 = 7;
/// 판정에 필요한 최소 지표 기간. 이보다 짧으면 "판정 보류"로 두고 경고하지 않는다.
const MIN_COVERAGE_DAYS: f64 = 6.0;

/// Always Free 대상 shape. E2.1.Micro는 CPU·네트워크, A1.Flex는 메모리까지 본다.
pub const MICRO_SHAPE: &str = "VM.Standard.E2.1.Micro";
pub const A1_SHAPE: &str = "VM.Standard.A1.Flex";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    Error,
    Warning,
    Ok,
    Unconfigured,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IdleLevel {
    /// Always Free shape가 아니거나 실행 중이 아님.
    NotApplicable,
    /// 지표가 없거나 7일치가 안 됨.
    Insufficient,
    Safe,
    /// 모든 항목이 기준 + 여유 안쪽.
    Near,
    /// 모든 항목이 기준 미만 — 회수 대상이 될 수 있음.
    Idle,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IdleCheck {
    pub level: IdleLevel,
    pub cpu_p95_pct: Option<f64>,
    pub network_pct: Option<f64>,
    /// A1 shape에서만 판정에 쓴다. 다른 shape도 값이 있으면 참고로 싣는다.
    pub memory_pct: Option<f64>,
    pub memory_applies: bool,
    pub coverage_days: f64,
    pub notes: Vec<String>,
}

impl IdleCheck {
    fn not_applicable() -> Self {
        Self {
            level: IdleLevel::NotApplicable,
            cpu_p95_pct: None,
            network_pct: None,
            memory_pct: None,
            memory_applies: false,
            coverage_days: 0.0,
            notes: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct InstanceRow {
    pub id: String,
    pub name: String,
    pub compartment: String,
    pub state: String,
    pub shape: String,
    pub ocpus: Option<f64>,
    pub memory_gb: Option<f64>,
    pub bandwidth_gbps: Option<f64>,
    pub region: String,
    pub availability_domain: String,
    pub fault_domain: Option<String>,
    pub public_ip: Option<String>,
    pub private_ip: Option<String>,
    pub time_created: Option<DateTime<Utc>>,
    pub always_free_shape: bool,
    pub expected_running: bool,
    /// 오래된 시간부터 `HOURS`개. 데이터가 없는 시간은 null.
    pub cpu_hourly: Vec<Option<f64>>,
    pub memory_hourly: Vec<Option<f64>>,
    pub cpu_24h_avg: Option<f64>,
    pub memory_24h_avg: Option<f64>,
    pub idle: IdleCheck,
    pub health: Health,
    /// 이 인스턴스의 상태를 결정한 사유(정상이면 None).
    pub issue: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub health: Health,
    pub summary: String,
    pub instances: Vec<InstanceRow>,
    /// 전체 상태를 결정한 문제. 비어 있지 않으면 화면 상단에 띄운다.
    pub problems: Vec<String>,
    /// 상태에는 영향이 없는 안내(선택 권한 없음 등).
    pub notes: Vec<String>,
    pub fetched_at: Option<DateTime<Utc>>,
    pub refreshing: bool,
    pub region: String,
    pub hours_start: Option<DateTime<Utc>>,
    pub idle_threshold_pct: f64,
    pub idle_margin_pct: f64,
}

/// 감시 대상(실행 중이어야 하는) 인스턴스. 이름은 목록에서 사라졌을 때 안내용.
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
pub struct Expected {
    pub id: String,
    pub name: String,
}

pub struct Metrics {
    pub cpu: Result<SeriesByResource, ApiError>,
    pub memory: Result<SeriesByResource, ApiError>,
    pub net_in: Result<SeriesByResource, ApiError>,
    pub net_out: Result<SeriesByResource, ApiError>,
}

pub struct Fetched {
    /// 루트(테넌시)를 뺀 하위 컴파트먼트.
    pub compartments: Result<Vec<Compartment>, ApiError>,
    pub instances: Result<Vec<Instance>, ApiError>,
    /// 인스턴스 ID → 대표 VNIC(주 VNIC 우선).
    pub vnics: Result<HashMap<String, Vnic>, ApiError>,
    pub metrics: Metrics,
}

pub struct Context<'a> {
    pub region: &'a str,
    pub tenancy: &'a str,
    pub expected: &'a [Expected],
    pub margin_pct: f64,
    pub now: DateTime<Utc>,
}

impl Snapshot {
    /// 데이터 없이 상태 문구만 있는 스냅숏(설정 미완료, 키링 실패 등).
    pub fn message(health: Health, message: impl Into<String>, region: &str, margin_pct: f64) -> Self {
        let mut s = Self {
            health,
            summary: String::new(),
            instances: Vec::new(),
            problems: vec![message.into()],
            notes: Vec::new(),
            fetched_at: None,
            refreshing: false,
            region: region.to_string(),
            hours_start: None,
            idle_threshold_pct: IDLE_THRESHOLD_PCT,
            idle_margin_pct: margin_pct,
        };
        s.summary = summary_line(&s);
        s
    }

    pub fn pending() -> Self {
        let mut s = Self::message(Health::Unconfigured, "", "", 0.0);
        s.problems.clear();
        s.refreshing = true;
        s.summary = "불러오는 중…".into();
        s
    }
}

// ------------------------------------------------------------------ 계산 도우미

/// 최근접 순위(nearest-rank) 백분위. 빈 입력이면 None.
pub fn percentile(values: &[f64], p: f64) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    let rank = ((p * v.len() as f64).ceil() as usize).clamp(1, v.len());
    Some(v[rank - 1])
}

fn mean(values: &[f64]) -> Option<f64> {
    (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
}

fn window(series: Option<&Vec<(DateTime<Utc>, f64)>>, from: DateTime<Utc>) -> Vec<(DateTime<Utc>, f64)> {
    series.map(|s| s.iter().filter(|(t, _)| *t >= from).cloned().collect()).unwrap_or_default()
}

fn values(points: &[(DateTime<Utc>, f64)]) -> Vec<f64> {
    points.iter().map(|p| p.1).collect()
}

fn hourly(points: &[(DateTime<Utc>, f64)], hours_start: DateTime<Utc>) -> Vec<Option<f64>> {
    let mut sums = vec![(0.0, 0u32); HOURS];
    for (t, v) in points {
        let diff = (*t - hours_start).num_hours();
        if (0..HOURS as i64).contains(&diff) && *t >= hours_start {
            sums[diff as usize].0 += v;
            sums[diff as usize].1 += 1;
        }
    }
    sums.into_iter().map(|(s, n)| (n > 0).then(|| s / n as f64)).collect()
}

fn ok_series(r: &Result<SeriesByResource, ApiError>) -> Option<&SeriesByResource> {
    r.as_ref().ok()
}

/// 7일 지표로 Always Free 유휴 회수 위험을 판정한다.
///
/// - CPU: 5분 평균값들의 95백분위(문서가 95백분위를 명시)
/// - 네트워크: 7일 평균 송신·수신 속도 중 큰 쪽 ÷ shape 대역폭(문서는 통계 방식을 밝히지 않음 → 평균 사용)
/// - 메모리: 7일 평균(A1만, 문서는 통계 방식을 밝히지 않음 → 평균 사용)
///
/// 평균은 95백분위보다 작거나 같으므로, 통계 방식이 밝혀지지 않은 항목에 평균을 쓰면
/// 유휴로 판정될 가능성을 낮게 보지 않는(놓치지 않는) 쪽이 된다.
pub fn assess_idle(inst: &Instance, metrics: &Metrics, margin_pct: f64, now: DateTime<Utc>) -> IdleCheck {
    let micro = inst.shape == MICRO_SHAPE;
    let a1 = inst.shape == A1_SHAPE;
    if !(micro || a1) || inst.lifecycle_state != "RUNNING" {
        return IdleCheck::not_applicable();
    }
    let from = now - Duration::days(IDLE_WINDOW_DAYS);
    let cpu = window(ok_series(&metrics.cpu).and_then(|m| m.get(&inst.id)), from);
    let mem = window(ok_series(&metrics.memory).and_then(|m| m.get(&inst.id)), from);
    let net_in = window(ok_series(&metrics.net_in).and_then(|m| m.get(&inst.id)), from);
    let net_out = window(ok_series(&metrics.net_out).and_then(|m| m.get(&inst.id)), from);

    let mut notes = Vec::new();
    let coverage_days = match (cpu.first(), cpu.last()) {
        (Some(a), Some(b)) => (b.0 - a.0).num_minutes() as f64 / (24.0 * 60.0),
        _ => 0.0,
    };
    let cpu_p95 = percentile(&values(&cpu), 0.95);
    let memory_pct = mean(&values(&mem));
    let bandwidth = inst.shape_config.as_ref().and_then(|c| c.networking_bandwidth_in_gbps).filter(|b| *b > 0.0);
    let network_pct = match (mean(&values(&net_in)), mean(&values(&net_out)), bandwidth) {
        (None, None, _) => None,
        (_, _, None) => {
            notes.push("shape 대역폭 정보가 없어 네트워크 사용률을 계산하지 못했습니다".into());
            None
        }
        (i, o, Some(gbps)) => {
            let bytes_per_sec = i.unwrap_or(0.0).max(o.unwrap_or(0.0));
            Some(bytes_per_sec * 8.0 / (gbps * 1e9) * 100.0)
        }
    };

    let mut check = IdleCheck {
        level: IdleLevel::Safe,
        cpu_p95_pct: cpu_p95,
        network_pct,
        memory_pct,
        memory_applies: a1,
        coverage_days,
        notes,
    };
    let Some(cpu_p95) = cpu_p95 else {
        check.level = IdleLevel::Insufficient;
        check.notes.push(
            "CPU 지표가 없습니다. 인스턴스의 Oracle Cloud Agent에서 'Compute Instance Monitoring' 플러그인이 켜져 있는지 확인하세요"
                .into(),
        );
        return check;
    };
    if coverage_days < MIN_COVERAGE_DAYS {
        check.level = IdleLevel::Insufficient;
        check.notes.push(format!("지표가 {coverage_days:.1}일치뿐이라 7일 판정을 보류합니다"));
        return check;
    }
    // 값을 모르는 항목은 기준 미만으로 본다(위험을 놓치지 않는 쪽).
    let mut considered = vec![cpu_p95];
    match network_pct {
        Some(n) => considered.push(n),
        None => check.notes.push("네트워크 지표가 없어 CPU만으로 판정했습니다".into()),
    }
    if a1 {
        match memory_pct {
            Some(m) => considered.push(m),
            None => check.notes.push("메모리 지표가 없어 메모리 항목은 기준 미만으로 가정했습니다".into()),
        }
    }
    let worst = considered.iter().cloned().fold(f64::MIN, f64::max);
    check.level = if worst < IDLE_THRESHOLD_PCT {
        IdleLevel::Idle
    } else if worst < IDLE_THRESHOLD_PCT + margin_pct {
        IdleLevel::Near
    } else {
        IdleLevel::Safe
    };
    check
}

const STOPPED_STATES: &[&str] = &["STOPPED", "STOPPING", "TERMINATING", "TERMINATED"];

fn instance_health(state: &str, expected: bool, idle: &IdleCheck) -> (Health, Option<String>) {
    if expected && state != "RUNNING" {
        return if STOPPED_STATES.contains(&state) {
            (Health::Error, Some(format!("실행 중이어야 하는데 {state} 상태입니다")))
        } else {
            (Health::Warning, Some(format!("실행 중이어야 하는데 {state}(전환 중) 상태입니다")))
        };
    }
    match idle.level {
        IdleLevel::Idle => (
            Health::Warning,
            Some(format!("7일 사용률이 유휴 회수 기준({IDLE_THRESHOLD_PCT:.0}%) 미만입니다 — Oracle이 회수할 수 있습니다")),
        ),
        IdleLevel::Near => (Health::Warning, Some(format!("7일 사용률이 유휴 회수 기준({IDLE_THRESHOLD_PCT:.0}%)에 가깝습니다"))),
        _ => (Health::Ok, None),
    }
}

pub fn build_snapshot(fetched: Fetched, ctx: &Context<'_>) -> Snapshot {
    let now = ctx.now;
    let hours_start = now.duration_trunc(Duration::hours(1)).unwrap_or(now) - Duration::hours(HOURS as i64 - 1);
    let mut problems = Vec::new();
    let mut notes = Vec::new();

    let mut compartment_names: HashMap<String, String> = HashMap::new();
    compartment_names.insert(ctx.tenancy.to_string(), "(루트)".into());
    match fetched.compartments {
        Ok(list) => compartment_names.extend(list.into_iter().map(|c| (c.id, c.name))),
        Err(e) => problems.push(format!("컴파트먼트 목록을 가져오지 못했습니다: {e}")),
    }
    let instances = match fetched.instances {
        Ok(list) => Some(list),
        Err(e) => {
            problems.push(format!("인스턴스 목록을 가져오지 못했습니다: {e}"));
            None
        }
    };
    let vnics = match fetched.vnics {
        Ok(v) => v,
        Err(e) if e.is_permission() => {
            notes.push("공인 IP를 읽을 권한이 없습니다(vnic-attachments·vnics inspect 정책 필요)".into());
            HashMap::new()
        }
        Err(e) => {
            problems.push(format!("공인 IP(VNIC)를 가져오지 못했습니다: {e}"));
            HashMap::new()
        }
    };
    for (label, r) in [
        ("CPU", &fetched.metrics.cpu),
        ("메모리", &fetched.metrics.memory),
        ("네트워크 수신", &fetched.metrics.net_in),
        ("네트워크 송신", &fetched.metrics.net_out),
    ] {
        if let Err(e) = r {
            problems.push(format!("{label} 지표를 가져오지 못했습니다: {e}"));
        }
    }

    let day_ago = now - Duration::hours(24);
    let expected_ids: HashMap<&str, &Expected> = ctx.expected.iter().map(|e| (e.id.as_str(), e)).collect();
    let mut rows: Vec<InstanceRow> = instances
        .iter()
        .flatten()
        // 종료된 인스턴스는 한동안 목록에 남지만 보여 주지 않는다(감시 대상이면 아래에서 오류로 알림).
        .filter(|i| i.lifecycle_state != "TERMINATED")
        .map(|i| {
            let cpu = window(ok_series(&fetched.metrics.cpu).and_then(|m| m.get(&i.id)), day_ago);
            let mem = window(ok_series(&fetched.metrics.memory).and_then(|m| m.get(&i.id)), day_ago);
            let idle = assess_idle(i, &fetched.metrics, ctx.margin_pct, now);
            let expected = expected_ids.contains_key(i.id.as_str());
            let (health, issue) = instance_health(&i.lifecycle_state, expected, &idle);
            let vnic = vnics.get(&i.id);
            let sc = i.shape_config.clone().unwrap_or_default();
            InstanceRow {
                id: i.id.clone(),
                name: if i.display_name.is_empty() { i.id.clone() } else { i.display_name.clone() },
                compartment: compartment_names.get(&i.compartment_id).cloned().unwrap_or_else(|| "(알 수 없음)".into()),
                state: i.lifecycle_state.clone(),
                shape: i.shape.clone(),
                ocpus: sc.ocpus,
                memory_gb: sc.memory_in_gbs,
                bandwidth_gbps: sc.networking_bandwidth_in_gbps,
                region: if i.region.is_empty() { ctx.region.to_string() } else { i.region.clone() },
                availability_domain: i.availability_domain.clone(),
                fault_domain: i.fault_domain.clone(),
                public_ip: vnic.and_then(|v| v.public_ip.clone()),
                private_ip: vnic.and_then(|v| v.private_ip.clone()),
                time_created: i.time_created,
                always_free_shape: i.shape == MICRO_SHAPE || i.shape == A1_SHAPE,
                expected_running: expected,
                cpu_hourly: hourly(&cpu, hours_start),
                memory_hourly: hourly(&mem, hours_start),
                cpu_24h_avg: mean(&values(&cpu)),
                memory_24h_avg: mean(&values(&mem)),
                idle,
                health,
                issue,
            }
        })
        .collect();

    // 감시 대상인데 목록에 없는 인스턴스(종료·삭제·다른 리전).
    if let Some(list) = &instances {
        for e in ctx.expected {
            let alive = list.iter().any(|i| i.id == e.id && i.lifecycle_state != "TERMINATED");
            if !alive {
                problems.push(format!(
                    "실행 중이어야 하는 인스턴스 '{}'를 {} 리전 목록에서 찾지 못했습니다(종료됐거나 다른 리전)",
                    e.name, ctx.region
                ));
            }
        }
    }

    // 문제 있는 것 먼저, 그다음 이름순.
    rows.sort_by(|a, b| (a.health, &a.name).cmp(&(b.health, &b.name)));

    let mut health = if !problems.is_empty() {
        Health::Error
    } else {
        rows.iter().map(|r| r.health).min().unwrap_or(Health::Ok)
    };
    if health == Health::Unconfigured {
        health = Health::Ok;
    }

    let mut s = Snapshot {
        health,
        summary: String::new(),
        instances: rows,
        problems,
        notes,
        fetched_at: Some(now),
        refreshing: false,
        region: ctx.region.to_string(),
        hours_start: Some(hours_start),
        idle_threshold_pct: IDLE_THRESHOLD_PCT,
        idle_margin_pct: ctx.margin_pct,
    };
    s.summary = summary_line(&s);
    s
}

pub fn health_label(h: Health) -> &'static str {
    match h {
        Health::Ok => "정상",
        Health::Warning => "경고",
        Health::Error => "오류",
        Health::Unconfigured => "설정 필요",
    }
}

pub fn summary_line(s: &Snapshot) -> String {
    let label = health_label(s.health);
    if let Some(p) = s.problems.first() {
        return if p.is_empty() { label.to_string() } else { format!("{label} — {p}") };
    }
    if s.fetched_at.is_none() {
        return label.to_string();
    }
    let running = s.instances.iter().filter(|i| i.state == "RUNNING").count();
    let mut line = format!("{label} · 인스턴스 {}개 · 실행 {running}", s.instances.len());
    let stopped = s.instances.iter().filter(|i| i.health == Health::Error).count();
    if stopped > 0 {
        line.push_str(&format!(" · 멈춤 {stopped}"));
    }
    let risk = s.instances.iter().filter(|i| matches!(i.idle.level, IdleLevel::Idle | IdleLevel::Near)).count();
    if risk > 0 {
        line.push_str(&format!(" · 회수 위험 {risk}"));
    }
    line
}

/// Windows 트레이 툴팁은 128자 제한이 있어 잘라 쓴다.
pub fn tooltip(s: &Snapshot) -> String {
    const MAX: usize = 120;
    let text = format!("OCI Compute\n{}", s.summary);
    if text.chars().count() <= MAX {
        text
    } else {
        let mut t: String = text.chars().take(MAX - 1).collect();
        t.push('…');
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oci::model::ShapeConfig;

    fn now() -> DateTime<Utc> {
        "2026-12-10T10:30:00Z".parse().unwrap()
    }

    fn inst(id: &str, shape: &str, state: &str) -> Instance {
        Instance {
            id: id.into(),
            display_name: format!("vm-{id}"),
            compartment_id: "ocid1.tenancy.oc1..t".into(),
            lifecycle_state: state.into(),
            shape: shape.into(),
            shape_config: Some(ShapeConfig {
                ocpus: Some(if shape == A1_SHAPE { 4.0 } else { 1.0 }),
                memory_in_gbs: Some(if shape == A1_SHAPE { 24.0 } else { 1.0 }),
                networking_bandwidth_in_gbps: Some(if shape == A1_SHAPE { 4.0 } else { 0.48 }),
                baseline_ocpu_utilization: None,
            }),
            availability_domain: "x:AP-CHUNCHEON-1-AD-1".into(),
            fault_domain: None,
            region: "ap-chuncheon-1".into(),
            time_created: Some("2025-01-01T00:00:00Z".parse().unwrap()),
        }
    }

    /// 지난 `days`일 동안 5분 간격으로 `f(i)` 값을 갖는 시계열.
    fn series(id: &str, days: i64, f: impl Fn(usize) -> f64) -> SeriesByResource {
        let n = (days * 24 * 12) as usize;
        let start = now() - Duration::days(days) + Duration::minutes(5);
        let pts = (0..n).map(|i| (start + Duration::minutes(5 * i as i64), f(i))).collect();
        HashMap::from([(id.to_string(), pts)])
    }

    fn metrics(cpu: SeriesByResource, mem: SeriesByResource, net: SeriesByResource) -> Metrics {
        Metrics { cpu: Ok(cpu), memory: Ok(mem), net_in: Ok(net.clone()), net_out: Ok(net) }
    }

    #[test]
    fn percentile_nearest_rank() {
        let v: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(percentile(&v, 0.95), Some(95.0));
        assert_eq!(percentile(&[5.0], 0.95), Some(5.0));
        assert_eq!(percentile(&[], 0.95), None);
        assert_eq!(percentile(&[3.0, 1.0, 2.0], 0.5), Some(2.0));
    }

    #[test]
    fn idle_micro_is_flagged_when_cpu_and_network_low() {
        let i = inst("a", MICRO_SHAPE, "RUNNING");
        // 메모리는 높아도 Micro에는 적용하지 않는다.
        let m = metrics(series("a", 7, |_| 3.0), series("a", 7, |_| 90.0), series("a", 7, |_| 1000.0));
        let c = assess_idle(&i, &m, 5.0, now());
        assert_eq!(c.level, IdleLevel::Idle);
        assert!(!c.memory_applies);
        assert!(c.coverage_days > 6.9);
        // 1000 B/s × 8 / 0.48 Gbps
        assert!((c.network_pct.unwrap() - 8000.0 / 0.48e9 * 100.0).abs() < 1e-9);
    }

    #[test]
    fn cpu_p95_drives_level_with_margin() {
        let i = inst("a", MICRO_SHAPE, "RUNNING");
        // 95%는 10%, 상위 5%만 80% → p95는 10% 이하 영역에 머무른다.
        let spikes = |i: usize| if i % 100 < 4 { 80.0 } else { 10.0 };
        let c = assess_idle(&i, &metrics(series("a", 7, spikes), HashMap::new(), series("a", 7, |_| 0.0)), 5.0, now());
        assert_eq!(c.cpu_p95_pct, Some(10.0));
        assert_eq!(c.level, IdleLevel::Idle);
        // 상위 6%가 80% → p95가 80%가 되어 안전.
        let spikes = |i: usize| if i % 100 < 6 { 80.0 } else { 10.0 };
        let c = assess_idle(&i, &metrics(series("a", 7, spikes), HashMap::new(), series("a", 7, |_| 0.0)), 5.0, now());
        assert_eq!(c.level, IdleLevel::Safe);
        // 22%는 기준(20) + 여유(5) 안쪽 → 근접.
        let c = assess_idle(&i, &metrics(series("a", 7, |_| 22.0), HashMap::new(), series("a", 7, |_| 0.0)), 5.0, now());
        assert_eq!(c.level, IdleLevel::Near);
        let c = assess_idle(&i, &metrics(series("a", 7, |_| 22.0), HashMap::new(), series("a", 7, |_| 0.0)), 0.0, now());
        assert_eq!(c.level, IdleLevel::Safe, "여유 0이면 근접 단계 없음");
    }

    #[test]
    fn a1_memory_counts_and_any_busy_metric_makes_it_safe() {
        let i = inst("b", A1_SHAPE, "RUNNING");
        let busy_mem = metrics(series("b", 7, |_| 2.0), series("b", 7, |_| 60.0), series("b", 7, |_| 0.0));
        assert_eq!(assess_idle(&i, &busy_mem, 5.0, now()).level, IdleLevel::Safe);
        let idle_mem = metrics(series("b", 7, |_| 2.0), series("b", 7, |_| 10.0), series("b", 7, |_| 0.0));
        let c = assess_idle(&i, &idle_mem, 5.0, now());
        assert_eq!(c.level, IdleLevel::Idle);
        assert!(c.memory_applies);
        // 네트워크가 대역폭의 30% → 안전. 4 Gbps의 30% = 150,000,000 B/s
        let busy_net = metrics(series("b", 7, |_| 2.0), series("b", 7, |_| 10.0), series("b", 7, |_| 150_000_000.0));
        let c = assess_idle(&i, &busy_net, 5.0, now());
        assert!((c.network_pct.unwrap() - 30.0).abs() < 1e-9);
        assert_eq!(c.level, IdleLevel::Safe);
    }

    #[test]
    fn insufficient_and_not_applicable() {
        let m = metrics(series("a", 3, |_| 1.0), HashMap::new(), HashMap::new());
        let c = assess_idle(&inst("a", MICRO_SHAPE, "RUNNING"), &m, 5.0, now());
        assert_eq!(c.level, IdleLevel::Insufficient, "3일치뿐");
        let c = assess_idle(&inst("zz", MICRO_SHAPE, "RUNNING"), &m, 5.0, now());
        assert_eq!(c.level, IdleLevel::Insufficient, "지표 없음");
        assert!(c.notes[0].contains("Cloud Agent"));
        assert_eq!(assess_idle(&inst("a", "VM.Standard.E4.Flex", "RUNNING"), &m, 5.0, now()).level, IdleLevel::NotApplicable);
        assert_eq!(assess_idle(&inst("a", MICRO_SHAPE, "STOPPED"), &m, 5.0, now()).level, IdleLevel::NotApplicable);
    }

    #[test]
    fn old_points_outside_window_are_ignored() {
        // 10일치 중 앞 3일은 바쁨, 최근 7일은 한가 → 유휴.
        let n_recent = 7 * 24 * 12;
        let total = 10 * 24 * 12;
        let m = metrics(series("a", 10, |i| if i < total - n_recent { 90.0 } else { 1.0 }), HashMap::new(), series("a", 10, |_| 0.0));
        assert_eq!(assess_idle(&inst("a", MICRO_SHAPE, "RUNNING"), &m, 5.0, now()).level, IdleLevel::Idle);
    }

    fn fetched(instances: Vec<Instance>, m: Metrics) -> Fetched {
        Fetched {
            compartments: Ok(vec![Compartment { id: "ocid1.compartment.oc1..c".into(), name: "dev".into() }]),
            instances: Ok(instances),
            vnics: Ok(HashMap::from([(
                "a".to_string(),
                Vnic { public_ip: Some("203.0.113.9".into()), private_ip: Some("10.0.0.2".into()), is_primary: Some(true) },
            )])),
            metrics: m,
        }
    }

    fn ctx(expected: &[Expected]) -> Context<'_> {
        Context { region: "ap-chuncheon-1", tenancy: "ocid1.tenancy.oc1..t", expected, margin_pct: 5.0, now: now() }
    }

    #[test]
    fn snapshot_ok_and_rows() {
        let busy = metrics(series("a", 7, |_| 50.0), series("a", 7, |_| 50.0), series("a", 7, |_| 0.0));
        let s = build_snapshot(fetched(vec![inst("a", MICRO_SHAPE, "RUNNING")], busy), &ctx(&[]));
        assert_eq!(s.health, Health::Ok);
        let r = &s.instances[0];
        assert_eq!(r.public_ip.as_deref(), Some("203.0.113.9"));
        assert_eq!(r.compartment, "(루트)");
        assert_eq!(r.cpu_hourly.len(), HOURS);
        assert!(r.cpu_hourly.iter().all(|v| *v == Some(50.0)));
        assert_eq!(r.cpu_24h_avg, Some(50.0));
        assert_eq!(s.summary, "정상 · 인스턴스 1개 · 실행 1");
    }

    #[test]
    fn idle_risk_is_warning() {
        let idle = metrics(series("a", 7, |_| 1.0), HashMap::new(), series("a", 7, |_| 0.0));
        let s = build_snapshot(fetched(vec![inst("a", MICRO_SHAPE, "RUNNING")], idle), &ctx(&[]));
        assert_eq!(s.health, Health::Warning);
        assert!(s.summary.contains("회수 위험 1"));
        assert!(s.instances[0].issue.as_ref().unwrap().contains("회수"));
    }

    #[test]
    fn expected_running_stopped_or_missing_is_error() {
        let exp = vec![Expected { id: "a".into(), name: "vm-a".into() }];
        let empty = || metrics(HashMap::new(), HashMap::new(), HashMap::new());
        let s = build_snapshot(fetched(vec![inst("a", MICRO_SHAPE, "STOPPED")], empty()), &ctx(&exp));
        assert_eq!(s.health, Health::Error);
        assert!(s.instances[0].expected_running);
        assert!(s.summary.contains("멈춤 1"));

        let s = build_snapshot(fetched(vec![inst("a", MICRO_SHAPE, "STARTING")], empty()), &ctx(&exp));
        assert_eq!(s.health, Health::Warning, "전환 중은 경고");

        // 감시 대상이 아닌 멈춘 인스턴스는 정상.
        let s = build_snapshot(fetched(vec![inst("a", MICRO_SHAPE, "STOPPED")], empty()), &ctx(&[]));
        assert_eq!(s.health, Health::Ok);

        let s = build_snapshot(fetched(vec![inst("a", MICRO_SHAPE, "TERMINATED")], empty()), &ctx(&exp));
        assert_eq!(s.health, Health::Error);
        assert!(s.instances.is_empty(), "종료된 인스턴스는 목록에서 뺀다");
        assert!(s.problems[0].contains("vm-a"));
    }

    #[test]
    fn fetch_failures_are_errors_but_vnic_permission_is_note() {
        let mut f = fetched(vec![inst("a", MICRO_SHAPE, "RUNNING")], metrics(HashMap::new(), HashMap::new(), HashMap::new()));
        f.vnics = Err(ApiError::Permission { status: 404, code: "NotAuthorizedOrNotFound".into(), message: "x".into() });
        let s = build_snapshot(f, &ctx(&[]));
        assert_eq!(s.health, Health::Ok);
        assert_eq!(s.notes.len(), 1);

        let mut f = fetched(vec![], metrics(HashMap::new(), HashMap::new(), HashMap::new()));
        f.metrics.cpu = Err(ApiError::Network("timeout".into()));
        let s = build_snapshot(f, &ctx(&[]));
        assert_eq!(s.health, Health::Error);
        assert!(s.summary.starts_with("오류 — CPU 지표"));

        let mut f = fetched(vec![], metrics(HashMap::new(), HashMap::new(), HashMap::new()));
        f.instances = Err(ApiError::Auth { status: 401, code: "NotAuthenticated".into(), message: "m".into() });
        let s = build_snapshot(f, &ctx(&[Expected { id: "a".into(), name: "x".into() }]));
        assert_eq!(s.health, Health::Error);
        assert_eq!(s.problems.len(), 1, "목록 조회 실패 시 '찾지 못함' 오류를 덧붙이지 않는다");
    }

    #[test]
    fn rows_sorted_problem_first() {
        let exp = vec![Expected { id: "z".into(), name: "vm-z".into() }];
        let list = vec![inst("a", MICRO_SHAPE, "RUNNING"), inst("z", MICRO_SHAPE, "STOPPED")];
        let s = build_snapshot(fetched(list, metrics(HashMap::new(), HashMap::new(), HashMap::new())), &ctx(&exp));
        assert_eq!(s.instances[0].id, "z");
    }

    #[test]
    fn tooltip_is_truncated() {
        let mut s = Snapshot::message(Health::Error, "가".repeat(300), "r", 5.0);
        s.summary = summary_line(&s);
        assert!(tooltip(&s).chars().count() <= 120);
        assert!(Snapshot::pending().refreshing);
    }
}
