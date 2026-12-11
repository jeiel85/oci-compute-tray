"use strict";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);
const HEALTH_LABEL = { ok: "정상", warning: "경고", error: "오류", unconfigured: "설정 필요" };
const STATE_LABEL = {
  RUNNING: "실행 중",
  STOPPED: "중지됨",
  STOPPING: "중지 중",
  STARTING: "시작 중",
  PROVISIONING: "생성 중",
  MOVING: "이동 중",
  CREATING_IMAGE: "이미지 생성 중",
  TERMINATING: "종료 중",
  TERMINATED: "종료됨",
};
const IDLE_LABEL = {
  idle: "회수 기준 충족",
  near: "회수 기준 근접",
  safe: "회수 위험 없음",
  insufficient: "판정 보류",
  not_applicable: "",
};

let snapshot = null;
const openRows = new Set();

/** 요소를 만든다. 문자열 자식은 textContent로 넣어 HTML 주입을 막는다. */
function h(tag, attrs = {}, ...children) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v == null || v === false) continue;
    if (k === "class") el.className = v;
    // CSP(style-src 'self')는 style 속성 문자열을 막으므로 CSSOM으로 넣는다.
    else if (k === "style") el.style.cssText = v;
    else if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
    else el.setAttribute(k, v === true ? "" : v);
  }
  for (const c of children.flat()) {
    if (c == null || c === false) continue;
    el.append(c instanceof Node ? c : document.createTextNode(String(c)));
  }
  return el;
}

const SVG_NS = "http://www.w3.org/2000/svg";
function s(tag, attrs = {}, ...children) {
  const el = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, v);
  for (const c of children.flat()) if (c) el.append(c);
  return el;
}

const pct = (p, digits = 1) => (p == null ? "–" : `${p < 1 && p > 0 ? p.toFixed(2) : p.toFixed(digits)}%`);
const num = (n) => (n == null ? "–" : Number.isInteger(n) ? String(n) : n.toFixed(1));

function relTime(iso) {
  if (!iso) return "–";
  const diff = (Date.now() - new Date(iso).getTime()) / 1000;
  if (diff < 60) return "방금";
  if (diff < 3600) return `${Math.floor(diff / 60)}분 전`;
  if (diff < 86400) return `${Math.floor(diff / 3600)}시간 전`;
  if (diff < 86400 * 30) return `${Math.floor(diff / 86400)}일 전`;
  return new Date(iso).toLocaleDateString("ko-KR");
}
const fullTime = (iso) => (iso ? new Date(iso).toLocaleString("ko-KR") : "");
const shortAd = (ad) => (ad ? ad.split(":").pop().replace(/^.*-(AD-\d+)$/, "$1") : "–");

function toast(msg) {
  const t = $("toast");
  t.textContent = msg;
  t.hidden = false;
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => (t.hidden = true), 3200);
}

function openLink(link) {
  invoke("open_link", { link }).catch((e) => toast(String(e)));
}

function copy(text, label) {
  navigator.clipboard.writeText(text).then(
    () => toast(`${label}을(를) 복사했습니다`),
    () => toast("클립보드에 복사하지 못했습니다"),
  );
}

// ------------------------------------------------------------------ 렌더링

function render(snap) {
  snapshot = snap;
  document.body.classList.toggle("refreshing", snap.refreshing);
  $("refresh").disabled = snap.refreshing;

  const pill = $("health");
  pill.className = `pill h-${snap.health}`;
  pill.textContent = snap.refreshing && !snap.fetched_at ? "불러오는 중" : HEALTH_LABEL[snap.health];
  $("fetched").textContent = snap.fetched_at
    ? `${relTime(snap.fetched_at)} 갱신 · ${new Date(snap.fetched_at).toLocaleTimeString("ko-KR")}`
    : "";
  $("fetched").title = fullTime(snap.fetched_at);
  $("region").textContent = snap.region ? `리전 ${snap.region}` : "";
  $("open-console").hidden = !snap.region;

  renderProblems(snap);
  renderKpis(snap);
  renderInstances(snap);
}

