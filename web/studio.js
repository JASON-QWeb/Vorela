import { audienceFeed, LINE_LIMIT, trimComposerText } from "./studio-audience.js";
import { setupDeskControls } from "./studio-controls.js";
import { setupStarPrompt } from "./github-star.js";
import { loadDances, paintDance } from "./studio-dance.js";
import { monitorFrames } from "./studio-monitor.js";
import { setupLibrary, timespan } from "./studio-library.js";
import { setupOnlineBgm } from "./online-bgm.js";
import { estimatedSpend, paintSession } from "./studio-session.js";
import { t, tr, lang, setLang } from "./i18n.js";
import {
  el,
  api,
  copyText,
  request,
  token,
  action,
  enterClicks,
  notify,
  confirmAction,
  setupConfig,
  readLiveControls,
  loadConfig,
  configuration,
  acceptDeskBoot,
  deskBoot,
  voiceStatus,
  servicesStarting,
  obsApp,
  obsBroadcasting,
  obsStream,
  settingsDirty,
} from "./settings.js";

let mode = "say",
  replyViewer,
  draftRevision = 0,
  state,
  avatarUrl = "",
  frameUrl = "",
  timer = 0,
  statusRequest = null,
  visibleConfig = false;
const { loadTracks, loadBgm, paintLibrary } = setupLibrary();
const starPrompt = setupStarPrompt();
const monitor = monitorFrames(request, url => { frameUrl = url; showPoster(); });
const paintEvents = audienceFeed(prefill);
const names = {
  idle: "待机",
  starting: "连线中",
  live: "已连线",
  reconnecting: "恢复中",
  stopping: "结束中",
  unconfirmed: "待核对",
  ended: "已结束",
  error: "连接失败",
};
const busy = () => state && ["live", "starting", "reconnecting", "stopping"].includes(state.phase);

function setButtonLabel(button, text) {
  const span = button.querySelector("span:last-child");
  if (span) span.textContent = text;
  else button.textContent = text;
}

const composerLimit = () => mode === "action" ? 500 : LINE_LIMIT;

function updateCharCount() {
  const line = el("line"), count = Array.from(trimComposerText(line.value)).length, limit = composerLimit();
  const counter = el("charCount");
  counter.textContent = count + " / " + limit;
  counter.classList.toggle("is-limit", count >= limit);
  line.setAttribute("aria-invalid", String(count > limit));
}

function updateDraft() {
  draftRevision++;
  updateCharCount();
}

function composerText(emptyMessage) {
  const text = trimComposerText(el("line").value), limit = composerLimit();
  if (!text) throw Error(t(emptyMessage));
  if (Array.from(text).length > limit) throw Error(t("请输入 1 至 {0} 字", limit));
  return text;
}

function tab(id) {
  const enteringDesk = visibleConfig && id === "desk";
  visibleConfig = id === "config";
  document.querySelectorAll(".tab").forEach((n) => {
    const active = n.dataset.tab === id;
    n.classList.toggle("active", active);
    if (active) n.setAttribute("aria-current", "page");
    else n.removeAttribute("aria-current");
  });
  el("config").hidden = !visibleConfig;
  el("desk").hidden = visibleConfig;
  if (visibleConfig && state) void monitor.sync(state, false);
  if (enteringDesk && !document.hidden) void voiceStatus();
  if (visibleConfig && !document.hidden) {
    voiceStatus();
    obsApp();
    obsStream();
  }
}
document.querySelectorAll(".tab").forEach((n) => (n.onclick = () => tab(n.dataset.tab)));

const langButton = el("uiLang");
langButton.textContent = lang === "en" ? "中文" : "English";
langButton.onclick = async () => {
  if (
    settingsDirty() &&
    !(await confirmAction(
      t("切换界面语言"),
      t("设置页有未保存的修改，切换语言会刷新页面并丢失这些修改。"),
      t("切换"),
    ))
  )
    return;
  if (!setLang(lang === "en" ? "zh" : "en")) notify(t("无法保存语言选择，浏览器禁止了本地存储"));
};

