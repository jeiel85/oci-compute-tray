//! 앱 셸: Tauri 빌더, 공유 상태, 주기 새로고침 루프, 웹뷰 IPC 명령.
//! 데이터를 가져오고(oci) 판정하는(status) 일은 각 모듈에 맡기고,
//! 여기서는 순서를 정하고 결과를 트레이·창에 전달하기만 한다.

mod oci;
mod settings;
mod status;
mod tray;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use chrono::Utc;
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_opener::OpenerExt as _;
use tokio::sync::Notify;

use oci::model::{group_by_resource, SeriesByResource};
use oci::signer::{self, RequestSigner};
use oci::{ApiError, Client, Instance, Vnic};
use settings::Settings;
use status::{Expected, Health, Metrics, Snapshot};

const SNAPSHOT_EVENT: &str = "snapshot";
const FREE_TIER_DOC: &str = "https://docs.oracle.com/en-us/iaas/Content/FreeTier/freetier_topic-Always_Free_Resources.htm";
const API_KEY_DOC: &str = "https://docs.oracle.com/en-us/iaas/Content/API/Concepts/apisigningkey.htm";

struct AppState {
    settings: Mutex<Settings>,
    snapshot: Mutex<Snapshot>,
    /// 설정 파일이 깨졌을 때의 경고. 설정을 다시 저장하면 지운다.
    config_warning: Mutex<Option<String>>,
    config_path: PathBuf,
    wake: Notify,
}

pub(crate) fn show_dashboard(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        if let Err(e) = w.show().and_then(|_| w.set_focus()) {
            eprintln!("대시보드 창을 띄우지 못했습니다: {e}");
        }
    }
}

pub(crate) fn request_refresh(app: &AppHandle) {
    app.state::<AppState>().wake.notify_one();
}

fn publish(app: &AppHandle, snapshot: Snapshot) {
    tray::update(app, &snapshot);
    if let Err(e) = app.emit(SNAPSHOT_EVENT, &snapshot) {
        eprintln!("스냅숏 전달 실패: {e}");
    }
    *app.state::<AppState>().snapshot.lock().unwrap() = snapshot;
}

/// 설정과 키를 확인해 클라이언트를 만든다. 실패하면 그대로 화면에 띄울 스냅숏을 돌려준다.
fn prepare(settings: &Settings) -> Result<Client, Snapshot> {
    let msg = |h, m: String| Snapshot::message(h, m, &settings.region, settings.idle_margin_pct);
    let missing = settings.missing();
    if !missing.is_empty() {
        return Err(msg(
            Health::Unconfigured,
            format!("설정에서 {}을(를) 입력하세요.", missing.join(", ")),
        ));
    }
    let key = match settings::load_key() {
        Ok(Some(k)) => k,
        Ok(None) => {
            return Err(msg(Health::Unconfigured, "API 개인키가 없습니다. 설정에서 개인키(PEM)를 붙여넣으세요.".into()))
        }
        Err(e) => return Err(msg(Health::Error, format!("자격 증명 관리자에서 개인키를 읽지 못했습니다: {e}"))),
    };
    match signer::fingerprint_of_der(&key) {
        Ok(fp) if fp == settings.fingerprint => {}
        Ok(fp) => {
            return Err(msg(
                Health::Error,
                format!("저장된 개인키의 지문({fp})이 설정의 지문과 다릅니다. 맞는 키를 다시 저장하세요."),
            ))
        }
        Err(e) => return Err(msg(Health::Error, e)),
    }
    let key_id = signer::key_id(&settings.tenancy_ocid, &settings.user_ocid, &settings.fingerprint);
    let signer = RequestSigner::from_pkcs8_der(&key, key_id).map_err(|e| msg(Health::Error, e))?;
    Client::new(signer, settings.region.clone()).map_err(|e| msg(Health::Error, e.to_string()))
}

