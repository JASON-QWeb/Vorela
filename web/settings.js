import { liveAudioSaver } from "./live-audio.js";
import { t, tr } from "./i18n.js";

export const el = (id) => document.getElementById(id);
const keyNames = {
  vidu: "Vidu API Key",
  llm: "语言模型密钥（本机模型可留空）",
  youtube: "YouTube Data API Key（仅内置弹幕接入需要）",
  douyin: "抖音 Cookie（选填，匿名连接受限时用）",
};
const incoming = location.hash.slice(1);
if (incoming) {
  sessionStorage.setItem("vorela.admin", incoming);
  history.replaceState(null, "", location.pathname);
}
export const token = sessionStorage.getItem("vorela.admin") || "";

export async function request(path, options = {}) {
  const headers = new Headers(options.headers);
  headers.set("Authorization", "Bearer " + token);
  const response = await fetch(path, { ...options, headers, cache: "no-store" });
  if (!response.ok) {
    const body = await response.json().catch(() => ({}));
    // raw keeps the backend's Chinese text for code that matches on it.
    const error = new Error(response.status === 401 ? t("请从 Vorela 应用打开控制台") : body.error ? tr(body.error) : t("请求失败（HTTP {0}）", response.status));
    error.status = response.status;
    error.raw = body.error || "";
    error.data = body;
    throw error;
  }
  return response;
}
export async function api(path, payload, method, signal) {
  const opts = { signal, method: method || (payload === undefined ? "GET" : "POST") };
  if (payload !== undefined) {
    opts.headers = { "Content-Type": "application/json" };
    opts.body = JSON.stringify(payload);
  }
  return (await request(path, opts)).json();
}

// WebKit needs the clipboard write to begin in the click, before the access request settles.
export function copyText(text) {
  if (typeof ClipboardItem !== "undefined" && navigator.clipboard.write) {
    const value = text.then((s) => new Blob([s], { type: "text/plain" }));
    return navigator.clipboard.write([new ClipboardItem({ "text/plain": value })]);
  }
  return text.then((s) => navigator.clipboard.writeText(s));
}

let timer;
export function notify(text) {
  el("notice").textContent = text;
  el("notice").hidden = false;
  clearTimeout(timer);
  timer = setTimeout(() => {
    el("notice").hidden = true;
  }, 6500);
}
export function enterClicks(input, button, withCommandKey = false) {
  let composing = false;
  input.addEventListener("compositionstart", () => { composing = true; });
  input.addEventListener("compositionend", () => { composing = false; });
  input.addEventListener("keydown", event => {
    if (event.key !== "Enter" || composing || event.isComposing || event.keyCode === 229) return;
    if (Boolean(event.ctrlKey || event.metaKey) !== withCommandKey || event.altKey || event.shiftKey) return;
    event.preventDefault();
    if (!event.repeat && !button.disabled) button.click();
  });
}
export function action(id, handler) {
  const button = typeof id === "string" ? el(id) : id;
  button.addEventListener("click", async (event) => {
    event.preventDefault();
    const node = event.currentTarget;
    if (node.dataset.working) return;
    node.dataset.working = "1";
    node.setAttribute("aria-busy", "true");
    try {
      await handler(event);
    } catch (e) {
      notify(e.message);
    } finally {
      delete node.dataset.working;
      node.removeAttribute("aria-busy");
    }
  });
}
export function confirmAction(title, desc, verb) {
  const dialog = el("confirm");
  if (dialog.open) return Promise.resolve(false);
  el("confirmTitle").textContent = title;
  el("confirmDesc").textContent = desc;
  el("yes").textContent = verb;
  return new Promise((resolve) => {
    dialog.addEventListener("close", () => resolve(dialog.returnValue === "yes"), { once: true });
    el("yes").onclick = () => dialog.close("yes");
    el("no").onclick = () => dialog.close("no");
    dialog.returnValue = "";
    dialog.showModal();
    el("no").focus();
  });
}
export let configuration;
export let deskBoot;
const retiredBoots = new Set();
const observedControls = new Map();
let readSequence = 0, lastFormLoad = 0, latestConfig;