function showPoster() {
  const source = frameUrl || avatarUrl;
  const poster = el("poster");
  if (!source) poster.removeAttribute("src");
  else if (poster.src !== source) poster.src = source;
  poster.hidden = !source;
  el("screenEmpty").hidden = !!source;
  const screenBox = el("screenBox");
  if (screenBox) screenBox.dataset.hasFrame = String(!!source);
  const preview = el("previewType");
  preview.textContent = t(frameUrl ? "实时监看" : avatarUrl ? "角色参考图" : "未收到画面");
  preview.classList.toggle("is-live", !!frameUrl);
  el("emptyTitle").textContent = t(configuration?.settings.avatar_id ? "已配置云端形象，等待画面" : "等待角色画面");
  el("chooseRole").hidden = !!configuration?.settings.avatar_id;
}

let avatarRevision = 0;
async function refreshAvatar() {
  const rev = ++avatarRevision;
  try {
    const u = configuration?.avatar ? URL.createObjectURL(await (await request("/api/avatar")).blob()) : "";
    if (rev !== avatarRevision) {
      if (u) URL.revokeObjectURL(u);
      return;
    }
    if (avatarUrl) URL.revokeObjectURL(avatarUrl);
    avatarUrl = u;
    const preview = el("avatarPreview");
    if (u) preview.src = u;
    else preview.removeAttribute("src");
    preview.hidden = !u;
    showPoster();
  } catch (e) {
    notify(e.message);
  }
}

function paintMetrics(v) {
  const m = v.metrics;
  const latency = el("latency");
  latency.textContent =
    m.last_first_audio_ms === null ? "—" : t("{0} 秒", (m.last_first_audio_ms / 1000).toFixed(2));
  const reply = m.last_reply;
  latency.title = reply ? [
    reply.queue_ms != null && t("排队 {0} ms", reply.queue_ms),
    reply.first_token_ms != null && t("模型首字 {0} ms", reply.first_token_ms),
    reply.first_sentence_ms != null && t("首句 {0} ms", reply.first_sentence_ms),
    reply.tts_ms != null && t("语音合成 {0} ms", reply.tts_ms),
    reply.prompt_tokens != null && t("输入 {0} token", reply.prompt_tokens),
    reply.cached_tokens != null && t("缓存命中 {0} token", reply.cached_tokens),
  ].filter(Boolean).join(" · ") : "";
  el("dimensions").textContent = m.output_width
    ? m.output_width +
      " × " +
      m.output_height +
      (m.output_fps != null ? " · " + m.output_fps.toFixed(1) + " fps" : "")
    : "—";
}

function bgmLabel(v) {
  if (!v.current_bgm) return t("未播放");
  if (v.dance) return t("舞蹈播放已自动暂停 · {0}", v.current_bgm);
  if (!v.output) return t("舞台未打开（请点「打开舞台」）");
  if (v.singing) return t("唱歌已自动暂停 · {0}", v.current_bgm);
  if (v.bgm_status === "blocked") return t("请点舞台「允许播放声音」");
  if (v.bgm_status === "loading") return t("舞台加载中… {0}", v.current_bgm);
  if (v.bgm_status?.startsWith("error:")) return t("播放失败 · {0}", tr(v.bgm_status.slice(6)));
  return t(v.bgm_status === "playing" ? "舞台出声中 · {0}" : "等待舞台播放 · {0}", v.current_bgm);
}

