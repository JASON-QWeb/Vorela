export function studioDocument() {
  const nodes = new Map(), listeners = new Map();
  function element(tag = "div") {
    const handlers = new Map(), attrs = new Map();
    return {
      tag, value: "", dataset: {}, options: [], children: [], paints: 0,
      classList: { toggle() {}, add() {}, remove() {} }, querySelector: () => null,
      querySelectorAll(selector) { return this.children.filter(child => child.tag === selector); },
      setAttribute: (key, value) => attrs.set(key, value), getAttribute: key => attrs.get(key),
      removeAttribute: key => attrs.delete(key),
      append(...children) { this.children.push(...children); }, add(option) { this.options.push(option); },
      replaceChildren() { this.children = []; this.options = []; this.paints++; },
      addEventListener(type, fn) {
        if (!handlers.has(type)) handlers.set(type, []);
        handlers.get(type).push(fn);
      },
      dispatch(type, extra = {}) {
        const e = { target: this, currentTarget: this, preventDefault() {}, ...extra };
        return Promise.all([...(handlers.get(type) || []), this["on" + type]].filter(Boolean).map(fn => fn(e)));
      },
      click() { if (!this.disabled) return this.dispatch("click", { detail: 1 }); },
      focus() { this.focused = true; },
      setRangeText(replacement, start, end) {
        this.value = this.value.slice(0, start) + replacement + this.value.slice(end);
        this.selectionEnd = start + replacement.length;
      },
    };
  }
  const getElementById = id => {
    if (!nodes.has(id)) nodes.set(id, element());
    return nodes.get(id);
  };
  getElementById("settings").elements = { namedItem: getElementById };
  const tabs = ["desk", "config"].map(tab => ({ ...element(), dataset: { tab } }));
  return {
    hidden: false, getElementById, createElement: element,
    querySelectorAll: selector => selector === ".tab" ? tabs : [],
    addEventListener: (type, fn) => listeners.set(type, fn),
    visibility(hidden) { this.hidden = hidden; listeners.get("visibilitychange")?.(); },
  };
}
