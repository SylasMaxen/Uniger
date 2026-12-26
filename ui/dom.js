// Small helpers for building the page. Text always goes in as text, never as
// HTML, because mod names and descriptions come from strangers.

export function h(tag, props = {}, ...children) {
  const el = document.createElement(tag);
  for (const [key, value] of Object.entries(props ?? {})) {
    if (value === undefined || value === null || value === false) continue;
    if (key.startsWith("on")) el.addEventListener(key.slice(2), value);
    else if (key === "class") el.className = value;
    else if (key in el && key !== "list") el[key] = value;
    else el.setAttribute(key, value === true ? "" : value);
  }
  el.append(...children.flat(3).filter((c) => c !== null && c !== undefined && c !== false));
  return el;
}

const dialog = () => document.getElementById("dialog");

/// Shows a dialog and resolves to the typed text, `true`, "other" for
/// the second choice, or `null` if cancelled.
export function ask({ title, body = [], input, other, confirm, modded = false }) {
  const field = input && h("input", { type: "text", value: input.value ?? "", ariaLabel: input.label, required: true, maxLength: input.max ?? 60, spellcheck: false });
  const box = dialog();
  box.className = modded ? "modded" : "";
  return new Promise((resolve) => {
    let answer = null;
    const form = h("form", { method: "dialog", onsubmit: () => (answer = field ? field.value.trim() : true) },
      h("h2", {}, title),
      body,
      field && h("label", { class: "stack" }, input.label, field),
      h("div", { class: "row" },
        h("button", { type: "button", onclick: () => box.close() }, "Cancel"),
        other && h("button", { type: "button", onclick: () => { answer = "other"; box.close(); } }, other),
        h("button", { class: "main", type: "submit" }, confirm)));
    box.replaceChildren(form);
    box.onclose = () => resolve(answer);
    box.showModal();
    field?.select();
  });
}

export function notify(message, error = false) {
  const item = h("div", { class: error ? "error" : "", role: error ? "alert" : undefined },
    h("p", {}, message),
    h("button", { class: "plain", ariaLabel: "Dismiss", onclick: () => item.remove() }, "✕"));
  document.getElementById("notices").append(item);
  // Errors stay until dismissed.
  // Longer messages get more time to be read.
  if (!error) setTimeout(() => item.remove(), 3500 + message.length * 60);
}
