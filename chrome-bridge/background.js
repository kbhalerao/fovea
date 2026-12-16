const BASE = "http://127.0.0.1:47821";

let polling = false;
let pushTimer = null;

async function pushTabs() {
  try {
    const allTabs = await chrome.tabs.query({});
    const tabs = allTabs.map((t) => ({
      id: t.id,
      windowId: t.windowId,
      title: t.title || "",
      url: t.url || "",
      active: Boolean(t.active),
    }));
    await fetch(`${BASE}/tabs`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ tabs }),
    });
  } catch {
    // Horizon is not running; stay quiet.
  }
}

function schedulePush() {
  if (pushTimer) {
    clearTimeout(pushTimer);
  }
  pushTimer = setTimeout(() => {
    pushTimer = null;
    pushTabs();
  }, 150);
}

async function handleCommand(cmd) {
  if (!cmd || !cmd.action) return;
  try {
    if (cmd.action === "focus") {
      await chrome.tabs.update(cmd.tabId, { active: true });
      await chrome.windows.update(cmd.windowId, { focused: true });
    } else if (cmd.action === "popout") {
      await chrome.windows.create({
        tabId: cmd.tabId,
        focused: true,
        type: "normal",
      });
    } else if (cmd.action === "close") {
      await chrome.tabs.remove(cmd.tabId);
    }
  } catch (err) {
    console.warn("Horizon bridge command failed:", err);
  }
}

async function pollLoop() {
  if (polling) return;
  polling = true;
  try {
    while (true) {
      let backoffMs = 0;
      try {
        const res = await fetch(`${BASE}/cmd`);
        if (res.ok) {
          const cmd = await res.json();
          if (cmd) {
            await handleCommand(cmd);
            await pushTabs();
          }
        } else {
          backoffMs = 1500;
        }
      } catch {
        backoffMs = 2000;
      }
      if (backoffMs > 0) {
        await new Promise((r) => setTimeout(r, backoffMs));
      }
    }
  } finally {
    polling = false;
  }
}

function ensureRunning() {
  pushTabs();
  pollLoop();
}

chrome.tabs.onCreated.addListener(schedulePush);
chrome.tabs.onRemoved.addListener(schedulePush);
chrome.tabs.onActivated.addListener(schedulePush);
chrome.tabs.onUpdated.addListener((_tabId, changeInfo) => {
  if (changeInfo.url || changeInfo.title || changeInfo.status === "complete") {
    schedulePush();
  }
});

chrome.alarms.create("horizon-keepalive", { periodInMinutes: 0.5 });
chrome.alarms.onAlarm.addListener((alarm) => {
  if (alarm.name === "horizon-keepalive") {
    ensureRunning();
  }
});

chrome.runtime.onInstalled.addListener(ensureRunning);
chrome.runtime.onStartup.addListener(ensureRunning);
ensureRunning();