function paint(v) {
  const restarted = state && state.boot_id !== v.boot_id;
  if (restarted) monitor.clear();
  state = v;
  paintLibrary(v);
  const live = v.phase === "live";
  el("phase").textContent = names[v.phase] ? t(names[v.phase]) : v.phase;
  el("lamp").className = live ? "live" : busy() || v.phase === "unconfirmed" ? "warn" : "";
  el("start").hidden = busy();
  el("start").disabled = !configuration || v.phase === "unconfirmed";
  el("stop").hidden = !busy();
  el("stop").disabled = v.phase === "stopping";
  el("send").disabled = !live;
  for (const button of quickActions) button.disabled = !live;
  el("interrupt").disabled = !live;
  el("resetPose").disabled = !live;
  const choreo = el("toggleChoreo");
  const configured = v.choreo_available ?? !!configuration?.settings.actions?.length;
  choreo.disabled = !live || !configured;
  choreo.title = configured ? "" : t("请先在设置中填写动作编排");
  choreo.setAttribute("aria-pressed", String(live && !!v.choreo));
  for (const id of ["reference", "removeRef"]) el(id).disabled = !live;
  paintDance(v);
  el("toggleBgm").textContent = t(v.bgm_playing || v.current_bgm ? "暂停 BGM" : "开启 BGM");
  el("bgmNow").textContent = bgmLabel(v);
  el("soundcheck").disabled = !!busy() || !v.output;
  el("message").textContent = tr(v.message);
  el("outputState").textContent = v.output ? tr(v.output) : t("舞台未打开");
  const stageDot = el("stageDot");
  if (stageDot) stageDot.classList.toggle("is-ready", !!v.output);
  el("clock").textContent = timespan(v.elapsed_ms ?? (v.started && v.ended ? v.ended - v.started : 0));
  el("pending").textContent = v.singing
    ? t("{0} · 演唱《{1}》", v.pending, v.current_song || t("曲目"))
    : v.voice_busy
      ? t("{0} · 播出中", v.pending)
      : String(v.pending);
  const strip = el("signalStrip");
  if (strip) {
    strip.dataset.live = String(live);
    strip.dataset.speaking = String(live && (!!v.voice_busy || !!v.singing));
    const caption = el("signalCaption");
    if (caption) {
      caption.textContent = live
        ? v.singing
          ? t("直播中 · 正在演唱《{0}》", v.current_song || t("曲目"))
          : t(v.voice_busy ? "直播中 · 语音播出" : "数字人已连线")
        : t(busy() ? "连线中 · 建立信令" : v.output ? "待机 · 舞台已连接" : "待机 · 本机就绪");
    }
  }
  paintMetrics(v);
  paintSession(v, configuration, busy());
  el("recovery").hidden = v.phase !== "unconfirmed";
  el("recordRow").hidden = !(v.phase === "ended" && configuration?.settings.recording);
  paintEvents(v, restarted);
}

async function tick(refresh = false) {
  if (statusRequest && !refresh) return;
  statusRequest?.abort();
  const poll = statusRequest = new AbortController();
  const startedOn = deskBoot;
  try {
    const syncLive = readLiveControls();
    const v = await api("/api/status", undefined, "GET", poll.signal);
    v.boot_id ??= v.settings_revision?.boot ?? v.subtitle_revision?.boot;
    if (poll.signal.aborted || !acceptDeskBoot(startedOn, v.boot_id)) return;
    syncLive(v);
    paint(v);
    starPrompt.sync((v.phase === "idle" || v.phase === "ended") && !obsBroadcasting());
    timer++;
    if (document.hidden) monitor.cancel();
    void monitor.sync(v, !document.hidden && !visibleConfig);
    if (document.hidden) return;
    if (refresh || servicesStarting() || (visibleConfig && timer % 6 === 0)) void voiceStatus({ polling: !refresh });
    if (!document.hidden && !poll.signal.aborted && visibleConfig && (refresh || timer % 4 === 0)) void obsStream();
  } catch (e) {
    if (poll.signal.aborted) return;
    starPrompt.sync(false);
    el("phase").textContent = t("本机连接中断");
    el("lamp").className = "warn";
    el("message").textContent = e.message;
    el("send").disabled = true;
    el("start").disabled = true;
  } finally {
    if (statusRequest === poll) statusRequest = null;
  }
}

const syncDeskControls = setupDeskControls();
setupConfig(() => {
  refreshAvatar();
  syncDeskControls();
  if (state) paint(state);
}, syncDeskControls);