// Config and status may be in flight across the same restart.
export function acceptDeskBoot(startedOn, boot) {
  if (!boot) return startedOn === deskBoot;
  if (boot === deskBoot) return true;
  if (retiredBoots.has(boot) || startedOn !== deskBoot) return false;
  if (deskBoot) retiredBoots.add(deskBoot);
  deskBoot = boot;
  observedControls.clear();
  latestConfig = undefined;
  lastFormLoad = 0;
  return true;
}

function newestConfig(data, request) {
  const previous = latestConfig?.data;
  if (previous && previous.boot_id === data.boot_id) {
    const douyin = (data.douyin_generation ?? 0) - (previous.douyin_generation ?? 0);
    const youtube = (data.youtube_generation ?? 0) - (previous.youtube_generation ?? 0);
    const saved = (data.settings.revision?.seq ?? 0) - (previous.settings.revision?.seq ?? 0);
    if (douyin < 0 || youtube < 0 || saved < 0) return previous;
    // A request issued first can reach the server after another window's edit.
    if (douyin === 0 && youtube === 0 && saved === 0 && request < latestConfig.request) return previous;
  }
  latestConfig = { data, request };
  return data;
}

const formBaseline = new Map();
const liveInputDrafts = new Set();
const displayedValue = field => field.type === "checkbox" ? field.checked : String(field.value);

function fillSettings(fields, submitted) {
  const form = el("settings");
  for (const [key, value] of Object.entries(fields)) {
    if (key === "revision") continue;
    const field = form.elements.namedItem(key);
    if (field?.name !== key) continue;
    if (field.type === "number" && liveInputDrafts.has(key)) {
      // These settings are integers. Refresh their baseline without assigning to a native edit in progress.
      formBaseline.set(key, String(value));
      continue;
    }
    const current = displayedValue(field);
    if (submitted?.get(key) === current) liveInputDrafts.delete(key);
    const formDraft = submitted?.has(key) && !liveAudio.supports(key) && current !== submitted.get(key);
    // Measure the normalized server value without disturbing the draft or its caret.
    const target = formDraft || liveInputDrafts.has(key) ? field.cloneNode(true) : field;
    if (target.type === "checkbox") target.checked = value;
    else target.value = Array.isArray(value) ? value.join("\n") : value;
    const baseline = displayedValue(target);
    formBaseline.set(key, baseline);
    if (formDraft && current !== baseline) dirty = true;
    if (current === baseline) liveInputDrafts.delete(key);
  }
}

function syncLiveForm(patch) {
  if (configuration) Object.assign(configuration.settings, patch);
  fillSettings(patch);
  onLiveUpdate();
}
const liveAudio = liveAudioSaver({
  write: (patch, path) => api(path, patch, "POST", AbortSignal.timeout(8000)),
  syncForm: syncLiveForm,
  conflict: () => notify(t("字幕设置已在其他窗口更改")),
  unsaved(error) {
    const node = el("liveAudioStatus");
    node.hidden = !error;
    node.textContent = error ? t("直播调控或音频设置尚未保存 · {0}", error.message) : "";
  },
});
export function pushLiveAudio(patch) {
  for (const key of Object.keys(patch)) liveInputDrafts.delete(key);
  liveAudio.push(patch);
}
function settingsReader(request) {
  const startedOn = deskBoot, initialOverlay = liveAudio.overlay();
  return (values, revision, subtitleRevision, controlsOnly) => {
    // A restarted service inherits only edits that are still pending here.
    const overlay = startedOn && startedOn !== deskBoot ? liveAudio.overlay() : initialOverlay;
    const local = overlay(values, subtitleRevision);
    const fields = controlsOnly ? {} : { ...values, ...local };
    const seq = revision?.boot === deskBoot && Number.isSafeInteger(revision?.seq) ? revision.seq : undefined;
    for (const [key, value] of Object.entries(values)) {
      if (!liveAudio.isLiveControl(key)) continue;
      const seen = observedControls.get(key) ?? { request: 0 };
      const laterRead = request >= seen.request;
      const versionsDiffer = seq !== undefined && seen.seq !== undefined && seq !== seen.seq;
      // The version orders saved values. Legacy responses use request order.
      if (versionsDiffer ? seq > seen.seq : laterRead) Object.assign(seen, { seq, value });
      // A read begun after a local write settled no longer needs that write's draft.
      if (laterRead) Object.assign(seen, { request, overlay });
      observedControls.set(key, seen);
    }
    for (const [key, seen] of observedControls) {
      if (controlsOnly && !Object.hasOwn(values, key)) continue;
      const drafts = seen.request === request ? local : seen.overlay();
      const caption = key === "subtitles" && subtitleRevision ? local.subtitles : undefined;
      fields[key] = caption ?? drafts[key] ?? seen.value;
    }
    return fields;
  };
}

