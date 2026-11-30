export function studioDocument() {
  const nodes = new Map(), listeners = new Map();
  const element = () => ({
    value: "", dataset: {}, options: [], children: [], paints: 0,
    classList: { toggle() {}, add() {}, remove() {} },
    querySelectorAll: () => [], addEventListener() {}, removeAttribute() {}, setAttribute() {},
    append(...children) { this.children.push(...children); }, add(option) { this.options.push(option); },
    replaceChildren() { this.children = []; this.options = []; this.paints++; },
  });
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
