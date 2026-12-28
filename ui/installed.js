// Mods that were installed in the game folder by hand.

import { action, call, refresh, show, view } from "./app.js";
import { ask, h, notify } from "./dom.js";

const TAB = "Already installed";
/// Games whose offer was turned down since Uniger started.
const declined = new Set();
const plural = (n, one, many) => `${n.toLocaleString()} ${n === 1 ? one : many}`;
const megabytes = (bytes) => bytes < 1e5 ? "under 0.1 MB" : `${(bytes / 1e6).toLocaleString(undefined, { maximumFractionDigits: 1 })} MB`;

export const review = () => show({ profile: null, tab: TAB });

/// Offers to manage mods that are in the game folder.
export function installedBanner(game) {
  const box = h("div", { hidden: true });
  if (!game.path || declined.has(game.id) || (view.profile === null && view.tab === TAB)) return box;
  call("installed_mods", { game: game.id }).then((result) => {
    const mods = result?.value.found.filter((f) => f.ticked && f.kind !== "loader") ?? [];
    if (mods.length === 0) return;
    box.hidden = false;
    box.append(h("section", { class: "note stack" },
      h("h2", {}, "Manage these mods with Uniger?"),
      h("p", {}, `${plural(mods.length, "mod is", "mods are")} installed in the ${game.name} folder. Uniger can move ${mods.length === 1 ? "it" : "them"} into a profile, so ${mods.length === 1 ? "it stays" : "they stay"} out of Vanilla.`),
      h("div", { class: "row" },
        h("button", { class: "main", onclick: review }, "Look through them"),
        h("button", { class: "plain", onclick: () => { declined.add(game.id); box.hidden = true; } }, "Not now"))));
  });
  return box;
}

export async function installedPage(game) {
  const result = await call("installed_mods", { game: game.id });
  if (!result) return [];
  const { found, left, held } = result.value;
  return [
    found.length > 0 ? choose(game, found) : h("p", { class: "quiet" }, "Uniger didn't find any mods it can move out of the game folder."),
    left.length > 0 && h("section", { class: "stack wide" },
      h("h2", {}, "What Uniger won't move"),
      h("ul", { class: "list" }, left.map((l) => h("li", {},
        h("div", { class: "grow" }, h("span", { class: "name" }, l.what), h("span", { class: "quiet" }, l.why)))))),
    held.length > 0 && h("section", { class: "stack wide" },
      h("h2", {}, "Moved out of the game folder"),
      h("p", { class: "quiet" }, "These files are kept so you can undo the move."),
      h("ul", { class: "list" }, held.map((item) => heldRow(game, item)))),
  ];
}

function choose(game, found) {
  const picked = new Set(found.filter((f) => f.ticked).map((f) => f.id));
  const go = h("button", { class: "main", onclick: () => move(game, found.filter((f) => picked.has(f.id))) }, "Move into a new profile");
  const update = () => (go.disabled = !found.some((f) => picked.has(f.id) && f.kind !== "loader"));
  update();
  return h("section", { class: "stack wide" },
    h("h2", {}, "In the game folder"),
    h("ul", { class: "list" }, found.map((f) => h("li", {},
      h("input", { type: "checkbox", checked: f.ticked, ariaLabel: `Move ${f.name}`, onchange: (e) => {
        if (e.target.checked) picked.add(f.id);
        else picked.delete(f.id);
        update();
      } }),
      h("div", { class: "grow" }, h("span", { class: "name" }, f.name), h("span", { class: "quiet" }, f.detail)),
      h("span", { class: "quiet num" }, megabytes(f.bytes))))),
    h("div", { class: "row" }, go));
}

async function move(game, items) {
  const name = await ask({
    title: "Move these into a new profile?",
    body: [
      h("ul", {}, items.map((f) => h("li", {}, f.kind === "loader" ? `${f.name} (set aside, not added)` : f.name))),
      h("p", {}, "Uniger backs up your saves, copies the mods and checks the copies. Then it moves the originals out of the game folder. You can undo this."),
      h("p", {}, "The profile starts with a copy of your normal save. If you already played with mods on that save, going online with it in Vanilla can get you banned."),
    ],
    input: { label: "Profile name", value: "My mods" },
    confirm: "Move",
    modded: true,
  });
  if (!name) return;
  const result = await call("import_installed", { game: game.id, name, ids: items.map((f) => f.id) });
  if (result) {
    Object.assign(view, { profile: name, tab: "Mods" });
    notify(`"${name}" is ready. Switch to it to play with these mods. To undo, open Vanilla and then ${TAB}.`);
    result.value.forEach((n) => notify(n, true));
  }
  await refresh();
}

function heldRow(game, item) {
  const at = { game: game.id, id: item.id };
  return h("li", {},
    h("div", { class: "grow" },
      h("span", { class: "name" }, item.profile === null ? "Set aside for Vanilla" : `For "${item.profile}"`),
      h("span", { class: "quiet num" }, `${plural(item.files, "file", "files")}, ${new Date(item.created).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" })}`)),
    h("button", { onclick: action("put_back", at, (warnings) => {
      warnings.forEach((w) => notify(w, true));
      notify(item.profile === null
        ? "The files are back in the game folder."
        : "The originals are back in the game folder. The profile still has its copies, so delete it if you don't need it.");
    }) }, "Undo"),
    h("button", { class: "plain", onclick: async () => {
      const go = await ask({
        title: "Delete the originals?",
        body: [h("p", {}, item.profile === null
          ? "These are the only copies. You can't put them back after this."
          : "You can't undo the move after this. The copies in the profile stay.")],
        confirm: "Delete",
      });
      if (go) await action("discard_held", at)();
    } }, "Delete"));
}
