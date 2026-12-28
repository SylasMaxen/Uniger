import { ask, h, notify } from "./dom.js";
import { installedBanner, installedPage, review } from "./installed.js";
import { findMods, soulsMods, soulsSaves } from "./souls.js";
import { follow, heldBack, syncBanner, syncSection } from "./sync.js";
import { cleanFirst, vanillaSwitch } from "./vanilla.js";
import { getMods, sharing, unityMods } from "./unity.js";
import { updateButton, updateSettings, watchForUpdates } from "./updates.js";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

/// What is on screen. `profile` is the one being looked at, which can differ
/// from the active one; null means Vanilla.
export const view = { page: "elden-ring", profile: undefined, tab: "Mods" };
let overview;
let working = 0;
export const isWorking = () => working > 0;

/// Calls the app. Failures are shown to the player and return undefined.
export async function call(command, args = {}) {
  const busy = document.getElementById("busy");
  // Quick calls shouldn't flash the bar.
  const timer = setTimeout(() => (busy.hidden = false), 300);
  working++;
  try {
    return { value: await invoke(command, args) };
  } catch (error) {
    notify(String(error), true);
    return undefined;
  } finally {
    clearTimeout(timer);
    if (--working === 0) {
      busy.hidden = true;
      progress("Working", 0, 0);
    }
  }
}

function progress(message, done, total) {
  const busy = document.getElementById("busy");
  busy.firstElementChild.textContent = message;
  const bar = busy.lastElementChild;
  if (total > 0) {
    bar.max = total;
    bar.value = done;
  } else {
    bar.removeAttribute("value");
  }
}

/// Runs a command from a button, then redraws. The button can't be pressed twice.
export function action(command, args, after) {
  return async (event) => {
    const button = event?.currentTarget;
    if (button) button.disabled = true;
    const result = await call(command, typeof args === "function" ? args() : args);
    if (result && after) await after(result.value);
    await refresh();
    if (button) button.disabled = false;
  };
}

export async function refresh() {
  const result = await call("overview");
  if (!result) return;
  overview = result.value;
  await draw();
}

export function show(changes) {
  Object.assign(view, changes);
  return draw();
}

let drawing = 0;
async function draw() {
  const turn = ++drawing;
  const main = document.getElementById("main");
  drawRail();
  const game = overview.games.find((g) => g.id === view.page);
  if (game && (view.profile === undefined || (view.profile !== null && !game.profiles.includes(view.profile)))) {
    view.profile = game.active;
  }
  const content = game ? await gamePage(game) : settingsPage();
  // A newer draw may have started while this one was loading.
  if (turn !== drawing) return;
  const top = main.dataset.key === key() ? main.scrollTop : 0;
  main.dataset.key = key();
  main.className = game && view.profile !== null ? "modded" : "";
  main.replaceChildren(...content.flat(3).filter(Boolean));
  main.scrollTop = top;
}

const key = () => JSON.stringify([view.page, view.profile, view.tab]);

function drawRail() {
  document.getElementById("rail").replaceChildren(
    h("strong", {}, "Uniger"),
    ...overview.games.map((g) =>
      h("button", { ariaCurrent: String(view.page === g.id), onclick: () => open(g) },
        g.name,
        h("small", { class: g.active ? "modded" : "" }, g.path ? g.active ?? "Vanilla" : "Not found"))),
    h("div", { class: "last" }, updateButton()),
    h("button", { ariaCurrent: String(view.page === "settings"), onclick: () => show({ page: "settings" }) }, "Settings"));
}

/// Goes to a game, and offers me3 the first time if the game needs it.
async function open(game) {
  await show({ page: game.id, profile: undefined, tab: "Mods" });
  if (needsMe3(game) && !declinedMe3) await offerMe3(game);
}

// ---- me3 ----------------------------------------------------------------------

/// Whether the player said no since Uniger started. Only Play asks again.
let declinedMe3 = false;

const needsMe3 = (game) => game.isSouls && !overview.me3;

const installMe3 = action("install_me3", {}, () => notify("me3 is installed."));

/// Offers to install me3. Resolves to whether it's there afterwards.
async function offerMe3(game) {
  const go = await ask({
    title: "Install me3?",
    body: [
      h("p", {}, `${game.name} needs me3, a free mod loader, to start with mods. Uniger can download it from me3's GitHub page and set it up for you.`),
      h("p", { class: "quiet" }, "Vanilla works without it."),
    ],
    confirm: "Install me3",
    modded: true,
  });
  declinedMe3 = !go;
  if (go) await installMe3();
  return Boolean(overview.me3);
}

// ---- A game ------------------------------------------------------------------