function applyReadControls(fields) {
  if (!configuration) return;
  const changes = Object.entries(fields).filter(([key, value]) => value !== configuration.settings[key]);
  if (changes.length) syncLiveForm(Object.fromEntries(changes));
}

export function readLiveControls() {
  const read = settingsReader(++readSequence);
  return (status) => {
    if (status.live_controls) {
      applyReadControls(read(status.live_controls, status.settings_revision, status.subtitle_revision, true));
    }
  };
}
let dirty = false;
/** The settings form has edits that were not saved. */
export const settingsDirty = () => dirty || liveInputDrafts.size > 0 || liveAudio.hasPending();
let onUpdate = () => {}, onLiveUpdate = () => {};
const promptDocs = new Map();
const promptErrors = new Map();
const savingKeys = new Set();

function syncKeys(keys) {
  el("keys").replaceChildren();
  el("viduKey").replaceChildren();
  for (const [name, title] of Object.entries(keyNames)) {
    const wrap = document.createElement("div"),
      head = document.createElement("div"),
      label = document.createElement("label"),
      badge = document.createElement("span"),
      row = document.createElement("div"),
      input = document.createElement("input"),
      button = document.createElement("button");
    wrap.className = "key-item";
    head.className = "key-head";
    input.type = "password";
    input.autocomplete = "new-password";
    input.id = "key-" + name;
    label.htmlFor = input.id;
    label.textContent = t(title);
    badge.className = keys[name] ? "key-badge is-set" : "key-badge";
    badge.textContent = keys[name] ? t("已配置") : t("未配置");
    head.append(label, badge);
    input.placeholder = t("保存到项目 .env");
    button.type = "button";
    button.id = "save-key-" + name;
    button.disabled = savingKeys.has(name);
    button.textContent = t("保存");
    button.onclick = async () => {
      if (savingKeys.has(name)) return;
      if (!input.value.trim()) {
        notify(t("请先填写密钥"));
        return;
      }
      savingKeys.add(name);
      button.disabled = true;
      try {
        await api("/api/key/" + name, { value: input.value }, "PUT");
        input.value = "";
        await loadConfig({ keysOnly: true });
        notify(t("凭据已保存"));
      } catch (e) {
        notify(e.message);
      } finally {
        savingKeys.delete(name);
        // A config refresh can replace this key's button while the PUT is pending.
        el(button.id).disabled = false;
      }
    };
    row.className = "keyline";
    enterClicks(input, button);
    row.append(input, button);
    if (keys[name]) {
      const clear = document.createElement("button");
      clear.type = "button";
      clear.textContent = t("移除");
      clear.onclick = async () => {
        if (!(await confirmAction(t("移除凭据"), t("从项目 .env 文件中移除此密钥。"), t("移除")))) return;
        try {
          await api("/api/key/" + name, { value: "" }, "PUT");
          await loadConfig({ keysOnly: true });
        } catch (e) {
          notify(e.message);
        }
      };
      row.append(clear);
    }
    wrap.append(head, row);
    el(name === "vidu" ? "viduKey" : "keys").append(wrap);
  }
}

