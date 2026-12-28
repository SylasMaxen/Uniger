// The switch that clears mods out of the game folder and puts them back.

import { action, call, refresh } from "./app.js";
import { ask, h, notify } from "./dom.js";

const count = (n) => `${n.toLocaleString()} ${n === 1 ? "file" : "files"}`;
const names = (groups) => h("ul", {}, groups.map((g) => h("li", {}, g.name, h("span", { class: "quiet num" }, `  ${count(g.files)}`))));
const warn = (notes) => notes.forEach((n) => notify(n, true));

function cleared(notes) {
  warn(notes);
  if (notes.length === 0) notify("The game folder is vanilla. Your mods are set aside.");
}

export async function vanillaSwitch(game) {
  const result = await call("vanilla_view", { game: game.id });
  if (!result) return null;
  const { groups, held, left } = result.value;
  const aside = held.reduce((sum, item) => sum + item.files, 0);
  const putBack = aside > 0 && h("button", { onclick: action("undo_vanilla", { game: game.id }, (notes) => {
    warn(notes);
    if (notes.length === 0) notify("Your mods are back where they were.");
  }) }, "Put my mods back");
  if (groups.length > 0) {
    return h("section", { class: "note stack" },
      h("h2", {}, "There are mods in the game folder"),
      names(groups),
      h("p", { class: "quiet" }, "Uniger moves these out of the way, and you can put them back at any time. It can't tell whether game data such as regulation.bin was modded, so that stays."),
      h("div", { class: "row" },
        h("button", { class: "main", onclick: action("make_vanilla", { game: game.id }, cleared) }, "Make it vanilla"),
        putBack));
  }
  if (aside === 0 && left.length === 0) return null;
  return h("section", { class: "note stack" },
    h("h2", {}, left.length > 0 ? "Some mods may still be in the game folder" : "The game folder is vanilla"),
    left.length > 0 && h("ul", {}, left.map((l) => h("li", {}, l))),
    aside > 0 && h("p", { class: "quiet" }, `${count(aside)} from your mods ${aside === 1 ? "is" : "are"} set aside.`),
    putBack);
}

/// Offers to clear the game folder before a vanilla start. Resolves to "clean",
/// "anyway" or "cancel", or to nothing if there is nothing it could move.
export async function cleanFirst(game, concerns) {
  const groups = (await call("vanilla_view", { game: game.id }))?.value.groups ?? [];
  if (groups.length === 0) return undefined;
  const go = await ask({
    title: "Make the game folder vanilla first?",
    body: [
      h("ul", {}, concerns.map((c) => h("li", {}, c))),
      h("p", {}, "Going online with mods can get your account banned. Uniger can set these aside, and you can put them back later:"),
      names(groups),
    ],
    other: "Play anyway",
    confirm: "Make it vanilla and play",
  });
  if (!go) return "cancel";
  if (go === "other") return "anyway";
  const result = await call("make_vanilla", { game: game.id });
  await refresh();
  if (!result) return "cancel";
  return "clean";
}