/// 여러 컴파트먼트 결과를 합친다. 하나라도 실패하면 첫 오류를 돌려준다.
fn merge<T>(results: Vec<Result<Vec<T>, ApiError>>) -> Result<Vec<T>, ApiError> {
    let mut out = Vec::new();
    for r in results {
        out.extend(r?);
    }
    Ok(out)
}

async fn fetch_metric(client: &Client, tenancy: &str, mql: &str) -> Result<SeriesByResource, ApiError> {
    let end = Utc::now();
    let start = end - chrono::Duration::days(status::IDLE_WINDOW_DAYS);
    client.metrics(tenancy, mql, start, end, "5m").await.map(group_by_resource)
}

/// 실행 중 인스턴스마다 대표 VNIC(주 VNIC 우선)를 가져온다.
async fn fetch_vnics(client: &Client, compartments: &[String], instances: &[Instance]) -> Result<HashMap<String, Vnic>, ApiError> {
    let running: HashSet<&str> =
        instances.iter().filter(|i| i.lifecycle_state == "RUNNING").map(|i| i.id.as_str()).collect();
    if running.is_empty() {
        return Ok(HashMap::new());
    }
    let attachments = merge(join_all(compartments.iter().map(|c| client.vnic_attachments(c))).await)?;
    let targets: Vec<(String, String)> = attachments
        .into_iter()
        .filter(|a| a.lifecycle_state == "ATTACHED" && running.contains(a.instance_id.as_str()))
        .filter_map(|a| a.vnic_id.map(|v| (a.instance_id, v)))
        .collect();
    let vnics = join_all(targets.iter().map(|(_, v)| client.vnic(v))).await;
    let mut out: HashMap<String, Vnic> = HashMap::new();
    for ((instance, _), vnic) in targets.into_iter().zip(vnics) {
        let vnic = vnic?;
        let replace = match out.get(&instance) {
            None => true,
            Some(cur) => cur.is_primary != Some(true) && vnic.is_primary == Some(true),
        };
        if replace {
            out.insert(instance, vnic);
        }
    }
    Ok(out)
}

async fn collect(client: &Client, settings: &Settings) -> Snapshot {
    let tenancy = settings.tenancy_ocid.as_str();
    let compartments = client.compartments(tenancy).await;
    let mut ids = vec![tenancy.to_string()];
    if let Ok(list) = &compartments {
        ids.extend(list.iter().map(|c| c.id.clone()));
    }
    let instances_fut = async { merge(join_all(ids.iter().map(|c| client.instances(c))).await) };
    let (instances, cpu, memory, net_in, net_out) = tokio::join!(
        instances_fut,
        fetch_metric(client, tenancy, "CpuUtilization[5m].mean()"),
        fetch_metric(client, tenancy, "MemoryUtilization[5m].mean()"),
        // 네트워크 바이트는 누적 카운터라 초당 증가량(rate)으로 바꾼다.
        fetch_metric(client, tenancy, "NetworksBytesIn[5m].rate()"),
        fetch_metric(client, tenancy, "NetworksBytesOut[5m].rate()"),
    );
    let vnics = match &instances {
        Ok(list) => fetch_vnics(client, &ids, list).await,
        Err(_) => Ok(HashMap::new()),
    };
    let fetched = status::Fetched {
        compartments,
        instances,
        vnics,
        metrics: Metrics { cpu, memory, net_in, net_out },
    };
    let ctx = status::Context {
        region: &settings.region,
        tenancy,
        expected: &settings.expected_running,
        margin_pct: settings.idle_margin_pct,
        now: Utc::now(),
    };
    status::build_snapshot(fetched, &ctx)
}