function renderProblems(snap) {
  const box = $("problems");
  box.replaceChildren();
  box.hidden = snap.problems.length === 0;
  box.classList.toggle("unconfigured", snap.health === "unconfigured");
  for (const p of snap.problems) box.append(h("p", {}, p));
  if (snap.health === "unconfigured" || snap.problems.some((p) => /키|인증|OCID|지문/.test(p))) {
    box.append(h("button", { class: "primary", onclick: openSettings }, "설정 열기"));
  }
  const notes = $("notes");
  notes.replaceChildren(...snap.notes.map((n) => h("p", {}, n)));
  notes.hidden = snap.notes.length === 0;
}

function renderKpis(snap) {
  const list = snap.instances;
  const has = !!snap.fetched_at;
  const running = list.filter((i) => i.state === "RUNNING");
  $("kpi-count").textContent = has ? String(list.length) : "–";
  $("kpi-count-sub").textContent = has ? `실행 ${running.length} · 그 외 ${list.length - running.length}` : "";

  const expected = list.filter((i) => i.expected_running);
  const down = expected.filter((i) => i.health === "error").length;
  const exEl = $("kpi-expected");
  exEl.textContent = has ? `${expected.length - down}/${expected.length}` : "–";
  exEl.className = "kpi-value" + (down ? " h-error" : "");
  $("kpi-expected-sub").textContent = !has ? "" : expected.length === 0 ? "항목을 펼쳐 감시를 켜세요" : down ? `멈춤 ${down}개` : "모두 실행 중";

  const idle = list.filter((i) => i.idle.level === "idle").length;
  const near = list.filter((i) => i.idle.level === "near").length;
  const free = list.filter((i) => i.always_free_shape).length;
  const idleEl = $("kpi-idle");
  idleEl.textContent = has ? String(idle + near) : "–";
  idleEl.className = "kpi-value" + (idle + near ? " h-warning" : "");
  $("kpi-idle-sub").textContent = has
    ? [idle ? `기준 충족 ${idle}` : null, near ? `근접 ${near}` : null, `Always Free shape ${free}개`].filter(Boolean).join(" · ")
    : "";

  const avg = (xs) => (xs.length ? xs.reduce((a, b) => a + b, 0) / xs.length : null);
  const cpu = avg(running.map((i) => i.cpu_24h_avg).filter((v) => v != null));
  const mem = avg(running.map((i) => i.memory_24h_avg).filter((v) => v != null));
  $("kpi-cpu").textContent = has ? pct(cpu) : "–";
  $("kpi-cpu-sub").textContent = has ? `메모리 평균 ${pct(mem)} · 실행 중 기준` : "";
}

/** 0~100% 고정 축 스파크라인. 데이터가 없는 시간(null)에서는 선을 끊는다. */
function sparkline(values, kind, threshold) {
  const W = 130, H = 26;
  const step = W / (values.length - 1);
  const y = (v) => H - 1 - (Math.min(100, Math.max(0, v)) / 100) * (H - 2);
  let line = "", area = "", seg = [];
  const flush = () => {
    if (seg.length === 0) return;
    const d = seg.map(([x, yy], i) => `${i ? "L" : "M"}${x.toFixed(1)},${yy.toFixed(1)}`).join("");
    line += d;
    area += `${d}L${seg[seg.length - 1][0].toFixed(1)},${H}L${seg[0][0].toFixed(1)},${H}Z`;
    seg = [];
  };
  values.forEach((v, i) => (v == null ? flush() : seg.push([i * step, y(v)])));
  flush();
  return s("svg", { class: `spark ${kind}`, viewBox: `0 0 ${W} ${H}`, preserveAspectRatio: "none" },
    s("path", { class: "area", d: area || "M0,0" }),
    s("path", { class: "line", d: line || "M0,0" }),
    threshold != null ? s("line", { class: "thr", x1: 0, x2: W, y1: y(threshold), y2: y(threshold) }) : null,
  );
}

function stateClass(state) {
  if (state === "RUNNING") return "running";
  if (state === "STOPPED") return "stopped";
  if (state === "TERMINATING" || state === "TERMINATED") return "bad";
  return "transition";
}

function shapeText(i) {
  const parts = [i.shape.replace(/^VM\.Standard\./, "")];
  if (i.ocpus != null) parts.push(`${num(i.ocpus)} OCPU`);
  if (i.memory_gb != null) parts.push(`${num(i.memory_gb)} GB`);
  return parts.join(" · ");
}