function applyKeys(d) {
  configuration.keys = d.keys;
  configuration.boot_id = d.boot_id;
  configuration.douyin_generation = d.douyin_generation;
  configuration.youtube_generation = d.youtube_generation;
  // Another desk may have changed the source while this desk was saving a key.
  for (const name of ["live_platform", "douyin_room", "youtube_video"]) {
    configuration.settings[name] = d.settings[name];
  }
  syncKeys(d.keys);
  onUpdate();
}

function syncLanguageUI(lang) {
  const isEn = lang === "en";
  document.querySelectorAll(".lang-zh").forEach((n) => (n.hidden = isEn));
  document.querySelectorAll(".lang-en").forEach((n) => (n.hidden = !isEn));
  const chip = el("langChip");
  if (chip) chip.textContent = isEn ? t("英文直播 · EN") : t("中文直播 · ZH");
  showPrompt(lang);
}

// Shows only the comment-source fields for the chosen platform.
function syncPlatformUI(platform) {
  document.querySelectorAll("[data-platform]").forEach((n) => (n.hidden = n.dataset.platform !== platform));
}

function promptPath(id, lang) {
  return "/api/prompts/" + encodeURIComponent(id) + "/" + lang;
}

function showPrompt(lang = el("liveLanguage").value) {
  const doc = promptDocs.get(lang);
  el("savePrompt").disabled = !doc;
  el("promptSource").textContent = [
    promptErrors.get(lang),
    doc?.path,
    doc?.knowledge_path,
    doc?.active_version && t("生效版本 {0}", doc.active_version),
    tr(doc?.error),
  ].filter(Boolean).join("\n");
}

async function loadPrompt(lang, id = configuration.settings.prompt_profile) {
  const field = el("prompt-" + lang);
  try {
    const doc = await api(promptPath(id, lang));
    if (configuration.settings.prompt_profile !== id) return;
    promptDocs.set(lang, doc);
    promptErrors.delete(lang);
    field.value = doc.text;
    field.disabled = false;
  } catch (e) {
    if (configuration.settings.prompt_profile !== id) return;
    promptErrors.set(lang, e.message);
  }
  showPrompt();
}

function captureForm(form) {
  const values = new Map();
  for (const key of formBaseline.keys()) {
    const field = form.elements.namedItem(key);
    if (field) values.set(key, displayedValue(field));
  }
  return values;
}

export async function loadConfig({ keysOnly = false, submitted } = {}) {
  const request = ++readSequence, startedOn = deskBoot;
  const read = settingsReader(request);
  const response = await api("/api/config");
  response.boot_id ??= response.settings.revision?.boot ?? response.subtitle_revision?.boot;
  if (!acceptDeskBoot(startedOn, response.boot_id)) {
    // On first load a different boot may have answered the other request first.
    if (startedOn !== deskBoot && (!retiredBoots.has(response.boot_id) || configuration?.boot_id !== deskBoot)) {
      return loadConfig({ keysOnly, submitted });
    }
    return configuration;
  }
  const snapshot = newestConfig(response, request);
  // A pending form load can use a newer key refresh's full snapshot once.
  if (snapshot !== response && (keysOnly || request < lastFormLoad || latestConfig.formApplied)) return configuration;
  const controlsOnly = keysOnly && !!configuration;
  const fields = read(snapshot.settings, snapshot.settings.revision, snapshot.subtitle_revision, controlsOnly);
  if (controlsOnly) {
    applyReadControls(fields);
    applyKeys(snapshot);
    return configuration;
  }
  latestConfig.formApplied = true;
  lastFormLoad = Math.max(lastFormLoad, request);
  const d = { ...snapshot, settings: fields };
  const profileChanged = d.settings.prompt_profile !== configuration?.settings.prompt_profile;
  configuration = d;
  dirty = false;
  const form = el("settings");
  formBaseline.clear();
  fillSettings(d.settings, submitted);
  syncLanguageUI(form.elements.namedItem("live_language")?.value || d.settings.live_language || "zh");
  syncPlatformUI(form.elements.namedItem("live_platform")?.value || d.settings.live_platform);
  if (profileChanged) {
    promptDocs.clear();
    promptErrors.clear();
    for (const lang of ["zh", "en"]) {
      const field = el("prompt-" + lang);
      field.value = "";
      field.disabled = true;
      void loadPrompt(lang);
    }
    showPrompt();
  }
  syncKeys(d.keys);
  el("obsPass").placeholder = d.keys.obs ? t(savedPassHint) : t("未设密码可留空");
  el("dataPath").textContent = d.data_dir;
  const imgStatus = el("imageStatus");
  imgStatus.textContent = d.avatar ? t("已保存角色图") : t("尚未上传角色图");
  imgStatus.classList.toggle("is-live", !!d.avatar);
  el("deleteImage").hidden = !d.avatar;
  onUpdate();
  return d;
}

