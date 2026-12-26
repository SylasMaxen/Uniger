// Pages for Risk of Rain 2.

import { action, call, refresh, show, view } from "./app.js";
import { ask, h, notify } from "./dom.js";

const icon = (url) => h("img", { src: url || undefined, alt: "", loading: "lazy" });
const text = ({ major, minor, patch }) => `${major}.${minor}.${patch}`;
const newest = { query: "", sort: "downloads" };

export async function unityMods(game, profile) {
  const result = await call("unity_view", { profile });
  if (!result) return [];
  const mods = result.value;
  if (mods.length === 0) {
    return h("div", { class: "empty" },
      h("p", {}, "This profile has no mods yet. Pick some from Thunderstore, or bring in a profile from r2modman or a friend."),
      h("div", { class: "row" },
        h("button", { class: "main", onclick: () => show({ tab: "Get mods" }) }, "Get mods"),
        h("button", { onclick: () => show({ tab: "Share" }) }, "Import a profile")));
  }
  const updates = mods.filter((m) => m.update);
  return [
    updates.length > 0 && h("div", { class: "row" },
      h("button", { onclick: action("install", { profile, names: updates.map((m) => m.name) }) }, `Update ${updates.length === 1 ? "1 mod" : `${updates.length} mods`}`)),
    h("ul", { class: "list" }, mods.map((m) => row(profile, m))),
  ];
}

function row(profile, m) {
  return h("li", { class: m.enabled ? "" : "off" },
    h("input", {
      type: "checkbox", checked: m.enabled, disabled: m.isLoader, ariaLabel: `Use ${m.title}`,
      title: m.isLoader ? "This loads the other mods, so it stays on" : "",
      onchange: (e) => action("toggle_unity_mod", { profile, name: m.name, enabled: e.target.checked })(),
    }),
    icon(m.icon),
    h("div", { class: "grow" },
      h("span", { class: "name" }, m.title, h("span", { class: "quiet num" }, `  ${text(m.version)} by ${m.owner}`)),
      h("span", { class: "quiet one" }, m.description),
      m.missing.length > 0 && h("span", { class: "bad" }, `Needs ${m.missing.join(", ")}`)),
    m.missing.length > 0 && h("button", { onclick: action("install", { profile, names: m.missing }) }, "Install missing"),
    m.update && h("button", { onclick: action("install", { profile, names: [m.name] }) }, `Update to ${text(m.update)}`),
    h("button", { class: "plain", onclick: () => uninstall(profile, m) }, "Remove"));
}

async function uninstall(profile, m) {
  const needed = m.neededBy.length > 0 && [h("p", {}, "These mods need it and may stop working:"), h("ul", {}, m.neededBy.map((n) => h("li", {}, n)))];
  if (await ask({ title: `Remove ${m.title}?`, body: [needed || h("p", {}, "Its settings stay in the profile.")].flat(), confirm: "Remove", modded: true })) {
    await action("uninstall", { profile, name: m.name })();
  }
}

export async function getMods(game, profile) {
  const list = h("ul", { class: "list" });
  const count = h("p", { class: "quiet" });
  const more = h("button", { hidden: true }, "Show more");
  const installed = new Set(((await call("unity_view", { profile }))?.value ?? []).map((m) => m.name));
  let shown = 0;
  let turn = 0;

  async function load(reset) {
    const mine = ++turn;
    if (reset) shown = 0;
    const result = await call("search", { ...newest, offset: shown });
    if (mine !== turn) return;
    if (!result) {
      count.textContent = "The mod list couldn't be loaded.";
      return;
    }
    const { hits, total, fetchedAt } = result.value;
    if (reset) list.replaceChildren();
    shown += hits.length;
    list.append(...hits.map((hit) => found(profile, hit, installed.has(hit.name))));
    count.textContent = `${total.toLocaleString()} mods. List from ${new Date(fetchedAt).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" })}.`;
    more.hidden = shown >= total;
  }

  let wait;
  more.onclick = () => load(false);
  const controls = h("div", { class: "row" },
    h("input", { class: "grow", type: "search", placeholder: "Search Thunderstore", ariaLabel: "Search Thunderstore", value: newest.query,
      oninput: (e) => { newest.query = e.target.value; clearTimeout(wait); wait = setTimeout(() => load(true), 200); } }),
    h("select", { ariaLabel: "Sort by", onchange: (e) => { newest.sort = e.target.value; load(true); } },
      [["downloads", "Most downloaded"], ["rating", "Top rated"], ["updated", "Recently updated"]].map(([value, label]) =>
        h("option", { value, selected: value === newest.sort }, label))),
    h("button", { onclick: action("refresh_index", {}) }, "Refresh list"));
  load(true);
  return [controls, count, list, more];
}

