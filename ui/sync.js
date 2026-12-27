// Keeping a profile the same as a friend's.

import { action, call, refresh, show, view } from "./app.js";
import { ask, h, notify } from "./dom.js";

const plural = (n, one, many) => `${n} ${n === 1 ? one : many}`;
const time = (ms) => new Date(ms).toLocaleTimeString(undefined, { timeStyle: "short" });
const outdated = (status) => status.changes.length > 0 || status.settingsFiles > 0;
/// Whether Uniger can change anything itself, or only the player can.
const fixable = (status) => status.settingsFiles > 0 || status.changes.some((c) => !c.byHand);

/// Fills in once the shared profile was checked, so the page doesn't wait for it.
export function syncBanner(game, profile, status) {
  const box = h("div", { hidden: true });
  status.then((found) => {
    if (!found) return;
    box.hidden = false;
    box.append(...[content(game, profile, found)].flat().filter(Boolean));
  });
  return box;
}

function content(game, profile, status) {
  const at = { game: game.id, profile };
  const again = h("button", { class: "plain", onclick: action("sync_status", { ...at, fresh: true }) }, "Check again");
  if (status.error) {
    return h("div", { class: "row" }, h("p", { class: "bad" }, `Couldn't check the shared profile. ${status.error}`), again);
  }
  if (status.role === "manager") {
    return status.unpublished
      ? h("div", { class: "note row" }, h("p", { class: "grow" }, "Your friends don't have your latest changes to this profile yet."), publish(at))
      : h("div", { class: "row quiet" }, "Your friends can get this version.");
  }
  if (!outdated(status)) {
    return h("div", { class: "row quiet" }, `Matches the shared profile. Checked at ${time(status.checkedAt)}.`, again);
  }
  return h("section", { class: "note stack wide" },
    h("h2", {}, "This profile doesn't match the shared one"),
    changes(game, status),
    h("div", { class: "row" },
      fixable(status) && h("button", { class: "main", onclick: update(at) }, status.changes.some((c) => c.byHand) ? "Update the rest" : "Update"),
      again));
}

function changes(game, status) {
  const byHand = status.changes.filter((c) => c.byHand);
  const rest = status.changes.filter((c) => !c.byHand);
  const what = { new: "New", outdated: "Out of date", removed: "Removed", setup: "Changed" };
  const row = (c) => h("li", {},
    h("span", { class: "kind" }, what[c.kind]),
    h("div", { class: "grow" }, h("span", { class: "name" }, c.name), h("span", { class: "quiet" }, c.detail)),
    c.byHand && h("button", { onclick: () => openPage(game, c) }, c.nexusMod ? "Open mod page" : "Search Nexus"));
  return [
    byHand.length > 0 && h("p", {}, "Download these from Nexus Mods, then add the files in the Mods tab:"),
    byHand.length > 0 && h("ul", { class: "list" }, byHand.map(row)),
    fixable(status) && h("p", {}, "Uniger can change these for you:"),
    rest.length > 0 && h("ul", { class: "list" }, rest.map(row)),
    status.settingsFiles > 0 && h("p", { class: "quiet" }, `${plural(status.settingsFiles, "settings file", "settings files")} from the manager. This replaces your own changes to ${status.settingsFiles === 1 ? "it" : "them"}.`),
  ];
}

const openPage = (game, c) =>
  c.nexusMod ? call("open_nexus_mod", { game: game.id, id: c.nexusMod }) : call("open_nexus_search", { game: game.id, query: c.name });

const told = (notes) => notes.forEach((n) => notify(n));
const update = (at) => action("update_from_shared", at, told);
const publish = (at) => h("button", { class: "main", onclick: action("publish", at, () => notify("Published. Your friends will be told when they open Uniger or start the game.")) }, "Publish changes");

/// Asks what to do when a launch was held back. Resolves to whether to start
/// anyway, start again after an update, or not at all.
export async function heldBack(game, profile, status) {
  const all = fixable(status) && !status.changes.some((c) => c.byHand);
  const answer = await ask({
    title: "This profile is out of date",
    body: [
      h("p", {}, "It doesn't match the shared profile, so playing together may not work."),
      h("ul", {},
        status.changes.map((c) => h("li", {}, c.detail ? `${c.name}: ${c.detail}` : c.name)),
        status.settingsFiles > 0 && h("li", {}, plural(status.settingsFiles, "settings file", "settings files"))),
    ],
    other: "Play anyway",
    confirm: all ? "Update and play" : "See what to do",
    modded: true,
  });
  if (answer === "other") return "anyway";
  if (answer && all) {
    const result = await call("update_from_shared", { game: game.id, profile });
    if (result) told(result.value);
    await refresh();
    return result ? "updated" : null;
  }
  if (answer) await show({ profile, tab: "Mods" });
  return null;
}