const startupSteps = {
  env: [1, "准备 Python 环境"],
  packages: [2, "下载运行依赖"],
  download: [3, "下载模型权重"],
  retry: [3, "等待重试"],
  load: [4, "加载模型"],
};

function megabytes(bytes) {
  const mb = bytes / 1048576;
  return mb >= 1024 ? (mb / 1024).toFixed(2) + " GB" : mb.toFixed(mb >= 100 ? 0 : 1) + " MB";
}

// Shows the startup step and download size under a service banner.
function showProgress(prefix, progress) {
  const box = el(prefix + "Progress");
  box.hidden = !progress;
  if (!progress) return;
  const [step, label] = startupSteps[progress.stage];
  const source = { official: t("官方源"), custom: t("自定义源"), mirror: t("国内镜像") }[progress.source];
  const meter = box.querySelector(".meter");
  const known = progress.total > 0;
  const ratio = known ? Math.min(1, progress.done / progress.total) : 0;
  el(prefix + "ProgressStep").textContent = t("第 {0}/4 步 · {1}", step, source ? t("{0}（{1}）", t(label), source) : t(label));
  el(prefix + "ProgressValue").textContent = known
    ? megabytes(progress.done) + " / " + megabytes(progress.total) + " · " + Math.floor(ratio * 100) + "%"
    : progress.done > 0
      ? t("已下载 {0}", megabytes(progress.done))
      : "";
  if (progress.stage === "retry") {
    const reason = progress.reason === "limited" ? t("下载源限流") : t("网络连接失败");
    el(prefix + "ProgressValue").textContent = t("{0}，{1} 秒后第 {2} 次重试", reason, progress.delay, progress.attempt);
  }
  meter.classList.toggle("is-indeterminate", !known);
  meter.firstElementChild.style.width = known ? (ratio * 100).toFixed(1) + "%" : "";
  if (known) meter.setAttribute("aria-valuenow", String(Math.floor(ratio * 100)));
  else meter.removeAttribute("aria-valuenow");
}

// Keep checking a requested or starting service until it reports a terminal state.
const pendingServices = new Set();
export const servicesStarting = () => pendingServices.size > 0;
let serviceCheck;

function usesLocalService(endpoint, port) {
  try {
    const url = new URL(endpoint);
    return ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname) && url.port === port;
  } catch { return false; }
}

function showService(name, result) {
  const voice = name === "voice", label = voice ? "本机语音 · {0}" : "本机对话 · {0}";
  const s = result.value;
  if (s?.starting) pendingServices.add(name);
  else if (s) pendingServices.delete(name);
  const message = tr(s?.message) || result.reason?.message || t("状态未知");
  const banner = el(name + "State");
  banner.textContent = t(label, message);
  banner.classList.toggle("is-ready", !!s?.ready);
  el(voice ? "stopVoice" : "stopModel").disabled = !s?.managed;
  showProgress(name, s?.progress);
  const cfg = configuration?.settings;
  const chip = el(voice ? "deskVoiceState" : "deskModelState");
  chip.hidden = !(voice ? cfg?.tts_mode === "mlx" && usesLocalService(cfg.tts_endpoint, "19849")
    : usesLocalService(cfg?.llm_endpoint, "19847"));
  chip.textContent = t(label, t(s?.ready ? "已就绪" : s?.starting ? "启动中" : s ? "未就绪" : "状态未知"));
  chip.title = message;
  chip.classList.toggle("is-live", !!s?.ready);
}