action("chooseRole", () => tab("config"));

action("start", async () => {
  const saved = await api("/api/config");
  if (!saved.keys.vidu || (!saved.avatar && !saved.settings.avatar_id)) {
    tab("config");
    notify(t("开播需填写 Vidu 密钥，并上传角色图或填写形象 ID"));
    return;
  }
  const { max_minutes, estimate_cny_per_minute } = saved.settings;
  const confirmed_terms = { max_minutes, estimate_cny_per_minute };
  const estimate = estimatedSpend(max_minutes, estimate_cny_per_minute);
  if (
    !(await confirmAction(
      t("开始云端连线"),
      t("当前时限 {0} 分钟，估算单价 ¥{1}/分钟，估算费用{2}。实际结算以 Vidu 为准。", max_minutes, estimate_cny_per_minute, estimate),
      t("开始连线"),
    ))
  )
    return;
  await api("/api/start", { confirmed_terms, keep_events: !!el("keepEventsOnStart")?.checked });
  await tick();
});

action("stop", async () => {
  await api("/api/stop", {});
  await tick();
});

action("recover", async () => {
  await api("/api/recover", {});
  await tick();
});

action("ack", async () => {
  if (
    await confirmAction(
      t("确认云端已结束"),
      t("仅在 Vidu 控制台确认此场次已经结束后使用。Vorela 会保留人工核对记录。"),
      t("确认已结束"),
    )
  ) {
    await api("/api/recover", { operator_confirmed: true });
    await tick();
  }
});

async function stageUrl() {
  return location.origin + "/stage#" + (await api("/api/access")).stage;
}

let copyTimer;
action("copyStage", async () => {
  await copyText(stageUrl());
  const btn = el("copyStage");
  btn.classList.add("is-copied");
  setButtonLabel(btn, t("已复制地址"));
  clearTimeout(copyTimer);
  copyTimer = setTimeout(() => {
    btn.classList.remove("is-copied");
    setButtonLabel(btn, t("复制 OBS 地址"));
  }, 1800);
  notify(t("已复制 OBS 浏览器源地址"));
});

action("openStage", async () => {
  const w = window.open("about:blank", "vorela_stage");
  if (!w) throw Error(t("请允许浏览器打开舞台窗口"));
  w.opener = null;
  w.location.replace(await stageUrl());
});

function setMode(next) {
  if (next !== mode) {
    draftRevision++;
    replyViewer = undefined;
  }
  mode = next;
  el("modes")
    .querySelectorAll("button")
    .forEach((n) => n.setAttribute("aria-pressed", String(n.dataset.mode === mode)));
  el("line").placeholder = t({ say: "输入要说的话", reply: "输入给角色的问题", action: "输入角色要执行的动作" }[mode]);
  el("send").textContent = t(mode === "action" ? "发送动作" : "加入播出");
  el("quickActions").hidden = mode !== "action";
  el("soundcheck").hidden = mode !== "say";
  el("audition").hidden = mode === "action";
  setButtonLabel(el("audition"), t(mode === "reply" ? "试听回复" : "本机试听"));
  updateCharCount();
}
el("modes").onclick = (e) => {
  const button = e.target.closest("button");
  if (button) setMode(button.dataset.mode);
};

function prefill(next, text, viewer) {
  setMode(next);
  const line = el("line");
  line.value = text;
  replyViewer = viewer;
  updateDraft();
  line.focus();
}

const quickActions = el("quickActions").querySelectorAll("button");
for (const button of quickActions) {
  action(button.id, async () => {
    await api("/api/command", { kind: "action", text: button.dataset.action });
    starPrompt.recordUse();
    notify(t("已发送动作 · {0}", button.textContent));
    await tick();
  });
}

el("line").addEventListener("input", updateDraft);
el("line").addEventListener("compositionstart", () => {
  draftRevision++;
});
el("line").addEventListener("compositionend", updateDraft);