async function gamePage(game) {
  const profile = view.profile;
  const tabs = game.isSouls ? (profile === null ? ["Saves", "Already installed"] : ["Mods", "Find mods", "Saves", "Share"]) : profile === null ? [] : ["Mods", "Get mods", "Share"];
  const tab = tabs.includes(view.tab) ? view.tab : tabs[0];
  const pages = {
    Mods: game.isSouls ? soulsMods : unityMods,
    "Find mods": findMods,
    Saves: soulsSaves,
    "Already installed": installedPage,
    "Get mods": getMods,
    Share: async () => [syncSection(game, profile, status, overview.github), !game.isSouls && (await sharing(game, profile))],
  };
  const status = profile === null
    ? Promise.resolve(null)
    : call("sync_status", { game: game.id, profile, fresh: false }).then((result) => result?.value);
  return [
    h("div", { class: "row" },
      h("h1", { class: "grow" }, game.name),
      profile !== null && [
        h("button", { class: "plain", onclick: action("open_profile_folder", { game: game.id, name: profile }) }, "Open folder"),
        h("button", { class: "plain", onclick: () => rename(game, profile) }, "Rename"),
        h("button", { class: "plain", onclick: () => remove(game, profile) }, "Delete"),
      ]),
    !game.path && h("div", { class: "note stack" },
      h("p", {}, `${game.name} wasn't found on this PC. If it's installed, choose its folder.`),
      h("button", { onclick: action("choose_game_folder", { game: game.id }) }, "Choose folder")),
    needsMe3(game) && h("div", { class: "note stack" },
      h("p", {}, `me3 isn't installed. ${game.name} needs it to start with mods.`),
      h("button", { onclick: installMe3 }, "Install me3")),
    game.isSouls && installedBanner(game),
    profilePicker(game),
    statePanel(game, profile),
    profile === null && game.isSouls && game.path && (await vanillaSwitch(game)),
    profile !== null && syncBanner(game, profile, status),
    tabs.length > 0 && h("div", { class: "tabs", role: "tablist" },
      tabs.map((name) => h("button", { role: "tab", ariaSelected: String(name === tab), onclick: () => show({ tab: name }) }, name))),
    tabs.length > 0 ? await pages[tab](game, profile)
      : h("p", { class: "quiet" }, "Vanilla starts the game without mods. Uniger removes the loader files it added to the game folder."),
  ];
}

function profilePicker(game) {
  const chip = (name, label) => h("button", {
    class: `${name === null ? "vanilla " : ""}${game.active === name ? "active" : ""}`,
    ariaPressed: String(view.profile === name),
    title: game.active === name ? `${label} is active` : label,
    onclick: () => show({ profile: name }),
  }, h("span", {}, label));
  return h("div", { class: "profiles" },
    chip(null, "Vanilla"),
    game.profiles.map((name) => chip(name, name)),
    h("button", { class: "plain", onclick: () => create(game) }, "+ New profile"),
    h("button", { class: "plain", onclick: follow }, "Follow a friend's"));
}

/// The three things a switch changes, for the profile being looked at.
function facts(game, profile) {
  const modded = profile !== null;
  if (!game.isSouls) {
    return [["Mods", modded ? "On, through BepInEx" : "Off"], ["Save", "Shared with vanilla"]];
  }
  return [
    ["Anti-cheat", game.hasAntiCheat ? (modded ? "Off" : "On") : "None in this game"],
    ["Save", modded ? "This profile's own" : "Your original"],
    ["Official servers", modded ? "Blocked" : "Available"],
  ];
}

function statePanel(game, profile) {
  const active = game.active === profile;
  const label = profile ?? "Vanilla";
  return h("section", { class: "state" },
    h("dl", {}, facts(game, profile).map(([term, value]) => h("div", {}, h("dt", {}, term), h("dd", {}, value)))),
    active
      ? h("button", { class: "main", disabled: !game.path, onclick: () => play(game) }, `Play ${label}`)
      : h("button", { class: "main", onclick: action("switch_profile", { game: game.id, name: profile }, (notes) => {
          notes.forEach((n) => notify(n));
        }) }, `Switch to ${label}`));
}

