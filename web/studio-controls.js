import { configuration, el, pushLiveAudio } from "./settings.js";

export function setupDeskControls() {
  const toggles = document.querySelectorAll("[data-live-control]");
  const mode = el("liveAudienceMode");
  mode.onchange = () => pushLiveAudio({ audience_mode: mode.value });
  for (const button of toggles) {
    const key = button.dataset.liveControl;
    button.onclick = () => pushLiveAudio({ [key]: !configuration.settings[key] });
  }

  function bindVolume(id, field) {
    el(id).oninput = (e) => {
      const value = Number(e.target.value);
      el(id + "Val").textContent = value + "%";
      pushLiveAudio({ [field]: value });
    };
  }
  bindVolume("liveSongVol", "song_volume");
  bindVolume("liveBgmVol", "bgm_volume");

  const offset = el("liveSyncOffset");
  let editingOffset = false;
  offset.oninput = () => { editingOffset = true; };
  offset.onblur = () => {
    editingOffset = false;
    offset.value = configuration?.settings.song_sync_offset_ms ?? 800;
  };
  offset.onchange = (e) => {
    editingOffset = false;
    const v = Math.max(0, Math.min(4000, Math.round(Number(e.target.value) || 0)));
    e.target.value = v;
    pushLiveAudio({ song_sync_offset_ms: v });
  };

  return () => {
    const s = configuration?.settings;
    if (!s) return;
    mode.value = s.audience_mode;
    mode.disabled = false;
    for (const button of toggles) {
      const enabled = s[button.dataset.liveControl];
      button.disabled = typeof enabled !== "boolean";
      button.setAttribute("aria-pressed", String(enabled === true));
    }
    if (el("liveSongVol")) {
      el("liveSongVol").value = s.song_volume ?? 95;
      el("liveSongVolVal").textContent = (s.song_volume ?? 95) + "%";
    }
    if (!editingOffset) offset.value = s.song_sync_offset_ms ?? 800;
    if (el("liveBgmVol")) {
      el("liveBgmVol").value = s.bgm_volume ?? 25;
      el("liveBgmVolVal").textContent = (s.bgm_volume ?? 25) + "%";
    }
  };
}