/// The part of the Share tab that is the same for every game.
export function syncSection(game, profile, status, github) {
  const box = h("section", { class: "stack" }, h("h2", {}, "Keep friends in sync"));
  status.then((found) => box.append(...section(game, profile, found, github).flat().filter(Boolean)));
  return box;
}

function section(game, profile, status, github) {
  const at = { game: game.id, profile };
  if (status?.role === "member") {
    return [
      h("p", {}, "This profile follows a friend's. Uniger tells you when it changes."),
      linkRow(status.link),
      h("button", { onclick: () => stop(at, "Stop following?", "You keep the profile and its mods, but won't hear about changes anymore.", "Stop following") }, "Stop following"),
    ];
  }
  const account = github
    ? h("div", { class: "row quiet" }, `Connected to GitHub as ${github}.`, h("button", { class: "plain", onclick: action("disconnect_github", {}) }, "Disconnect"))
    : connect();
  if (status) {
    return [
      h("p", {}, "You manage this profile. Send friends this link, which they add with \"Follow a friend's\" next to the profiles."),
      linkRow(status.link),
      github && h("div", { class: "row" },
        status.unpublished || status.error ? publish(at) : null,
        h("button", { onclick: () => stop(at, "Stop sharing?", "This deletes the shared profile from GitHub. Your friends keep their copies, but the link stops working for good.", "Stop sharing") }, "Stop sharing")),
      account,
    ];
  }
  return [
    h("p", { class: "quiet" }, `Friends can follow this profile with a link. When you publish a change, Uniger tells them what differs${game.isSouls ? " and links to the mods they need to download." : " and can update their profile."}`),
    github && h("p", { class: "quiet" }, game.isSouls
      ? "Anyone with the link can see the list of mods. The mods themselves aren't uploaded."
      : "Anyone with the link can see the list of mods and their settings files. The mods themselves aren't uploaded."),
    github && h("button", { class: "main", onclick: action("publish", at, copyLink) }, "Share this profile"),
    account,
  ];
}

function connect() {
  const token = h("input", { type: "password", placeholder: "GitHub token", ariaLabel: "GitHub token", size: 38, autocomplete: "off", required: true });
  const submit = action("connect_github", () => ({ token: token.value }));
  return h("div", { class: "stack" },
    h("p", {}, "To share, connect a free GitHub account once. Your friends don't need one."),
    h("ol", {},
      h("li", {}, "Open GitHub and press Generate token at the bottom of the page. Everything is filled in already."),
      h("li", {}, "Copy the token and paste it here.")),
    h("form", { class: "row", onsubmit: (e) => { e.preventDefault(); submit(); } },
      h("button", { type: "button", onclick: () => call("open_link", { target: "github-token" }) }, "Open GitHub"),
      token, h("button", { type: "submit" }, "Connect")),
    h("p", { class: "quiet" }, "This token can only change your gists, which is where shared profiles are stored. Windows Credential Manager keeps it on this PC."));
}

function linkRow(link) {
  return h("div", { class: "row" },
    h("input", { type: "text", readOnly: true, value: link, size: 52, ariaLabel: "Link to the shared profile", onfocus: (e) => e.target.select() }),
    h("button", { onclick: () => copyLink(link) }, "Copy link"));
}

async function copyLink(link) {
  await navigator.clipboard.writeText(link);
  notify("Link copied. Send it to your friends.");
}

async function stop(at, title, text, confirm) {
  if (await ask({ title, body: [h("p", {}, text)], confirm, modded: true })) await action("stop_sync", at)();
}

/// Creates a profile that follows a friend's.
export async function follow() {
  const link = await ask({ title: "Follow a friend's profile", input: { label: "Link they sent you", max: 200 }, confirm: "Open", modded: true });
  const found = link && (await call("preview_sync", { link }))?.value;
  if (!found) return;
  const souls = found.game !== "risk-of-rain2";
  const name = await ask({
    title: `Follow "${found.name}"`,
    body: [
      h("p", {}, souls
        ? "This creates a profile and lists the mods to download from Nexus Mods:"
        : `This installs ${plural(found.mods.length, "mod", "mods")} and ${plural(found.settingsFiles, "settings file", "settings files")}:`),
      h("ul", {}, found.mods.map((m) => h("li", {}, m))),
      h("p", {}, "Mods can run any code on your PC, and the manager can change this list later. Only continue if you trust them."),
    ],
    input: { label: "New profile name", value: found.name },
    confirm: souls ? "Create profile" : "Install",
    modded: true,
  });
  if (name && (await call("join_sync", { link, name }))) {
    Object.assign(view, { page: found.game, profile: name, tab: "Mods" });
    await refresh();
  }
}