action("send", async () => {
  const text = composerText("请输入播出内容");
  const sentRevision = draftRevision;
  await api("/api/command", { kind: mode, text, viewer: replyViewer });
  starPrompt.recordUse();
  if (sentRevision === draftRevision) {
    replyViewer = undefined;
    el("line").value = "";
    updateDraft();
  }
  await tick();
});

enterClicks(el("line"), el("send"), true);

action("interrupt", async () => {
  await api("/api/command", { kind: "interrupt" });
  await tick();
});

action("resetPose", async () => {
  await api("/api/command", { kind: "reset" });
  await tick(true);
});
action("toggleChoreo", async () => {
  await api("/api/choreo", { on: !state.choreo });
  await tick(true);
});

action("soundcheck", async () => {
  const text = composerText("请输入试音文字");
  await api("/api/soundcheck", { text });
  starPrompt.recordUse();
  notify(t("已向独立舞台发送试音"));
  await tick();
});

let audioUrl = "";
action("audition", async () => {
  const text = composerText("请输入要试听的文字");
  setButtonLabel(el("audition"), t("合成中…"));
  try {
    const r = await request(mode === "reply" ? "/api/preview/reply" : "/api/preview", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ text, viewer: replyViewer }),
    });
    if (audioUrl) URL.revokeObjectURL(audioUrl);
    audioUrl = URL.createObjectURL(await r.blob());
    const player = el("audio");
    player.src = audioUrl;
    player.hidden = false;
    await player.play();
    starPrompt.recordUse();
  } finally {
    setButtonLabel(el("audition"), t(mode === "reply" ? "试听回复" : "本机试听"));
  }
});

async function fileEvent(input, path) {
  const file = input.files[0];
  if (!file) return;
  try {
    await request(path, { method: "POST", body: file });
    notify(t("已提交"));
    await tick();
  } catch (e) {
    notify(e.message);
  } finally {
    input.value = "";
  }
}
el("reference").onchange = (e) => fileEvent(e.target, "/api/reference/" + el("refKind").value);

action("playTrack", async () => {
  const id = el("tracks").value;
  if (!id) return;
  await api("/api/tracks/" + encodeURIComponent(id), {});
  notify(t("曲目已加入演唱队列"));
});

async function previewAudioWithFallback(primaryUrl, wavUrl) {
  const player = el("audio");
  const playUrl = async (u) => {
    const r = await request(u);
    if (audioUrl) URL.revokeObjectURL(audioUrl);
    audioUrl = URL.createObjectURL(await r.blob());
    player.src = audioUrl;
    player.hidden = false;
    await player.play();
    starPrompt.recordUse();
  };
  try {
    await playUrl(primaryUrl);
  } catch (err) {
    if (err?.name !== "NotAllowedError" && wavUrl) {
      await playUrl(wavUrl);
    } else {
      throw err;
    }
  }
}

action("previewTrack", async () => {
  const id = el("tracks").value;
  if (!id) return;
  await previewAudioWithFallback(
    "/api/tracks/" + encodeURIComponent(id) + "/audio",
    "/api/tracks/" + encodeURIComponent(id) + "/wav",
  );
});

action("removeTrack", async () => {
  const id = el("tracks").value;
  if (id && await confirmAction(t("从演唱曲库移除"), t("移除所选曲目在 Vorela 中的副本。"), t("移除"))) {
    await request("/api/tracks/" + encodeURIComponent(id), { method: "DELETE" });
    await loadTracks();
  }
});

action("clearTracks", async () => {
  if (await confirmAction(t("清空演唱曲库"), t("移除演唱曲库中的全部歌曲副本（不影响原始文件）。"), t("清空全部"))) {
    await request("/api/tracks", { method: "DELETE" });
    await loadTracks();
    notify(t("已清空演唱曲库"));
  }
});

setupOnlineBgm(loadBgm, tick);