export async function voiceStatus({ polling = false } = {}) {
  if (polling && serviceCheck) return;
  const check = serviceCheck = Promise.allSettled([api("/api/voice"), api("/api/model")]);
  const results = await check;
  if (check !== serviceCheck) return;
  serviceCheck = undefined;
  showService("voice", results[0]);
  showService("model", results[1]);
}

const savedPassHint = "已保存，留空沿用";
let stream = null,
  streamPolling = false,
  filledServer = "";

// Port and password typed in the OBS panel. An empty password uses the saved one.
function obsTarget() {
  return { port: Number(el("obsPort").value), password: el("obsPass").value };
}

function obsSent(target) {
  if (!target.password) return;
  el("obsPass").value = "";
  el("obsPass").placeholder = t(savedPassHint);
}

function clock(ms) {
  const secs = Math.floor(ms / 1000);
  return [Math.floor(secs / 3600), Math.floor(secs / 60) % 60, secs % 60]
    .map((n) => String(n).padStart(2, "0"))
    .join(":");
}

function showStream(s, error) {
  stream = s;
  const banner = el("streamState"),
    button = el("obsLive");
  button.disabled = false;
  if (!s) {
    banner.textContent = error;
    banner.classList.remove("is-ready");
    return;
  }
  // Fill the server once, and again only while the operator has not edited it.
  const server = el("streamServer");
  if (s.custom && server.value === filledServer) server.value = filledServer = s.server;
  el("streamKey").placeholder = s.custom && s.key_set ? t("推流地址不变可留空沿用") : t("直播平台给的推流码");
  const scene = s.scene ? t("播出场景「{0}」", s.scene) : "";
  let parts;
  if (s.live) {
    const dropped = s.total_frames ? t("掉帧 {0}%", ((100 * s.skipped_frames) / s.total_frames).toFixed(1)) : "";
    parts = [s.reconnecting ? t("正在重连直播平台") : t("直播中 {0}", clock(s.duration_ms)), dropped, scene];
  } else {
    const where = s.custom ? s.server : s.service && t("OBS 内置服务「{0}」", s.service);
    parts = [s.key_set ? t("未开播") : t("未开播 · OBS 还没有推流码"), where, scene];
  }
  banner.textContent = parts.filter(Boolean).join(" · ");
  banner.classList.toggle("is-ready", s.live && !s.reconnecting);
  button.textContent = s.live ? t("结束直播") : t("开始直播");
  button.className = s.live ? "danger" : "primary";
}

export const obsBroadcasting = () => stream?.live === true;

// Polls OBS with the saved port and password.
export async function obsStream() {
  if (streamPolling) return;
  streamPolling = true;
  try {
    showStream(await api("/api/obs/stream"));
  } catch (e) {
    showStream(null, e.message);
  } finally {
    streamPolling = false;
  }
}

async function toggleLive() {
  const want = !stream?.live;
  const target = obsTarget();
  const now = await api("/api/obs/stream", target);
  obsSent(target);
  showStream(now);
  if (now.live === want) {
    notify(want ? t("OBS 已经在直播") : t("OBS 没有在直播"));
    return;
  }
  const phase = (await api("/api/status")).phase;
  if (want) {
    const where = now.custom ? now.server : now.service ? t("OBS 内置服务「{0}」", now.service) : t("直播平台");
    const notes = [
      t("OBS 会把{0}推到 {1}，观众马上就能看到。", now.scene ? t("场景「{0}」", now.scene) : t("当前画面"), where),
      !now.avatar_scene && t("当前播出的不是「Vorela · 数字人」场景。"),
      phase !== "live" && t("数字人还没有连线，观众会先看到空白舞台。"),
    ];
    if (!(await confirmAction(t("开始直播"), notes.filter(Boolean).join("").trim(), t("开播")))) return;
  } else {
    const notes = [
      t("OBS 会停止推流，直播间随即下播。"),
      phase === "live" && t("数字人连线还在计费，下播后记得在直播台点「结束连线」。"),
    ];
    if (!(await confirmAction(t("结束直播"), notes.filter(Boolean).join("").trim(), t("下播")))) return;
  }
  const res = await api("/api/obs/stream", { ...target, password: "", live: want });
  showStream(res);
  if (res.live === want) notify(want ? t("已开播") : t("已下播"));
  else if (want) notify(t("已让 OBS 开始推流，正在连接直播平台。若一直没有变成「直播中」，请看 OBS 里的错误提示"));
  else notify(t("OBS 正在停止推流"));
}

