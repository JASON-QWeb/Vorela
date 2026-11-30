import { action, api, configuration, el, notify } from "./settings.js";
import { inLanguage, lang, t, tr } from "./i18n.js";

export const LINE_LIMIT = 600;
const DOUBLE_CLICK_MS = 600;
const DOUBLE_CLICK_RADIUS_PX = 4;
const rowFields = ["seq", "at", "kind", "text", "author", "raw_text", "gift_name", "gift_count"];
const isAudienceRow = row => /·(?:弹幕|礼物)$/.test(row.kind);
const isGift = row => /·礼物$/.test(row.kind);
const spoken = (template, ...args) => inLanguage(configuration?.settings.live_language, template, ...args);

export function trimComposerText(value) {
  // Match Rust's str::trim, including U+0085 and excluding U+FEFF.
  return value.match(/\P{White_Space}(?:.*\P{White_Space})?/su)?.[0] ?? "";
}

function audienceDraft(text) {
  return Array.from(trimComposerText(text)).slice(0, LINE_LIMIT).join("");
}

function giftDraft(row) {
  if (!row.gift_name) return spoken("谢谢你送的礼物！");
  return row.gift_count > 1
    ? spoken("谢谢你送的{0}×{1}！", row.gift_name, row.gift_count)
    : spoken("谢谢你送的{0}！", row.gift_name);
}

function paintFeed(list, events, emptyLabel, actions) {
  list.replaceChildren();
  if (!events.length) {
    const empty = document.createElement("div");
    empty.className = "empty-events";
    empty.textContent = emptyLabel;
    list.append(empty);
    return;
  }
  for (const row of [...events].reverse()) {
    const item = document.createElement("div"), time = document.createElement("time"),
      type = document.createElement("small"), p = document.createElement("p");
    time.textContent = new Date(row.at).toLocaleTimeString(lang === "en" ? "en-GB" : "zh-CN", { hour12: false });
    type.textContent = tr(row.kind);
    p.textContent = row.raw_text == null ? tr(row.text) : row.text;
    item.className = "event";
    item.append(time, type, p);
    if (actions) item.append(actions(row));
    list.append(item);
  }
}

function rowActions(row, reply, fill, prefill, repeatedClick) {
  const group = document.createElement("div");
  group.className = "feed-actions";
  reply.type = fill.type = "button";
  reply.className = fill.className = "btn-chip";
  reply.textContent = t("AI 回复");
  fill.textContent = t("填入");
  fill.onclick = click => {
    if (fill.disabled || repeatedClick(click)) return;
    if (isGift(row)) prefill("say", audienceDraft(giftDraft(row)));
    else prefill("reply", audienceDraft(row.raw_text ?? row.text), row.author);
  };
  group.append(reply, fill);
  return group;
}

export function audienceFeed(prefill) {
  const locked = new Set();
  let live = false, configured = false, eventsStamp, audienceRows, buttons = [];
  let lastPointerClick;

  function repeatedClick(click, key) {
    if (!click.detail) return false; // Keyboard activation has no pointer position.
    if (click.detail > 1) return true;
    const { clientX: x, clientY: y, timeStamp: at } = click;
    const previous = lastPointerClick;
    // A repaint can put another viewer under the pointer and reset Chromium's click count.
    if (previous && previous.key !== key && at - previous.at < DOUBLE_CLICK_MS &&
      Math.hypot(x - previous.x, y - previous.y) <= DOUBLE_CLICK_RADIUS_PX) return true;
    lastPointerClick = { x, y, at, key };
    return false;
  }

  function syncButtons() {
    for (const { reply, fill, gift, key } of buttons) {
      fill.disabled = gift && !configured;
      reply.disabled = !live || fill.disabled || locked.has(key);
    }
  }

  async function sendReply(row, key, click) {
    if (click.currentTarget.disabled || locked.has(key) || repeatedClick(click, key)) return;
    locked.add(key);
    syncButtons();
    // A local POST can finish between the two clicks of a single gesture.
    const gestureEnded = new Promise(resolve => setTimeout(resolve, DOUBLE_CLICK_MS));
    try {
      const text = row.raw_text ?? row.text;
      const prompt = isGift(row) ? spoken("请感谢观众送来的礼物，并回应附言（如有）：{0}", text) : text;
      await api("/api/command", {
        kind: "reply", text: audienceDraft(prompt), viewer: row.author,
      });
      notify(t("已提交 AI 回复"));
    } finally {
      gestureEnded.then(() => {
        locked.delete(key);
        syncButtons();
      });
    }
  }

  return function paintEvents(v, restarted) {
    if (live !== (v.phase === "live") || configured !== Boolean(configuration)) {
      live = v.phase === "live";
      configured = Boolean(configuration);
      syncButtons();
    }
    const events = v.events, stamp = v.events_seq ?? JSON.stringify(events);
    if (!restarted && stamp === eventsStamp) return;
    eventsStamp = stamp;
    el("eventCount").textContent = events.length ? t("{0} 条", events.length) : "";
    el("clearEvents").hidden = !events.length;
    paintFeed(el("events"), events, t("暂无直播事件"));
    const audience = events.filter(isAudienceRow);
    if (!restarted && audienceRows?.length === audience.length && audience.every((row, i) =>
      rowFields.every(field => row[field] === audienceRows[i][field]))) return;
    audienceRows = audience;
    buttons = [];
    paintFeed(el("audienceFeed"), audience, t("等待弹幕或礼物"), row => {
      const key = row.seq == null
        ? JSON.stringify([v.boot_id, row.at, row.kind, row.text, row.author, row.raw_text])
        : v.boot_id + "/" + row.seq;
      const reply = document.createElement("button"), fill = document.createElement("button");
      buttons.push({ reply, fill, gift: isGift(row), key });
      action(reply, click => sendReply(row, key, click));
      return rowActions(row, reply, fill, prefill, click => repeatedClick(click, key));
    });
    syncButtons();
  };
}