function metricCell(label, values, avg, kind, threshold) {
  const has = values.some((v) => v != null);
  return h("div", { class: "metric" },
    h("div", { class: "label" }, h("span", {}, label), h("b", {}, has ? pct(avg) : "–")),
    has ? sparkline(values, kind, threshold) : h("span", { class: "muted small" }, "지표 없음"),
  );
}

function renderInstances(snap) {
  const list = $("instances");
  list.replaceChildren();
  $("instances-count").textContent = snap.instances.length ? `· ${snap.instances.length}개 · 24시간` : "";
  const empty = $("instances-empty");
  empty.hidden = snap.instances.length > 0;
  empty.textContent = snap.refreshing
    ? "불러오는 중…"
    : snap.fetched_at
      ? `${snap.region} 리전에 인스턴스가 없습니다`
      : "연결 정보와 API 키를 설정하면 여기에 표시됩니다";

  for (const i of snap.instances) {
    const open = openRows.has(i.id);
    const item = h("div", { class: `inst${open ? " open" : ""}` });
    const sub = [shapeText(i), shortAd(i.availability_domain), i.compartment !== "(루트)" ? i.compartment : null]
      .filter(Boolean).join(" · ");
    const idleLabel = IDLE_LABEL[i.idle.level];
    const row = h("div", { class: "inst-row", role: "button", tabindex: "0" },
      h("div", { class: "inst-name" },
        h("strong", { class: `h-${i.health}`, title: i.name }, i.name, i.expected_running ? h("span", { class: "tag", title: "실행 중이어야 하는 인스턴스" }, "감시") : null),
        h("span", { class: "sub", title: i.shape }, sub),
        i.issue ? h("span", { class: `issue h-${i.health}`, title: i.issue }, i.issue) : null,
      ),
      metricCell("CPU", i.cpu_hourly, i.cpu_24h_avg, "cpu", i.always_free_shape ? snap.idle_threshold_pct : null),
      metricCell("메모리", i.memory_hourly, i.memory_24h_avg, "mem", null),
      h("div", { class: "ip hide-sm", title: i.public_ip ? "공인 IP" : "공인 IP 없음" }, i.public_ip || h("span", { class: "muted" }, i.state === "RUNNING" ? "공인 IP 없음" : "–")),
      h("div", { class: "hide-sm state-col" },
        h("span", { class: `state ${stateClass(i.state)}` }, STATE_LABEL[i.state] || i.state),
        idleLabel ? h("span", { class: `idle-tag ${i.idle.level === "insufficient" ? "insufficient" : i.idle.level}` }, idleLabel) : null,
      ),
      h("span", { class: "chev" }, "›"),
    );
    const toggle = () => {
      if (openRows.has(i.id)) openRows.delete(i.id);
      else openRows.add(i.id);
      renderInstances(snapshot);
    };
    row.addEventListener("click", toggle);
    row.addEventListener("keydown", (e) => (e.key === "Enter" || e.key === " ") && (e.preventDefault(), toggle()));
    item.append(row);
    if (open) item.append(renderDetail(i, snap));
    list.append(item);
  }
}

function panel(title, ...body) {
  return h("div", { class: "panel" }, h("h3", {}, title), ...body);
}
const line = (k, v, title) => h("div", { class: "kv-line small" }, h("span", { class: "muted" }, k), h("span", { title: title || (typeof v === "string" ? v : null) }, v));

function gauge(label, value, applies, snap) {
  const thr = snap.idle_threshold_pct;
  const near = thr + snap.idle_margin_pct;
  const cls = value == null ? "" : value < thr ? "low" : value < near ? "near" : "";
  const scale = Math.max(100, value || 0);
  return h("div", { class: "gauge small" },
    h("div", { class: "kv-line" },
      h("span", { class: "muted" }, label, applies ? null : " (판정 제외)"),
      h("b", {}, value == null ? "–" : pct(value, 2))),
    h("div", { class: "bar" },
      h("span", { class: cls, style: `width:${value == null ? 0 : Math.max(1, (value / scale) * 100).toFixed(1)}%` }),
      h("i", { style: `left:${((thr / scale) * 100).toFixed(1)}%`, title: `기준 ${thr}%` }),
      snap.idle_margin_pct > 0 ? h("i", { class: "margin", style: `left:${((near / scale) * 100).toFixed(1)}%`, title: `근접 ${near}%` }) : null,
    ),
  );
}