action("toggleBgm", async () => {
  const res = await api("/api/bgm/control", { action: "toggle" });
  await tick();
  if (!res.bgm?.enabled) {
    notify(t("背景音乐已暂停"));
  } else if (!state?.output) {
    notify(t("背景音乐已开启，请先点「打开舞台」或在 OBS 加载舞台以收听声音"));
  } else if (state?.output?.includes("允许播放")) {
    notify(t("背景音乐已开启，请切到舞台页点击「恢复声音」允许播放"));
  } else {
    notify(t("背景音乐已开启（由舞台 / OBS 输出）"));
  }
});

action("previewBgm", async () => {
  const id = el("bgmTracks").value;
  if (!id) return;
  await previewAudioWithFallback(
    "/api/bgm/" + encodeURIComponent(id) + "/audio",
    "/api/bgm/" + encodeURIComponent(id) + "/wav",
  );
});

async function playSelectedBgm() {
  const id = el("bgmTracks").value;
  if (!id) return;
  await api("/api/bgm/control", { action: "select", id });
  await tick();
}

action("playBgm", playSelectedBgm);
el("bgmTracks").onchange = () => {
  if (state?.bgm_playing || state?.current_bgm) {
    return playSelectedBgm().catch(e => notify(e.message));
  }
};

action("removeRef", () => api("/api/command", { kind: "remove_reference" }));

async function sendSimulated(kind) {
  const platform = el("simPlatform").value;
  const author = el("simAuthor").value.trim();
  const text = el("simText").value.trim();
  const payload = { platform, kind, author };
  if (kind === "gift") {
    payload.gift_name = el("simGift").value.trim();
    payload.gift_count = Math.max(1, Number(el("simCount").value) || 1);
    if (text) payload.text = text;
  } else if (kind === "chat") {
    payload.text = text;
  }
  await api("/api/simulate", payload);
  await tick();
  notify(
    state?.phase === "live"
      ? t("已触发模拟事件")
      : t("已写入动态日志（未开播不会排入播报；可点「清空动态」清理）"),
  );
}
action("simJoin", () => sendSimulated("join"));
action("simGiftBtn", () => sendSimulated("gift"));
action("simChat", () => sendSimulated("chat"));
enterClicks(el("simText"), el("simChat"));
action("clearEvents", async () => {
  await api("/api/events/clear", {});
  await tick();
  notify(t("已清空直播动态"));
});
if (el("keepEventsOnStart")) {
  el("keepEventsOnStart").checked = localStorage.getItem("vorela.keepEvents") === "1";
  el("keepEventsOnStart").onchange = (e) => {
    localStorage.setItem("vorela.keepEvents", e.target.checked ? "1" : "0");
  };
}

action("record", async () => {
  const v = await api("/api/recording", { id: state.live_id });
  const urls = [];
  function collect(x) {
    if (typeof x === "string" && x.startsWith("https://")) urls.push(x);
    else if (x && typeof x === "object") Object.values(x).forEach(collect);
  }
  collect(v);
  el("recordLinks").replaceChildren();
  if (!urls.length) {
    notify(t("云端录播尚未返回下载地址"));
    return;
  }
  urls.forEach((u, i) => {
    const a = document.createElement("a");
    a.href = u;
    a.target = "_blank";
    a.rel = "noreferrer";
    a.textContent = t("下载录播 {0}", i + 1);
    el("recordLinks").append(a);
  });
});

updateCharCount();
el("start").disabled = true;
if (!token) {
  notify(t("请从 Vorela 应用打开控制台"));
  el("phase").textContent = t("需要本机授权");
  el("lamp").className = "warn";
} else {
  document.addEventListener?.("visibilitychange", () => {
    if (document.hidden) monitor.cancel();
    else void tick(true);
  });
  setInterval(tick, 1200);
  void tick();
  const errors = [];
  for (const [name, load] of [
    [t("设置"), () => loadConfig().then(() => voiceStatus())], [t("舞蹈视频"), loadDances],
    [t("演唱曲库"), loadTracks], [t("背景音乐"), loadBgm],
  ]) {
    load().catch(error => {
      errors.push(t("{0}加载失败 · {1}", name, error.message));
      notify(errors.join("\n"));
    });
  }
}