async fn refresh(app: &AppHandle) {
    let state = app.state::<AppState>();
    let in_progress = {
        let mut s = state.snapshot.lock().unwrap().clone();
        s.refreshing = true;
        s
    };
    publish(app, in_progress);

    let settings = state.settings.lock().unwrap().clone();
    let mut snapshot = match prepare(&settings) {
        Err(s) => s,
        Ok(client) => collect(&client, &settings).await,
    };
    if let Some(w) = state.config_warning.lock().unwrap().clone() {
        snapshot.problems.push(w);
        if snapshot.health == Health::Ok {
            snapshot.health = Health::Warning;
        }
        snapshot.summary = status::summary_line(&snapshot);
    }
    publish(app, snapshot);
}

async fn poll_loop(app: AppHandle) {
    loop {
        refresh(&app).await;
        let minutes = app.state::<AppState>().settings.lock().unwrap().refresh_minutes;
        let wake = &app.state::<AppState>().wake;
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(u64::from(minutes) * 60)) => {}
            _ = wake.notified() => {}
        }
    }
}

// ------------------------------------------------------------------ IPC 명령

#[derive(Serialize)]
struct SettingsView {
    settings: Settings,
    has_key: bool,
    /// 저장된 키에서 계산한 지문(공개 정보). 키 자체는 싣지 않는다.
    key_fingerprint: Option<String>,
    key_error: Option<String>,
    autostart: bool,
    autostart_error: Option<String>,
}

fn settings_view(app: &AppHandle, state: &AppState) -> SettingsView {
    let (has_key, key_fingerprint, key_error) = match settings::load_key() {
        Ok(Some(k)) => match signer::fingerprint_of_der(&k) {
            Ok(fp) => (true, Some(fp), None),
            Err(e) => (true, None, Some(e)),
        },
        Ok(None) => (false, None, None),
        Err(e) => (false, None, Some(e)),
    };
    let (autostart, autostart_error) = match app.autolaunch().is_enabled() {
        Ok(v) => (v, None),
        Err(e) => (false, Some(e.to_string())),
    };
    SettingsView {
        settings: state.settings.lock().unwrap().clone(),
        has_key,
        key_fingerprint,
        key_error,
        autostart,
        autostart_error,
    }
}

fn store_settings(state: &AppState, settings: Settings) -> Result<(), String> {
    settings.validate()?;
    settings::save(&state.config_path, &settings)?;
    *state.settings.lock().unwrap() = settings;
    *state.config_warning.lock().unwrap() = None;
    state.wake.notify_one();
    Ok(())
}

#[tauri::command]
fn get_snapshot(state: State<'_, AppState>) -> Snapshot {
    state.snapshot.lock().unwrap().clone()
}

#[tauri::command]
fn get_settings(app: AppHandle, state: State<'_, AppState>) -> SettingsView {
    settings_view(&app, &state)
}

/// 연결·조회 설정을 저장한다. 감시 대상 목록은 화면의 토글로만 바꾸므로 기존 값을 유지한다.
#[tauri::command]
fn save_settings(app: AppHandle, state: State<'_, AppState>, settings: Settings) -> Result<SettingsView, String> {
    let mut settings = settings.normalized();
    settings.expected_running = state.settings.lock().unwrap().expected_running.clone();
    store_settings(&state, settings)?;
    Ok(settings_view(&app, &state))
}

#[tauri::command]
fn parse_config_preview(text: String) -> Result<settings::ConfigPreview, String> {
    settings::parse_config_preview(&text)
}

/// 개인키(PEM)를 검증해 자격 증명 관리자에 저장한다. 설정의 지문이 비어 있으면 키에서 계산해 채우고,
/// 이미 있는 지문과 다르면 저장하지 않는다(다른 키를 붙여넣은 실수 방지).
#[tauri::command]
fn save_key(app: AppHandle, state: State<'_, AppState>, pem: String) -> Result<SettingsView, String> {
    let pem = zeroize::Zeroizing::new(pem);
    let imported = signer::import_private_key(&pem)?;
    let mut settings = state.settings.lock().unwrap().clone();
    if !settings.fingerprint.is_empty() && settings.fingerprint != imported.fingerprint {
        return Err(format!(
            "이 키의 지문({})이 설정의 지문({})과 다릅니다. OCI 콘솔에 등록한 키가 맞는지 확인하거나, 설정의 지문을 비우고 다시 저장하세요.",
            imported.fingerprint, settings.fingerprint
        ));
    }
    settings::store_key(&imported.pkcs8_der)?;
    if settings.fingerprint.is_empty() {
        settings.fingerprint = imported.fingerprint;
        store_settings(&state, settings)?;
    } else {
        state.wake.notify_one();
    }
    Ok(settings_view(&app, &state))
}

