// Sandboxed preload: the only bridge between the local dashboard and the
// Electron shell's update checker. No Node or filesystem access is exposed.

"use strict";

const { contextBridge, ipcRenderer } = require("electron");

const STATE_CHANNEL = "octop:update-state";

contextBridge.exposeInMainWorld("octopUpdater", {
  check: (manual = false) => ipcRenderer.invoke("octop:update-check", Boolean(manual)),
  status: () => ipcRenderer.invoke("octop:update-status"),
  download: () => ipcRenderer.invoke("octop:update-download"),
  cancel: () => ipcRenderer.invoke("octop:update-cancel"),
  action: (name) => ipcRenderer.invoke("octop:update-action", String(name || "")),
  onState: (listener) => {
    if (typeof listener !== "function") return () => {};
    const wrapped = (_event, snapshot) => listener(snapshot);
    ipcRenderer.on(STATE_CHANNEL, wrapped);
    return () => ipcRenderer.removeListener(STATE_CHANNEL, wrapped);
  },
});