export async function obsApp() {
  try {
    el("obsMissing").hidden = (await api("/api/obs/app")).installed;
  } catch {
    // Detection is a hint only; the open button still works without it.
  }
}

function editedSettings(form, settings) {
  const changes = {};
  for (const [key, baseline] of formBaseline) {
    const field = form.elements.namedItem(key);
    if (!field) continue;
    const value = displayedValue(field);
    if (value === baseline) continue;
    if (field.type === "checkbox") changes[key] = value;
    else if (Array.isArray(settings[key])) changes[key] = value.split(/\r?\n/).map(s => s.trim()).filter(Boolean);
    else changes[key] = field.type === "number" ? Number(value) : value.trim();
  }
  return changes;
}

export function setupConfig(updated, liveUpdated = () => {}) {
  onUpdate = updated;
  onLiveUpdate = liveUpdated;
  el("settings").addEventListener("submit", (e) => e.preventDefault());
  el("settings").addEventListener("input", ({ target }) => {
    if (target.id === "voiceSource") return;
    if (liveAudio.supports(target.name)) liveInputDrafts.add(target.name);
    else dirty = true;
  });
  el("settings").addEventListener("focusout", ({ target }) => {
    // Returning to the original value can end a native edit without a change event.
    if (configuration && target.type === "number" && target.validity?.valid && liveInputDrafts.delete(target.name)) {
      target.value = configuration.settings[target.name];
    }
  });
  el("settings").addEventListener("change", ({ target }) => {
    if (!configuration || !liveAudio.supports(target.name) || !target.validity.valid) return;
    const value = target.type === "checkbox" ? target.checked : target.type === "number" ? Number(target.value) : target.value;
    pushLiveAudio({ [target.name]: value });
  });
  el("liveLanguage")?.addEventListener("change", (e) => syncLanguageUI(e.target.value));
  el("livePlatform").addEventListener("change", (e) => syncPlatformUI(e.target.value));
  action("reloadPrompt", () => loadPrompt(el("liveLanguage").value));
  action("savePrompt", async () => {
    const lang = el("liveLanguage").value;
    const id = configuration.settings.prompt_profile;
    const doc = promptDocs.get(lang);
    if (!doc) return;
    const field = el("prompt-" + lang);
    const text = field.value;
    const saved = await api(promptPath(id, lang), { revision: doc.revision, text }, "PUT");
    if (configuration.settings.prompt_profile !== id) return;
    promptDocs.set(lang, saved);
    promptErrors.delete(lang);
    if (field.value === text) field.value = saved.text;
    showPrompt();
    notify(t("话术已保存"));
  });
  action("save", async () => {
    const form = el("settings");
    if (!form.reportValidity()) return;
    const prevLang = configuration.settings.live_language;
    const submitted = captureForm(form);
    const changes = editedSettings(form, configuration.settings);
    await liveAudio.saveSettings(changes, patch => api("/api/config", patch, "PATCH"));
    await loadConfig({ submitted });
    await voiceStatus();
    notify(
      changes.live_language && prevLang !== changes.live_language
        ? t("已切换直播语言环境，旧语言语音服务已停止，请点击「启动本机 MLX」加载新语言")
        : t("设置已保存"),
    );
  });
  bindAvatarControls();
  bindServiceControls();
}

