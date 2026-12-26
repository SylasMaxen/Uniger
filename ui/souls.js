// Pages for Elden Ring and Dark Souls III.

import { action, call, show } from "./app.js";
import { ask, h, notify } from "./dom.js";

export async function soulsMods(game, profile) {
  const result = await call("souls_view", { game: game.id, profile });
  if (!result) return [];
  const { mods, conflicts } = result.value;
  const at = { game: game.id, profile };
  const add = h("div", { class: "row" },
    h("button", { onclick: action("choose_mod_files", at) }, "Add files"),
    h("button", { onclick: action("choose_mod_folder", at) }, "Add a folder"),
    h("button", { class: "plain", onclick: () => show({ tab: "Find mods" }) }, "Find mods on Nexus"));
  if (mods.length === 0) {
    return h("div", { class: "empty" },
      h("p", {}, "Find a mod on Nexus Mods and download it there, then add the .zip, .7z or .dll here. You can also drop files on this window."),
      add);
  }
  const clashes = Object.entries(conflicts);
  return [
    add,
    clashes.length > 0 && h("details", { class: "note" },
      h("summary", {}, clashes.length === 1 ? "Two or more mods replace the same file" : `Mods clash over ${clashes.length} files`),
      h("p", { class: "quiet" }, "Only one version of each file can load. Turn off a mod, or look for a merged version."),
      h("ul", {}, clashes.slice(0, 50).map(([file, names]) => h("li", {}, `${file}: ${names.join(", ")}`)))),
    h("ul", { class: "list" }, mods.map((mod, i) => modRow(at, mod, i, mods.length))),
  ];
}

function modRow(at, mod, i, count) {
  const move = (label, name, index, disabled) =>
    h("button", { class: "plain", ariaLabel: `${name} ${mod.name}`, title: name, disabled, onclick: action("move_mod", { ...at, id: mod.id, index }) }, label);
  const single = mod.parts.length === 1;
  return h("li", { class: mod.enabled ? "" : "off" },
    h("input", { type: "checkbox", checked: mod.enabled, ariaLabel: `Use ${mod.name}`, onchange: (e) => action("toggle_mod", { ...at, id: mod.id, enabled: e.target.checked })() }),
    h("div", { class: "grow" },
      h("span", { class: "name" }, mod.name),
      single
        ? h("span", { class: "quiet" }, describe(mod.parts[0]))
        : h("div", { class: "parts" }, mod.parts.map((part) =>
            h("label", {},
              h("input", { type: "checkbox", checked: part.enabled, onchange: (e) => action("toggle_part", { ...at, id: mod.id, path: part.path, enabled: e.target.checked })() }),
              describe(part))))),
    move("↑", "Move up", i - 1, i === 0),
    move("↓", "Move down", i + 1, i === count - 1),
    h("button", { class: "plain", onclick: () => removeMod(at, mod) }, "Remove"));
}

const describe = (part) => (part.kind === "dll" ? `Runs code: ${part.path}` : part.path ? `Game files: ${part.path}` : "Game files");

async function removeMod(at, mod) {
  if (await ask({ title: `Remove "${mod.name}"?`, body: [h("p", {}, "This deletes the profile's copy of the mod.")], confirm: "Remove", modded: true })) {
    await action("remove_mod", { ...at, id: mod.id })();
  }
}

const wanted = { query: "", sort: "downloads" };

/// Searches Nexus Mods. Results open in the browser, where the player downloads them.
export function findMods(game) {
  const list = h("ul", { class: "list" });
  const count = h("p", { class: "quiet", role: "status" }, "Searching Nexus Mods.");
  const more = h("button", { hidden: true, onclick: () => load(false) }, "Show more");
  let shown = 0;
  let turn = 0;

  async function load(reset) {
    const mine = ++turn;
    if (reset) shown = 0;
    more.disabled = true;
    const result = await call("search_nexus", { game: game.id, ...wanted, offset: shown });
    // A newer search may have started while this one was loading.
    if (mine !== turn) return;
    more.disabled = false;
    if (reset) list.replaceChildren();
    if (!result) {
      more.hidden = reset;
      count.textContent = "The search didn't work. You can still search on the Nexus Mods site.";
      return;
    }
    const { mods, total } = result.value;
    shown += mods.length;
    list.append(...mods.map((mod) => nexusRow(game, mod)));
    count.textContent = total === 0
      ? "No mods have that in their name."
      : `${total.toLocaleString()} ${total === 1 ? "mod" : "mods"}, without adult content.`;
    more.hidden = mods.length === 0 || shown >= total;
  }

  let wait;
  const controls = h("div", { class: "row" },
    h("input", { class: "grow", type: "search", placeholder: "Search Nexus Mods by name", ariaLabel: "Search Nexus Mods by name", value: wanted.query,
      oninput: (e) => { wanted.query = e.target.value; clearTimeout(wait); wait = setTimeout(() => load(true), 400); } }),
    h("select", { ariaLabel: "Sort by", onchange: (e) => { wanted.sort = e.target.value; clearTimeout(wait); load(true); } },
      [["downloads", "Most downloaded"], ["endorsements", "Most endorsed"], ["updated", "Recently updated"]].map(([value, label]) =>
        h("option", { value, selected: value === wanted.sort }, label))),
    h("button", { onclick: () => call("open_nexus_search", { game: game.id, query: wanted.query }) }, "Search on the site"));
  load(true);
  return [
    controls,
    h("p", { class: "quiet" }, "Download mods on their Nexus page, then add the file in the Mods tab."),
    count, list, more,
  ];
}

