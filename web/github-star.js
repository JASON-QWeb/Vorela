import { t } from "./i18n.js";
import { action, api, el, notify, token } from "./settings.js";

const USES = "vorela.github-star.uses";
const DISMISSED = "vorela.github-star.dismissed";
const MIN_USES = 6;
const IDLE_MS = 30_000;

function savedUses() {
  return Math.min(MIN_USES, Math.max(0, Number(localStorage.getItem(USES)) || 0));
}

function showAction(mode) {
  el("starWithGh").hidden = mode !== "star";
  el("starOnGithub").hidden = mode !== "link";
}

function bindActions(dismiss, fallback) {
  el("dismissStar").onclick = dismiss;
  el("starOnGithub").addEventListener("click", dismiss);
  el("githubSettingsLink").addEventListener("click", dismiss);
  const button = el("starWithGh");
  action(button, async () => {
    if (el("starPrompt").hidden || button.hidden) return;
    button.disabled = true;
    try {
      if (await api("/api/github-star", undefined, "PUT") === true) {
        dismiss();
        notify(t("感谢你给 Vorela 点了 Star！"));
      } else {
        fallback();
      }
    } catch {
      fallback();
    } finally {
      button.disabled = false;
    }
  });
}

export function setupStarPrompt() {
  const panel = el("starPrompt");
  let uses = 0, dismissed = false, mode = null, lastActivity = performance.now();
  const activity = () => { lastActivity = performance.now(); };
  const close = () => { dismissed = true; panel.hidden = true; };
  function readStorage() {
    try {
      uses = savedUses();
      if (localStorage.getItem(DISMISSED)) close();
    } catch { close(); }
  }
  readStorage();
  const win = document.defaultView;
  for (const event of ["pointerdown", "keydown", "wheel", "focus", "blur", "visibilitychange"]) {
    win?.addEventListener(event, activity, { capture: true, passive: true });
  }
  win?.addEventListener("storage", readStorage);
  bindActions(() => {
    if (dismissed) return;
    close();
    try { localStorage.setItem(DISMISSED, "1"); } catch { /* Keep the disk preference below. */ }
    if (token) void api("/api/github-star/dismiss", {}).catch(() => {});
  }, () => {
    mode = "link";
    showAction(mode);
    notify(t("未能确认 Star，可以前往 GitHub 查看。"));
  });

  function recordUse() {
    activity();
    if (dismissed || uses >= MIN_USES) return;
    try {
      uses = Math.min(savedUses() + 1, MIN_USES);
      localStorage.setItem(USES, String(uses));
    } catch { close(); }
  }

  // The existing status poll supplies session state. A pending GitHub lookup
  // never delays that poll, and its result is rechecked against current activity.
  function sync(studioIdle) {
    if (dismissed || uses < MIN_USES || mode === "hidden") return;
    if (!studioIdle || document.hidden || !document.hasFocus() || el("confirm").open || el("audio").paused === false) {
      panel.hidden = true;
      activity();
      return;
    }
    if (!panel.hidden || performance.now() - lastActivity < IDLE_MS) return;
    if (mode === null) {
      mode = "checking";
      api("/api/github-star").then(result => { mode = result; }).catch(() => { mode = "hidden"; });
    } else if (mode === "star" || mode === "link") {
      showAction(mode);
      panel.hidden = false;
    }
  }
  return { recordUse, sync };
}