function renderDetail(i, snap) {
  const box = h("div", { class: "detail" });
  const idle = i.idle;
  if (idle.level === "not_applicable") {
    box.append(panel("7일 유휴 판정",
      h("p", { class: "muted small" }, i.always_free_shape
        ? "실행 중일 때만 판정합니다."
        : "Always Free shape(VM.Standard.E2.1.Micro, VM.Standard.A1.Flex)가 아니어서 회수 기준을 적용하지 않습니다."),
    ));
  } else {
    box.append(panel("7일 유휴 판정",
      h("p", { class: `small idle-tag ${idle.level}` }, IDLE_LABEL[idle.level]),
      gauge("CPU 95백분위", idle.cpu_p95_pct, true, snap),
      gauge("네트워크(대역폭 대비)", idle.network_pct, true, snap),
      gauge("메모리 평균", idle.memory_pct, idle.memory_applies, snap),
      line("지표 기간", `${idle.coverage_days.toFixed(1)}일`),
      ...idle.notes.map((n) => h("p", { class: "small muted" }, n)),
    ));
  }
  box.append(panel("인스턴스",
    line("상태", STATE_LABEL[i.state] || i.state),
    line("shape", i.shape),
    line("OCPU · 메모리", `${num(i.ocpus)} OCPU · ${num(i.memory_gb)} GB`),
    line("네트워크 대역폭", i.bandwidth_gbps != null ? `${num(i.bandwidth_gbps)} Gbps` : "–"),
    line("가용 도메인", shortAd(i.availability_domain), i.availability_domain),
    i.fault_domain ? line("장애 도메인", i.fault_domain) : null,
    line("컴파트먼트", i.compartment),
    line("생성", i.time_created ? new Date(i.time_created).toLocaleDateString("ko-KR") : "–", fullTime(i.time_created)),
  ));
  box.append(panel("네트워크",
    line("공인 IP", i.public_ip || "없음"),
    line("사설 IP", i.private_ip || "–"),
    line("OCID", i.id),
  ));
  const toggle = h("input", { type: "checkbox" });
  toggle.checked = i.expected_running;
  toggle.addEventListener("change", async () => {
    try {
      await invoke("set_expected", { id: i.id, name: i.name, expected: toggle.checked });
      toast(toggle.checked ? `'${i.name}' 감시를 켰습니다. 멈추면 오류로 표시합니다` : `'${i.name}' 감시를 껐습니다`);
    } catch (e) {
      toggle.checked = !toggle.checked;
      toast(String(e));
    }
  });
  box.append(h("div", { class: "detail-actions" },
    h("label", { class: "toggle" }, toggle, "실행 중이어야 함(멈추면 오류)"),
    h("button", { class: "ghost", onclick: () => openLink({ kind: "instance", id: i.id }) }, "콘솔에서 열기 ↗"),
    i.public_ip ? h("button", { class: "ghost", onclick: () => copy(i.public_ip, "공인 IP") }, "공인 IP 복사") : null,
    h("button", { class: "ghost", onclick: () => copy(i.id, "OCID") }, "OCID 복사"),
  ));
  return box;
}

// ------------------------------------------------------------------ 설정

function openSettings() {
  $("settings").classList.add("open");
  $("settings").setAttribute("aria-hidden", "false");
  $("scrim").hidden = false;
  // 설정이 열려 있는 동안 뒤쪽 대시보드는 스크롤되지 않게 한다.
  document.documentElement.classList.add("drawer-open");
  loadSettings();
}

function closeSettings() {
  $("settings").classList.remove("open");
  $("settings").setAttribute("aria-hidden", "true");
  $("scrim").hidden = true;
  document.documentElement.classList.remove("drawer-open");
}

function settingsMsg(text, kind = "") {
  const el = $("settings-msg");
  el.textContent = text;
  el.className = `small ${kind}`;
}