function found(profile, hit, installed) {
  return h("li", {},
    icon(hit.icon),
    h("div", { class: "grow" },
      h("span", { class: "name" }, hit.title, h("span", { class: "quiet num" }, `  ${hit.version} by ${hit.owner}`)),
      h("span", { class: "quiet one", title: hit.description }, hit.description),
      h("span", { class: "quiet num" }, `${hit.downloads.toLocaleString()} downloads`)),
    h("button", { class: "plain", onclick: action("open_link", { target: hit.name }) }, "Details"),
    installed
      ? h("button", { disabled: true }, "Installed")
      : h("button", { onclick: action("install", { profile, names: [hit.name] }, () => notify(`${hit.title} was installed.`)) }, "Install"));
}

export async function sharing(game, profile) {
  const theirs = (await call("r2modman_profiles"))?.value ?? [];
  const code = h("input", { type: "text", placeholder: "Profile code", ariaLabel: "Profile code", size: 38, spellcheck: false });
  const pick = h("select", { ariaLabel: "r2modman profile" }, theirs.map((name) => h("option", {}, name)));
  return [
    h("section", { class: "stack" },
      h("h2", {}, "Share a one-time copy"),
      h("p", { class: "quiet" }, "Works in Uniger and r2modman. It contains the mod list and settings files, not the mods. A code is stored on Thunderstore, and anyone who has it can open it."),
      h("div", { class: "row" },
        h("button", { onclick: action("export_code", { profile }, showCode) }, "Create a code"),
        h("button", { onclick: action("export_file", { profile }, (saved) => saved && notify("Profile exported.")) }, "Export a file"))),
    h("section", { class: "stack" },
      h("h2", {}, "Import as a new profile"),
      h("form", { class: "row", onsubmit: async (e) => { e.preventDefault(); review((await call("open_code", { code: code.value }))?.value); } },
        code, h("button", { type: "submit" }, "Open code"),
        h("button", { type: "button", onclick: async () => review((await call("open_shared_file"))?.value) }, "Open a file"))),
    theirs.length > 0 && h("section", { class: "stack" },
      h("h2", {}, "Copy from r2modman on this PC"),
      h("div", { class: "row" }, pick, h("button", { onclick: () => copy(pick.value) }, "Copy profile"))),
  ];
}

async function showCode(code) {
  const field = h("input", { type: "text", readOnly: true, value: code, ariaLabel: "Profile code", onfocus: (e) => e.target.select() });
  if (await ask({ title: "Your profile code", body: [field], confirm: "Copy", modded: true })) {
    await navigator.clipboard.writeText(code);
    notify("Code copied.");
  }
}

/// Shows what a shared profile would install before anything is downloaded.
async function review(shared) {
  if (!shared) return;
  const name = await ask({
    title: `Import "${shared.name}"`,
    body: [
      h("p", {}, `It installs ${shared.mods.length} mods and ${shared.settingsFiles} settings files. Mods can run any code on your PC, so only continue if you trust who sent it.`),
      h("ul", {}, shared.mods.map((m) => h("li", { class: m.enabled ? "" : "quiet" }, `${m.name} ${text(m.version)}${m.enabled ? "" : " (off)"}`))),
      shared.unavailable.length > 0 && h("p", { class: "bad" }, `Not on Thunderstore anymore, so left out: ${shared.unavailable.join(", ")}`),
    ].filter(Boolean),
    input: { label: "New profile name", value: shared.name },
    confirm: "Install",
    modded: true,
  });
  if (name) await finish(await call("import_shared", { name }), name);
}

async function copy(name) {
  const to = await ask({ title: `Copy "${name}"`, input: { label: "New profile name", value: name }, confirm: "Copy", modded: true });
  if (to) await finish(await call("copy_from_r2modman", { name, to }), to);
}

async function finish(result, name) {
  if (!result) return;
  Object.assign(view, { profile: name, tab: "Mods" });
  notify(`"${name}" is ready.`);
  await refresh();
}