#[tauri::command]
fn delete_key(app: AppHandle, state: State<'_, AppState>) -> Result<SettingsView, String> {
    settings::delete_key()?;
    state.wake.notify_one();
    Ok(settings_view(&app, &state))
}

/// 인스턴스를 "실행 중이어야 함" 감시 대상에 넣거나 뺀다.
#[tauri::command]
fn set_expected(state: State<'_, AppState>, id: String, name: String, expected: bool) -> Result<(), String> {
    let mut settings = state.settings.lock().unwrap().clone();
    settings.expected_running.retain(|e| e.id != id);
    if expected {
        let name: String = name.chars().take(255).collect();
        settings.expected_running.push(Expected { id, name });
    }
    store_settings(&state, settings)
}

#[tauri::command]
fn set_autostart(app: AppHandle, state: State<'_, AppState>, enabled: bool) -> Result<SettingsView, String> {
    let launcher = app.autolaunch();
    let result = if enabled { launcher.enable() } else { launcher.disable() };
    result.map_err(|e| format!("자동 실행 설정을 바꾸지 못했습니다: {e}"))?;
    Ok(settings_view(&app, &state))
}

#[tauri::command]
fn refresh_now(state: State<'_, AppState>) {
    state.wake.notify_one();
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Link {
    Console,
    Instances,
    Instance { id: String },
    ApiKeyDoc,
    FreeTierDoc,
}

fn is_safe_token(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// 미리 정한 형태의 링크만 연다(임의 URL 실행 방지).
#[tauri::command]
fn open_link(app: AppHandle, state: State<'_, AppState>, link: Link) -> Result<(), String> {
    let region = state.settings.lock().unwrap().region.clone();
    let q = if is_safe_token(&region) { format!("?region={region}") } else { String::new() };
    let url = match link {
        Link::Console => format!("https://cloud.oracle.com/{q}"),
        Link::Instances => format!("https://cloud.oracle.com/compute/instances{q}"),
        Link::Instance { id } if is_safe_token(&id) && id.starts_with("ocid1.instance.") => {
            format!("https://cloud.oracle.com/compute/instances/{id}{q}")
        }
        Link::ApiKeyDoc => API_KEY_DOC.to_string(),
        Link::FreeTierDoc => FREE_TIER_DOC.to_string(),
        _ => return Err("열 수 없는 링크입니다".into()),
    };
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_dashboard(app)))
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, None))
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let config_path = app.path().app_config_dir()?.join("settings.json");
            let (settings, config_warning) = settings::load(&config_path);
            app.manage(AppState {
                settings: Mutex::new(settings),
                snapshot: Mutex::new(Snapshot::pending()),
                config_warning: Mutex::new(config_warning),
                config_path,
                wake: Notify::new(),
            });
            tray::create(app.handle())?;
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(poll_loop(handle));
            Ok(())
        })
        .on_window_event(|window, event| {
            // 창을 닫아도 앱은 트레이에 남는다. 종료는 트레이 메뉴에서.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_snapshot,
            get_settings,
            save_settings,
            parse_config_preview,
            save_key,
            delete_key,
            set_expected,
            set_autostart,
            refresh_now,
            open_link,
        ])
        .run(tauri::generate_context!())
        .expect("Tauri 앱 실행 실패");
}
