export function studioDocument() {
  const nodes = new Map(), listeners = new Map();
  function element(tag = "div") {
    const handlers = new Map(), attrs = new Map(), classes = new Set();
    return {
      tag, value: "", dataset: {}, options: [], children: [], paints: 0, validity: { valid: true },
      classList: {
        toggle(name, on) { if (on) classes.add(name); else classes.delete(name); },
        add: name => classes.add(name), remove: name => classes.delete(name), contains: name => classes.has(name),
      },
      querySelector: () => null,
      querySelectorAll(selector) { return this.children.filter(child => child.tag === selector); },
      setAttribute: (key, value) => attrs.set(key, value), getAttribute: key => attrs.get(key),
      removeAttribute(key) { attrs.delete(key); delete this[key]; },
      cloneNode() { return { ...this }; },
      append(...children) { this.children.push(...children); }, add(option) { this.options.push(option); },
      replaceChildren() { this.children = []; this.options = []; this.paints++; },
      addEventListener(name, fn) {
        if (!handlers.has(name)) handlers.set(name, []);
        handlers.get(name).push(fn);
      },
      dispatch(name, extra = {}) {
        const e = { target: this, currentTarget: this, preventDefault() {}, ...extra };
        return Promise.all([...(handlers.get(name) || []), this["on" + name]].filter(Boolean).map(fn => fn(e)));
      },
      click() { if (!this.disabled) return this.dispatch("click", { detail: 1 }); },
      focus() { this.focused = true; },
      reportValidity() { return true; },
    };
  }
  const getElementById = id => {
    if (!nodes.has(id)) nodes.set(id, Object.assign(element(), { id }));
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
