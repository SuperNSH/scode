import { createServer } from "node:http";
import { existsSync, readFileSync, statSync, mkdtempSync, writeFileSync } from "node:fs";
import { join, normalize, extname, resolve } from "node:path";
import { tmpdir } from "node:os";
import { spawn } from "node:child_process";

const [siteArg, chrome, outArg] = process.argv.slice(2);
const site = resolve(siteArg);
const types = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".wasm": "application/wasm", ".json": "application/json", ".css": "text/css" };

function serve(root) {
  const server = createServer((req, res) => {
    let path = normalize(decodeURIComponent(new URL(req.url, "http://x").pathname)).replace(/^(\.\.[/\\])+/, "");
    let file = join(root, path);
    if (existsSync(file) && statSync(file).isDirectory()) file = join(file, "index.html");
    if (!existsSync(file)) {
      res.writeHead(404);
      res.end();
      return;
    }
    res.writeHead(200, { "content-type": types[extname(file)] ?? "application/octet-stream" });
    res.end(readFileSync(file));
  });
  return new Promise((ok) => server.listen(0, "127.0.0.1", () => ok(server)));
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function main() {
  const server = await serve(site);
  const port = server.address().port;
  const profile = mkdtempSync(join(tmpdir(), "nsh-gpu-probe-"));
  const flags = ["--headless", "--no-sandbox", "--disable-dev-shm-usage", "--enable-unsafe-webgpu", "--enable-features=Vulkan", "--window-size=800,600", "--remote-debugging-port=0", "--user-data-dir=" + profile, "about:blank"];
  if (process.env.CHROME_FLAGS) flags.unshift(...process.env.CHROME_FLAGS.split(/\s+/).filter(Boolean));
  const proc = spawn(chrome, flags, { stdio: ["ignore", "ignore", "pipe"] });
  let stderr = "";
  proc.stderr.on("data", (d) => { stderr += d; });
  const result = { chrome, site, navigator_gpu: false, console: [], errors: [], checks: {} };
  try {
    const portFile = join(profile, "DevToolsActivePort");
    for (let i = 0; i < 200 && !existsSync(portFile); i++) await sleep(50);
    if (!existsSync(portFile)) throw new Error("Chrome did not start: " + stderr.slice(-2000));
    const debugPort = readFileSync(portFile, "utf8").split("\n")[0];
    const targets = await (await fetch("http://127.0.0.1:" + debugPort + "/json/list")).json();
    const ws = new WebSocket(targets.find((t) => t.type === "page").webSocketDebuggerUrl);
    await new Promise((ok, fail) => { ws.onopen = ok; ws.onerror = fail; });
    let next = 0;
    const waiting = new Map();
    ws.onmessage = (m) => {
      const d = JSON.parse(m.data);
      if (d.id && waiting.has(d.id)) { waiting.get(d.id)(d); waiting.delete(d.id); }
      else if (d.method === "Runtime.consoleAPICalled") result.console.push(d.params.args.map((a) => a.value ?? a.description).join(" "));
      else if (d.method === "Runtime.exceptionThrown") result.errors.push(d.params.exceptionDetails.exception?.description ?? d.params.exceptionDetails.text);
    };
    const send = (method, params = {}) => new Promise((ok) => {
      const id = ++next;
      waiting.set(id, ok);
      ws.send(JSON.stringify({ id, method, params }));
    });
    const evaluate = async (expression) => {
      const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
      if (r.result.exceptionDetails) throw new Error(r.result.exceptionDetails.exception?.description ?? "evaluate failed");
      return r.result.result.value;
    };
    const until = async (expression, what, timeout = 20000) => {
      const end = Date.now() + timeout;
      for (;;) {
        const value = await evaluate(expression);
        if (value) return value;
        if (Date.now() > end) throw new Error("timed out waiting for " + what + "; console: " + result.console.join(" | "));
        await sleep(100);
      }
    };
    await send("Runtime.enable");
    await send("Page.enable");
    await send("Page.navigate", { url: "http://127.0.0.1:" + port + "/" });
    try {
      result.navigator_gpu = await until("!!navigator.gpu", "navigator.gpu");
      result.checks.has_canvas = await until("!!document.querySelector('[data-testid=fill] > canvas.nsh-gpu')", "gpu canvas");
      result.checks.drawn_red = await until("document.querySelector('[data-testid=drawn]')?.textContent === '#ff0000'", "drawn #ff0000");
      const box = await evaluate("(() => { const r = document.querySelector('[data-testid=fill]').getBoundingClientRect(); return { x: r.left, y: r.top, w: r.width, h: r.height }; })()");
      result.box = box;
      const pixel = async (x, y) => {
        const shot = await send("Page.captureScreenshot", { format: "png", clip: { x, y, width: 1, height: 1, scale: 1 } });
        return evaluate("(async () => { const img = new Image(); img.src = 'data:image/png;base64," + shot.result.data + "'; await img.decode(); const c = new OffscreenCanvas(1, 1).getContext('2d'); c.drawImage(img, 0, 0); return Array.from(c.getImageData(0, 0, 1, 1).data); })()");
      };
      const near = (p, rgb) => rgb.every((c, i) => Math.abs(p[i] - c) <= 8);
      const center = [box.x + box.w / 2, box.y + box.h / 2];
      let shown;
      for (let i = 0; i < 50 && !near(shown = await pixel(...center), [255, 0, 0]); i++) await sleep(100);
      result.checks.center_red = near(shown, [255, 0, 0]);
      result.checks.center_pixel = shown;
      const corner = await pixel(box.x + 1, box.y + 1);
      result.checks.corner_white = near(corner, [255, 255, 255]);
      result.checks.corner_pixel = corner;
      for (const type of ["mousePressed", "mouseReleased"]) await send("Input.dispatchMouseEvent", { type, x: center[0], y: center[1], button: "left", clickCount: 1 });
      result.checks.drawn_green = await until("document.querySelector('[data-testid=drawn]')?.textContent === '#00ff00'", "drawn #00ff00");
      let shownAfter;
      for (let i = 0; i < 50 && !near(shownAfter = await pixel(...center), [0, 255, 0]); i++) await sleep(100);
      result.checks.center_green = near(shownAfter, [0, 255, 0]);
      result.checks.center_after_pixel = shownAfter;
      ws.close();
    } catch (e) {
      result.failure = String(e);
      result.navigator_gpu = await evaluate("!!navigator.gpu").catch(() => false);
    }
  } finally {
    proc.kill();
    server.close();
    result.stderr_tail = stderr.slice(-2000);
    const text = JSON.stringify(result, null, 2);
    if (outArg) writeFileSync(outArg, text);
    console.log(text);
  }
}

main().catch((e) => { console.error(e); process.exit(1); });