function fillSettings(view) {
  const st = $("key-state");
  const s = view.settings;
  if (view.key_error) {
    st.textContent = `자격 증명 관리자 오류: ${view.key_error}`;
    st.className = "small none";
  } else if (view.has_key) {
    const mismatch = s.fingerprint && view.key_fingerprint && s.fingerprint !== view.key_fingerprint;
    st.textContent = mismatch
      ? `⚠ 저장된 키의 지문(${view.key_fingerprint})이 설정의 지문과 다릅니다`
      : `✓ 개인키가 저장되어 있습니다 · 지문 ${view.key_fingerprint}`;
    st.className = `small ${mismatch ? "none" : "ok"}`;
  } else {
    st.textContent = "저장된 개인키가 없습니다";
    st.className = "small none";
  }
  $("delete-key").disabled = !view.has_key;
  $("tenancy").value = s.tenancy_ocid;
  $("user").value = s.user_ocid;
  $("region-input").value = s.region;
  $("fingerprint").value = s.fingerprint;
  $("refresh-minutes").value = s.refresh_minutes;
  $("margin").value = s.idle_margin_pct;
  $("autostart").checked = view.autostart;
  if (view.autostart_error) settingsMsg(`자동 실행 상태 확인 실패: ${view.autostart_error}`, "err");
}

async function loadSettings() {
  try {
    fillSettings(await invoke("get_settings"));
  } catch (e) {
    settingsMsg(String(e), "err");
  }
}

$("apply-preview").addEventListener("click", async () => {
  try {
    const p = await invoke("parse_config_preview", { text: $("preview").value });
    if (p.tenancy_ocid) $("tenancy").value = p.tenancy_ocid;
    if (p.user_ocid) $("user").value = p.user_ocid;
    if (p.fingerprint) $("fingerprint").value = p.fingerprint;
    if (p.region) $("region-input").value = p.region;
    $("preview").value = "";
    settingsMsg("연결 정보를 채웠습니다. '설정 저장'을 누르세요", "ok");
  } catch (e) {
    settingsMsg(String(e), "err");
  }
});

$("conn-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const settings = {
    tenancy_ocid: $("tenancy").value.trim(),
    user_ocid: $("user").value.trim(),
    fingerprint: $("fingerprint").value.trim(),
    region: $("region-input").value.trim(),
    refresh_minutes: Number($("refresh-minutes").value),
    idle_margin_pct: Number($("margin").value),
    expected_running: [],
  };
  try {
    fillSettings(await invoke("save_settings", { settings }));
    settingsMsg("설정을 저장했습니다. 새로고침합니다…", "ok");
  } catch (err) {
    settingsMsg(String(err), "err");
  }
});

$("key-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const input = $("pem");
  if (!input.value.trim()) return settingsMsg("개인키(PEM) 내용을 붙여넣으세요", "err");
  try {
    fillSettings(await invoke("save_key", { pem: input.value }));
    settingsMsg("개인키를 저장했습니다. 새로고침합니다…", "ok");
  } catch (err) {
    settingsMsg(String(err), "err");
  } finally {
    input.value = "";
  }
});

$("delete-key").addEventListener("click", async () => {
  if (!confirm("저장된 API 개인키를 자격 증명 관리자에서 삭제할까요?")) return;
  try {
    fillSettings(await invoke("delete_key"));
    settingsMsg("개인키를 삭제했습니다", "ok");
  } catch (err) {
    settingsMsg(String(err), "err");
  }
});

$("autostart").addEventListener("change", async (e) => {
  try {
    fillSettings(await invoke("set_autostart", { enabled: e.target.checked }));
    settingsMsg(e.target.checked ? "Windows 시작 시 자동 실행을 켰습니다" : "자동 실행을 껐습니다", "ok");
  } catch (err) {
    e.target.checked = !e.target.checked;
    settingsMsg(String(err), "err");
  }
});

$("open-settings").addEventListener("click", openSettings);
$("close-settings").addEventListener("click", closeSettings);
$("scrim").addEventListener("click", closeSettings);
document.addEventListener("keydown", (e) => e.key === "Escape" && closeSettings());
$("open-keys-page").addEventListener("click", () => openLink({ kind: "api_key_doc" }));
$("open-console").addEventListener("click", () => openLink({ kind: "instances" }));
$("open-doc").addEventListener("click", () => openLink({ kind: "free_tier_doc" }));
$("refresh").addEventListener("click", () => invoke("refresh_now").catch((e) => toast(String(e))));

// 상대 시간 표기를 1분마다 갱신
setInterval(() => snapshot && !snapshot.refreshing && render(snapshot), 60_000);

listen("snapshot", (e) => render(e.payload));

invoke("get_snapshot").then((snap) => {
  render(snap);
  if (snap.health === "unconfigured" && !snap.refreshing) openSettings();
});