function nexusRow(game, mod) {
  const by = [mod.version, mod.author && `by ${mod.author}`].filter(Boolean).join(" ");
  return h("li", {},
    h("img", { src: mod.thumbnailUrl || undefined, alt: "", loading: "lazy" }),
    h("div", { class: "grow" },
      h("span", { class: "name" }, mod.name, h("span", { class: "quiet num" }, `  ${by}`)),
      h("span", { class: "quiet one", title: mod.summary }, mod.summary),
      h("span", { class: "quiet num" }, `${mod.downloads.toLocaleString()} downloads, ${mod.endorsements.toLocaleString()} endorsements`,
        mod.updatedAt && `, updated ${new Date(mod.updatedAt).toLocaleDateString(undefined, { dateStyle: "medium" })}`)),
    h("button", { ariaLabel: `Open ${mod.name} on Nexus Mods`, onclick: () => call("open_nexus_mod", { game: game.id, id: mod.id }) }, "Open page"));
}

export async function soulsSaves(game) {
  const result = await call("saves_view", { game: game.id });
  if (!result) return [];
  const { current, backups, vanillaFile } = result.value;
  const isVanilla = (file) => file.name.replace(/\.bak$/i, "").toLowerCase() === vanillaFile.toLowerCase();
  const date = (ms) => new Date(ms).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
  return [
    h("div", { class: "row" },
      h("button", { onclick: action("back_up_saves", { game: game.id }, (made) => notify(made ? "Saves backed up." : "There are no saves to back up yet.")) }, "Back up now"),
      h("button", { class: "plain", onclick: action("open_saves_folder", { game: game.id }) }, "Open save folder")),
    h("p", { class: "quiet" }, "Uniger backs up every save before each switch. It never copies a modded save over your vanilla one."),
    h("section", { class: "stack" },
      h("h2", {}, "Saves on this PC"),
      current.length === 0
        ? h("p", { class: "quiet" }, "None yet. Start the game once to create one.")
        : h("ul", {}, current.map((f) => h("li", {}, f.name, h("span", { class: "quiet" }, isVanilla(f) ? " (vanilla)" : ""))))),
    h("section", {},
      h("h2", {}, "Backups"),
      backups.length === 0
        ? h("p", { class: "quiet" }, "None yet.")
        : h("ul", { class: "list" }, backups.map((b) => h("li", {},
            h("div", { class: "grow" },
              h("span", { class: "name num" }, date(b.created)),
              h("span", { class: "quiet" }, `${b.reason}, ${b.files.length} ${b.files.length === 1 ? "file" : "files"}`)),
            h("button", { onclick: () => restore(game, b, isVanilla, date) }, "Restore"))))),
  ];
}

async function restore(game, backup, isVanilla, date) {
  const choice = h("select", { ariaLabel: "Save to restore" }, backup.files.map((f, i) =>
    h("option", { value: i }, `${f.name}${isVanilla(f) ? " (vanilla)" : ""}, account ${f.account}`)));
  const go = await ask({
    title: `Restore from ${date(backup.created)}`,
    body: [choice, h("p", { class: "quiet" }, "The save it replaces is backed up first.")],
    confirm: "Restore",
  });
  if (!go) return;
  const file = backup.files[Number(choice.value)];
  await action("restore_save", { game: game.id, backup: backup.id, account: file.account, file: file.name }, () => notify(`${file.name} was restored.`))();
}
