import { api, el, notify, request } from "./settings.js";
import { t } from "./i18n.js";

export function timespan(ms) {
  const secs = Math.max(0, Math.floor(ms / 1000));
  return [Math.floor(secs / 3600), Math.floor(secs / 60) % 60, secs % 60]
    .map((n) => String(n).padStart(2, "0"))
    .join(":");
}

const AUDIO_EXT_RE = /\.(mp3|wav|flac|m4a|aac|ogg|opus|aiff|aif|wma|webm|mp4)$/i;
function isImportableAudio(file, allowMp4) {
  if (!file || !file.name || file.name.startsWith(".")) return false;
  if (file.type && file.type.startsWith("audio/")) return true;
  if (allowMp4 && file.type === "video/mp4") return true;
  if (!allowMp4 && /\.mp4$/i.test(file.name)) return false;
  return AUDIO_EXT_RE.test(file.name);
}

function fileExt(name) {
  const m = /\.([^.]+)$/.exec(name);
  return m ? m[1].toLowerCase() : "";
}

async function importAudioBatch(input, { endpoint, statusId, detailsId, allowMp4, onDone }) {
  const files = Array.from(input.files)
    .filter((f) => isImportableAudio(f, allowMp4))
    .sort((a, b) => a.name.localeCompare(b.name, "zh-CN", { numeric: true }));
  if (!files.length) {
    notify(t("所选内容中未找到可导入的音频文件"));
    input.value = "";
    return;
  }
  const status = el(statusId);
  const details = el(detailsId);
  const errors = details.querySelector("ul");
  let imported = 0;
  let skipped = 0;
  let failed = 0;
  input.disabled = true;
  status.hidden = false;
  details.hidden = true;
  details.open = false;
  errors.replaceChildren();
  try {
    for (const [index, file] of files.entries()) {
      status.textContent = t("正在导入第 {0} / {1} 首…", index + 1, files.length);
      const title = file.name.replace(/\.[^.]+$/, "");
      const ext = fileExt(file.name);
      const headers = ext ? { "X-File-Ext": ext } : undefined;
      try {
        await request(endpoint + encodeURIComponent(title), {
          method: "PUT",
          headers,
          body: file,
        });
        imported += 1;
      } catch (error) {
        if (/已存在/.test(error.raw ?? error.message)) {
          skipped += 1;
        } else {
          failed += 1;
          const item = document.createElement("li");
          item.textContent = `${file.name}：${error.message}`;
          errors.append(item);
        }
      }
    }
    const parts = [t("新增 {0} 首", imported)];
    if (skipped) parts.push(t("跳过已存在 {0} 首", skipped));
    if (failed) parts.push(t("失败 {0} 首", failed));
    status.textContent = parts.join(" · ");
    details.hidden = failed === 0;
    if (imported) await onDone();
  } catch (error) {
    notify(error.message);
  } finally {
    input.value = "";
    input.disabled = false;
  }
}

function catalog({ path, filter, select, count, emptyLabel, optionLabel, chooseLabel }, updateButtons) {
  let items, hiddenId = "", revision = 0;
  function render() {
    if (!items) return;
    const term = filter.value.trim().toLowerCase();
    const matches = term ? items.filter(item => item.title.toLowerCase().includes(term)) : items;
    const preferredId = hiddenId || select.value;
    const preferred = matches.find(item => item.id === preferredId);
    const current = preferred || matches.find(item => item.id === select.value);
    hiddenId = !preferred && items.some(item => item.id === preferredId) ? preferredId : "";

    // BGM switches on a user change. Leave a choice when filtering hides it,
    // so even a single result can be selected without starting playback while typing.
    let selection = current ?? matches[0];
    let placeholder;
    if (!matches.length) {
      placeholder = term ? "没有匹配曲目" : emptyLabel;
    } else if (chooseLabel && term && !current) {
      placeholder = chooseLabel;
      selection = undefined;
    }
    select.replaceChildren();
    if (placeholder) {
      const option = new Option(t(placeholder), "");
      option.disabled = true;
      select.add(option);
    }
    for (const item of matches) select.add(new Option(optionLabel(item), item.id));
    select.value = selection?.id ?? "";
    count.textContent = term ? t("匹配 {0} / {1} 首", matches.length, items.length) : t("共 {0} 首", items.length);
    updateButtons();
  }
  filter.addEventListener("input", render);
  select.addEventListener("change", () => {
    hiddenId = "";
    updateButtons();
  });
  return {
    get size() { return items?.length ?? 0; },
    async load() {
      const requestId = ++revision;
      try {
        const next = await api(path);
        if (requestId !== revision) return;
        items = next;
        render();
      } catch (error) {
        if (requestId === revision) throw error;
      }
    },
  };
}

export function setupLibrary() {
  let state;
  const tracks = catalog({
    path: "/api/tracks", filter: el("trackFilter"), select: el("tracks"), count: el("trackCount"),
    emptyLabel: "曲库为空",
    optionLabel: item => item.title + " · " + timespan(item.duration_ms) + (item.source_ext ? t(" · 原音质") : ""),
  }, updateButtons);
  const bgm = catalog({
    path: "/api/bgm", filter: el("bgmFilter"), select: el("bgmTracks"), count: el("bgmCount"),
    emptyLabel: "暂无背景音乐", chooseLabel: "选择背景音乐",
    optionLabel: item => item.title + " · " + timespan(item.duration_ms),
  }, updateButtons);

  function updatePlayback() {
    el("playTrack").disabled = !el("tracks").value || state?.phase !== "live";
    el("toggleBgm").disabled = !bgm.size && !state?.bgm_requested && !state?.bgm_playing && !state?.current_bgm;
    el("nextBgm").disabled = bgm.size < 2 && !state?.bgm_requested && !state?.bgm_requests?.length;
  }
  function updateButtons() {
    el("previewTrack").disabled = el("removeTrack").disabled = !el("tracks").value;
    el("clearTracks").disabled = !tracks.size;
    el("playBgm").disabled = el("previewBgm").disabled = el("removeBgm").disabled = !el("bgmTracks").value;
    el("clearBgm").disabled = !bgm.size;
    updatePlayback();
  }
  updateButtons();

  el("addTrack").onchange = el("addTrackFolder").onchange = ({ currentTarget }) => importAudioBatch(currentTarget, {
    endpoint: "/api/tracks/", statusId: "trackImportStatus", detailsId: "trackImportErrors",
    allowMp4: true, onDone: tracks.load,
  });
  el("addBgm").onchange = el("addBgmFolder").onchange = ({ currentTarget }) => importAudioBatch(currentTarget, {
    endpoint: "/api/bgm/", statusId: "bgmImportStatus", detailsId: "bgmImportErrors",
    allowMp4: false, onDone: bgm.load,
  });
  return {
    loadTracks: tracks.load,
    loadBgm: bgm.load,
    paintLibrary(next) {
      state = next;
      updatePlayback();
      el("bgmQueue").textContent = state.bgm_requests.length ? t("待播 · {0}", state.bgm_requests.join(" → ")) : "";
    },
  };
}
