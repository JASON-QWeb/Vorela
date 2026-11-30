import { lang, t, tr } from "./i18n.js";
import { deskBoot, el } from "./settings.js";

const timeOfDay = new Intl.DateTimeFormat(lang === "en" ? "en-GB" : "zh-CN", {
  hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: false,
});

export function estimatedSpend(minutes, rate) {
  const amount = Math.max(0, minutes) * rate;
  return Number.isFinite(rate) && Number.isFinite(amount) ? t("约 ¥{0}", amount.toFixed(2)) : "—";
}

function paintDeadline(remaining, limitAt) {
  const chip = el("limitClock"), warning = el("limitWarning"), clock = el("limitTime");
  chip.hidden = !Number.isFinite(remaining);
  const urgent = !chip.hidden && remaining < 120_000;
  const label = urgent ? t(remaining <= 0 ? "已到连线时限" : "不足 2 分钟") : "";
  if (warning.textContent !== label) warning.textContent = label;
  chip.classList.toggle("is-warn", urgent);
  if (chip.hidden) return;
  chip.title = Number.isFinite(limitAt) && limitAt > 0 ? t("自动结束时间 {0}", timeOfDay.format(limitAt)) : "";
  const seconds = Math.max(0, Math.ceil(remaining / 1000));
  const mmss = [Math.floor(seconds / 60), seconds % 60].map(n => String(n).padStart(2, "0")).join(":");
  clock.textContent = seconds ? t("剩余 {0}", mmss) : "";
}

function paintCollector(v, configuration) {
  const chip = el("deskAudienceState"), cfg = configuration?.settings;
  // A save can repaint an older poll. Another desk can also have newer settings than this form.
  const generation = cfg?.live_platform === "youtube" ? "youtube_generation" : "douyin_generation";
  const configCurrent = configuration?.boot_id === deskBoot;
  const settingsNewer = v.boot_id !== deskBoot || (configCurrent && configuration?.[generation] > v[generation]);
  const usePoll = v.collector_platform != null && !settingsNewer;
  const platform = usePoll ? v.collector_platform : cfg?.live_platform;
  const savedRoom = platform === "douyin" ? cfg?.douyin_room : cfg?.youtube_video;
  const room = usePoll ? v.collector_room_configured : savedRoom?.trim();
  const observed = platform === "douyin" && room && !settingsNewer ? v.douyin : "";
  const banner = el("douyinState");
  banner.textContent = observed ? t("抖音弹幕 · {0}", tr(observed)) : "";
  const connected = /正在直播，弹幕已接入$/.test(observed);
  banner.classList.toggle("is-ready", connected);
  chip.hidden = !cfg;
  if (chip.hidden) return;
  let ready = false;
  switch (platform) {
    case "douyin":
      ready = connected;
      chip.textContent = t("抖音弹幕 · {0}", tr(observed || (room ? "等待接入" : "未设直播间")));
      break;
    case "youtube": {
      const savedKey = configCurrent ? configuration.keys?.youtube : undefined;
      const key = usePoll ? v.youtube_key_configured ?? savedKey : savedKey;
      const input = room && key !== false && !settingsNewer ? v.input : "";
      ready = input === "YouTube 已连接";
      const fallback = !room ? "未设视频" : key === false ? "未设密钥" : "等待接入";
      chip.textContent = input?.startsWith("YouTube ")
        ? tr(input)
        : t("YouTube 弹幕 · {0}", tr(input || fallback));
      break;
    }
    case "other": chip.textContent = t("外部弹幕接入"); break;
    default: chip.textContent = t("未选平台");
  }
  chip.title = chip.textContent;
  chip.classList.toggle("is-live", ready);
}

export function paintSession(v, configuration, active) {
  const m = v.metrics;
  paintDeadline(active && v.phase !== "stopping" ? v.remaining_ms : null, v.limit_at);
  const estimate = el("estimateRow");
  estimate.hidden = !(active && Number.isFinite(v.elapsed_ms) && Number.isFinite(v.estimate_cny_per_minute));
  el("estimatedSpend").textContent = estimate.hidden
    ? "" : estimatedSpend(v.elapsed_ms / 60_000, v.estimate_cny_per_minute);
  el("bill").textContent =
    m.credits != null ? t("{0} 积分", m.credits)
    : m.billed_seconds != null ? t("{0} 秒", m.billed_seconds_exact ?? m.billed_seconds)
    : v.phase === "ended" ? t("平台未回传金额") : "—";
  paintCollector(v, configuration);
}
