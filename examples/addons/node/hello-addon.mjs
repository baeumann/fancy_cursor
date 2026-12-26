// A complete Rubber Ring add-on in plain Node.js (18+, no packages).
//
//   node hello-addon.mjs [http://127.0.0.1:8765]
//
// It connects over HTTP, shows a "Greeting" setting and a "Say hello" button in the Rubber Ring panel,
// and closes when Rubber Ring closes. The first time, the panel asks you to Allow it.

const BASE = (process.argv[2] ?? process.env.RUBBER_RING_BASE_URL ?? "http://127.0.0.1:8765").replace(/\/$/, "");
const ADDON_ID = "hello-node";
const BASE_GONE_MS = 20_000;       // Rubber Ring crashed (no goodbye): close after this long

const manifest = {
  name: "Hello (Node.js)",
  description: "A tiny add-on written in Node.js.",
  settings: [{ key: "greeting", label: "Greeting", type: "text", default: "Hello from Node!", max_length: 60 }],
  actions: [{ id: "hello", label: "Say hello", description: "Shows the greeting as a notification card." }],
};

let token = "";
let config = {};
let lastContact = 0;               // 0 = never talked to Rubber Ring yet (then we simply keep waiting for it)
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function call(method, path, body, waitSeconds = 5) {
  const response = await fetch(BASE + path, {
    method,
    headers: { "Content-Type": "application/json", "X-Rubber-Ring-Addon-Token": token },
    body: body === undefined ? undefined : JSON.stringify(body),
    signal: AbortSignal.timeout((waitSeconds + 5) * 1000),
  });
  const text = await response.text();
  lastContact = Date.now();
  return { status: response.status, body: text ? JSON.parse(text) : {} };
}

async function connect() {
  const { status, body } = await call("POST", "/v1/addons/connect", { addon_id: ADDON_ID, manifest });
  if (status === 403 && body.denied) { console.log(body.error); process.exit(0); }   // the user said no
  if (status !== 200) return false;
  token = body.token;
  config = body.config;
  console.log(body.approval === "pending" ? "Connected. Open the Rubber Ring panel and press Allow." : "Connected.");
  return true;
}

async function answer(message) {
  let ok = true, output = "";
  try {
    if (message.action === "hello") {
      const greeting = String(config.greeting ?? "Hello!");
      await call("POST", "/v1/toast", { title: greeting, label: "HELLO", sound: "chime" });
      output = `Said: ${greeting}`;
    } else {
      ok = false; output = `Unknown action ${message.action}`;
    }
  } catch (error) { ok = false; output = String(error); }
  await call("POST", `/v1/addons/${ADDON_ID}/results`, { request_id: message.request_id, ok, output });
}

function handle(message) {
  switch (message.type) {
    case "config": case "approved": config = message.config ?? config; break;     // new settings
    case "action": answer(message); break;                                        // a button was pressed
    case "shutdown": console.log("Rubber Ring was closed."); process.exit(0);     // close together with Rubber Ring
    case "disconnect": case "denied": console.log("Left the panel."); process.exit(0);
  }
}

while (true) {
  try {
    if (!token && !(await connect())) throw new Error("not connected");
    const { status, body } = await call("GET", `/v1/addons/${ADDON_ID}/poll?wait=10`, undefined, 10);
    if (status === 200) body.messages.forEach(handle);
    else if (status === 403 || status === 410) token = "";                        // session gone: connect again
  } catch {
    if (lastContact && Date.now() - lastContact > BASE_GONE_MS) { console.log("Rubber Ring is gone."); process.exit(0); }
    await sleep(2500);                                                            // not running (yet): keep trying
  }
}