async function play(game, ignoreConcerns = false) {
  if (game.active !== null && needsMe3(game) && !(await offerMe3(game))) return;
  const result = await call("launch", { game: game.id, ignoreConcerns });
  if (!result) return;
  const { started, concerns, notes, sync } = result.value;
  notes.forEach((n) => notify(n));
  if (started) return notify(`Starting ${game.name}.`);
  if (sync) {
    const next = await heldBack(game, game.active, sync);
    if (!next) return;
    // Choosing to play out of date doesn't answer the other question.
    if (next !== "anyway" || concerns.length === 0) return play(game, next === "anyway");
  }
  const modded = game.active !== null;
  if (!modded && game.isSouls) {
    const next = await cleanFirst(game, concerns);
    if (next) return next === "cancel" ? undefined : play(game, next === "anyway");
  }
  const go = await ask({
    title: modded ? "Another mod loader is in the game folder" : "Mods may still be active",
    body: [
      h("ul", {}, concerns.map((c) => h("li", {}, c))),
      h("p", {}, modded
        ? "It starts together with me3, which can crash the game or load mods twice."
        : game.isSouls
        ? "Going online like this can get your account banned. Remove these files, or use Verify integrity of game files in Steam."
        : "Uniger didn't add these, so it won't remove them."),
    ],
    other: game.isSouls && "Look through them",
    confirm: "Play anyway",
    modded,
  });
  if (go === "other") await review();
  else if (go) await play(game, true);
}

async function create(game) {
  const name = await ask({ title: `New ${game.name} profile`, input: { label: "Name" }, confirm: "Create", modded: true });
  if (name && (await call("create_profile", { game: game.id, name }))) {
    Object.assign(view, { profile: name, tab: "Mods" });
    await refresh();
  }
}

async function rename(game, name) {
  const to = await ask({ title: "Rename profile", input: { label: "Name", value: name }, confirm: "Rename", modded: true });
  if (to && to !== name && (await call("rename_profile", { game: game.id, name, to }))) {
    view.profile = to;
    await refresh();
  }
}

async function remove(game, name) {
  const go = await ask({
    title: `Delete "${name}"?`,
    body: [h("p", {}, game.isSouls
      ? "This deletes the profile and its copies of the mods. Its save file stays in the game's save folder."
      : "This deletes the profile, its mods and their settings.")],
    confirm: "Delete",
  });
  if (go) {
    await call("delete_profile", { game: game.id, name });
    await refresh();
  }
}

// ---- Settings -----------------------------------------------------------------

function settingsPage() {
  const place = (name, path, command, args, missing) =>
    h("li", {},
      h("div", { class: "grow" }, h("span", { class: "name" }, name), h("span", { class: path ? "quiet" : "bad" }, path ?? missing)),
      h("button", { onclick: action(command, args) }, "Choose"));
  const { games, me3, me3IsOwn, steam, r2modmanFolder, shareR2modmanFolder } = overview;
  return [
    h("h1", {}, "Settings"),
    h("ul", { class: "list" },
      place("Steam", steam, "choose_steam", {}, "Not found"),
      games.map((g) => place(g.name, g.path, "choose_game_folder", { game: g.id }, "Not found")),
      place("me3", me3, "choose_me3", {}, "Not installed. Elden Ring and Dark Souls III need it for mods.")),
    h("div", { class: "row" },
      h("button", { onclick: action("detect_again", {}) }, "Find everything again"),
      !me3 && h("button", { onclick: installMe3 }, "Install me3"),
      me3IsOwn && h("button", { onclick: action("install_me3", {}, () => notify("me3 is up to date.")) }, "Update me3"),
      h("button", { class: "plain", onclick: () => call("open_link", { target: "me3" }) }, "About me3")),
    h("section", { class: "stack" },
      h("h2", {}, "r2modman"),
      h("label", { class: "row" },
        h("input", {
          type: "checkbox", checked: shareR2modmanFolder, disabled: !r2modmanFolder && !shareR2modmanFolder,
          onchange: (e) => action("share_r2modman_folder", { share: e.target.checked }, (notes) => notes.forEach((n) => notify(n)))(),
        }),
        "Use r2modman's Risk of Rain 2 profiles directly"),
      h("p", { class: "quiet" }, r2modmanFolder || shareR2modmanFolder
        ? "Both programs then show the same profiles. Close r2modman while you change mods here, so they don't overwrite each other."
        : "r2modman has no Risk of Rain 2 profiles on this PC.")),
    updateSettings(draw),
  ];
}

// ---- Start ---------------------------------------------------------------------

listen("progress", ({ payload }) => progress(payload.message, payload.done, payload.total));

const canDrop = () => {
  const game = overview?.games.find((g) => g.id === view.page);
  return game?.isSouls && view.profile !== null && view.tab === "Mods";
};
listen("tauri://drag-enter", () => document.body.classList.toggle("dropping", Boolean(canDrop())));
listen("tauri://drag-leave", () => document.body.classList.remove("dropping"));
listen("tauri://drag-drop", ({ payload }) => {
  document.body.classList.remove("dropping");
  if (canDrop()) action("add_dropped", { game: view.page, profile: view.profile, paths: payload.paths })();
});

refresh().then(() => watchForUpdates(() => {
  // Leave the page alone if something is being typed or chosen on it.
  drawRail();
  if (view.page === "settings") draw();
}));
