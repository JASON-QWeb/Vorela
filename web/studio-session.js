import { lang, t, tr } from "./i18n.js";
import { el } from "./settings.js";

const timeOfDay = new Intl.DateTimeFormat(lang === "en" ? "en-GB" : "zh-CN", {
  hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: false,
});

export function estimatedSpend(minutes, rate) {
  const amount = Math.max(0, minutes) * rate;
  return Number.isFinite(rate) && Number.isFinite(amount) ? t("约 ¥{0}", amount.toFixed(2)) : "—";
}

function paintDeadline(limit, now) {
  const chip = el("limitClock"), warning = el("limitWarning"), clock = el("limitTime");
  chip.hidden = !(limit > 0);
  const remaining = limit - now;
  const urgent = !chip.hidden && remaining < 120_000;
  const label = urgent ? t(remaining <= 0 ? "已到连线时限" : "不足 2 分钟") : "";
  if (warning.textContent !== label) warning.textContent = label;
  chip.classList.toggle("is-warn", urgent);
  if (chip.hidden) return;
  chip.title = t("自动结束时间 {0}", timeOfDay.format(limit));
  const seconds = Math.max(0, Math.ceil(remaining / 1000));
  const mmss = [Math.floor(seconds / 60), seconds % 60].map(n => String(n).padStart(2, "0")).join(":");
  clock.textContent = seconds ? t("剩余 {0}", mmss) : "";
}

function paintCollector(v, configuration) {
  const chip = el("deskAudienceState"), cfg = configuration?.settings;
  chip.hidden = !cfg;
  if (!cfg) return;
  let ready = false;
  switch (cfg.live_platform) {
    case "douyin":
      ready = /正在直播，弹幕已接入$/.test(v.douyin);
      chip.textContent = t("抖音弹幕 · {0}", tr(v.douyin || (cfg.douyin_room ? "等待接入" : "未设直播间")));
      break;
    case "youtube": {
      ready = v.input === "YouTube 已连接";
      const fallback = !cfg.youtube_video ? "未设视频" : !configuration.keys?.youtube ? "未设密钥" : "等待接入";
      chip.textContent = v.input?.startsWith("YouTube ")
        ? tr(v.input)
        : t("YouTube 弹幕 · {0}", tr(v.input || fallback));
      break;
    }
    case "other": chip.textContent = t("外部弹幕接入"); break;
    default: chip.textContent = t("未选平台");
  }
  chip.title = chip.textContent;
  chip.classList.toggle("is-live", ready);
}

export function paintSession(v, configuration, active) {
  const now = Date.now(), m = v.metrics;
  paintDeadline(active && v.phase !== "stopping" ? v.limit_at : 0, now);
  const estimate = el("estimateRow");
  estimate.hidden = !(active && v.started > 0 && Number.isFinite(v.estimate_cny_per_minute));
  el("estimatedSpend").textContent = estimate.hidden
    ? "" : estimatedSpend((now - v.started) / 60_000, v.estimate_cny_per_minute);
  el("bill").textContent =
    m.credits != null ? t("{0} 积分", m.credits)
    : m.billed_seconds != null ? t("{0} 秒", m.billed_seconds)
    : v.phase === "ended" ? t("平台未回传金额") : "—";
  paintCollector(v, configuration);
}