function bindAvatarControls() {
  el("image").onchange = async (e) => {
    const f = e.target.files[0];
    if (!f) return;
    try {
      await request("/api/avatar", { method: "PUT", body: f });
      configuration.avatar = true;
      const imgStatus = el("imageStatus");
      imgStatus.textContent = t("已保存角色图");
      imgStatus.classList.add("is-live");
      el("deleteImage").hidden = false;
      onUpdate();
    } catch (e) {
      notify(e.message);
    } finally {
      el("image").value = "";
    }
  };
  action("deleteImage", async () => {
    if (!(await confirmAction(t("移除角色图"), t("只移除 Vorela 保存的本机副本。"), t("移除")))) return;
    await request("/api/avatar", { method: "DELETE" });
    configuration.avatar = false;
    el("deleteImage").hidden = true;
    const imgStatus = el("imageStatus");
    imgStatus.textContent = t("尚未上传角色图");
    imgStatus.classList.remove("is-live");
    onUpdate();
  });
}

function bindServiceControls() {
  enterClicks(el("obsPass"), el("setupObs"));
  enterClicks(el("streamKey"), el("saveStream"));
  for (const [id, path] of [["Model", "/api/model"], ["Voice", "/api/voice"]]) {
    for (const [verb, method] of [["start", "POST"], ["stop", "DELETE"]]) {
      action(verb + id, async () => {
        try {
          const options = id === "Voice" && verb === "start" ? { source: el("voiceSource").value } : undefined;
          notify(tr((await api(path, options, method)).message));
          pendingServices.add(id.toLowerCase());
        } finally {
          await voiceStatus();
        }
      });
    }
  }
  action("checkVidu", async () => {
    const b = await api("/api/balance");
    const labels = { test: "测试", metered: "计量", concurrent: "并发" };
    el("balance").textContent =
      b.balances.map((n) => t("{0} {1} 积分", labels[n.type] ? t(labels[n.type]) : n.type, n.credits)).join(" · ") ||
      t("鉴权通过，尚无资源包");
  });
  action("openObs", async () => {
    try {
      await api("/api/obs/app", {});
    } catch (e) {
      el("obsMissing").hidden = false;
      throw e;
    }
    el("obsMissing").hidden = true;
    el("obsStatus").textContent = t("已打开 OBS");
    notify(t("已打开 OBS。首次使用请在 OBS「工具 → WebSocket 服务器设置」启用服务器，再点「建立 Vorela 场景」"));
  });
  action("setupObs", async () => {
    const target = obsTarget();
    const res = await api("/api/obs", target);
    obsSent(target);
    el("obsStatus").textContent = res.created ? t("已建立 · {0}", res.scene) : t("已就绪 · {0}", res.scene);
    void obsStream();
  });
  action("saveStream", async () => {
    const target = obsTarget();
    const res = await api(
      "/api/obs/stream",
      { ...target, server: el("streamServer").value.trim(), key: el("streamKey").value },
      "PUT",
    );
    obsSent(target);
    el("streamKey").value = "";
    el("streamServer").value = filledServer = res.server;
    showStream(res);
    notify(t("推流地址和推流码已保存到 OBS"));
  });
  action("obsLive", toggleLive);
  let ingestTimer;
  action("copyIngest", async () => {
    await copyText(api("/api/access").then((a) => location.origin + "/api/ingest\nAuthorization: Bearer " + a.ingest));
    const btn = el("copyIngest");
    btn.textContent = t("已复制弹幕接入信息");
    clearTimeout(ingestTimer);
    ingestTimer = setTimeout(() => {
      btn.textContent = t("复制本机弹幕接入信息（抖音/TikTok/YouTube）");
    }, 1800);
    notify(t("已复制弹幕入口和专用令牌"));
  });
  action("quit", async () => {
    if (await confirmAction(t("退出 Vorela"), t("正在进行的连线会先请求挂断并与云端核对。"), t("退出"))) {
      await api("/api/quit", {});
      notify(t("正在退出 Vorela"));
    }
  });
}
