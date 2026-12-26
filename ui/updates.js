import { call, isWorking } from "./app.js";
import { h, notify } from "./dom.js";

const { invoke } = window.__TAURI__.core;
const SIX_HOURS = 6 * 60 * 60 * 1000;

let status;

/// Checks now and every few hours. Failures stay quiet, because being offline
/// shouldn't bother anyone who didn't ask.
export function watchForUpdates(redraw) {
  const check = async () => {
    try {
      status = await invoke("check_for_update");
      redraw();
    } catch (error) {
      console.warn("Update check failed:", error);
    }
  };
  check();
  setInterval(check, SIX_HOURS);
}

async function restart() {
  // Installing closes Uniger, which would cut off a mod install or a switch.
  if (isWorking()) return notify("Uniger is still working. Restart when it's done.");
  await call("restart_to_update");
}

export function updateButton() {
  return status?.ready && h("button", { class: "update", onclick: restart }, "Restart to update", h("small", {}, `Version ${status.ready} is ready`));
}

export function updateSettings(redraw) {
  const check = async (event) => {
    event.currentTarget.disabled = true;
    const result = await call("check_for_update");
    if (result) {
      status = result.value;
      if (!status.ready) notify("Uniger is up to date.");
    }
    redraw();
  };
  return h("section", { class: "stack" },
    h("h2", {}, "Uniger updates"),
    h("p", { class: "quiet" }, status?.ready
      ? `Version ${status.ready} is ready. It installs when you restart or close Uniger.`
      : "New versions download by themselves and install when you restart or close Uniger."),
    h("div", { class: "row" },
      status?.ready ? h("button", { onclick: restart }, "Restart to update") : h("button", { onclick: check }, "Check for updates"),
      status && h("span", { class: "quiet" }, `You have version ${status.current}`)));
}
