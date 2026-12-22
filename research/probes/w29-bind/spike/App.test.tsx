
import { expect, open, test } from "nsh/test";
import { Scode } from "scode-native";

const ROOT = "/home/thragg/cache/w29-bind/fixture";
const MAIN = ROOT + "/src/main.rs";
const LIB = ROOT + "/src/lib.rs";
const BIG = ROOT + "/perf/big.rs";

function now() {
  return performance.now();
}

function quantiles(xs: number[]) {
  const a = [...xs].sort((x, y) => x - y);
  const at = (p: number) => a[Math.min(a.length - 1, Math.floor(p * a.length))];
  return { n: a.length, min: a[0], p50: at(0.5), p95: at(0.95), max: a[a.length - 1] };
}

test("bridge overhead", async () => {
  await open("./App.tsx");
  const sync = [];
  for (let i = 0; i < 1000; i++) {
    const t0 = now();
    Scode.ping();
    sync.push(now() - t0);
  }
  const asy = [];
  for (let i = 0; i < 200; i++) {
    const t0 = now();
    await Scode.pingAsync();
    asy.push(now() - t0);
  }
  console.log("W29TIMING pingSync " + JSON.stringify(quantiles(sync)));
  console.log("W29TIMING pingAsync " + JSON.stringify(quantiles(asy)));
  expect(Scode.ping()).toBe(42);
});

test("d1 smoke over bridge", async () => {
  await open("./App.tsx");
  const project = await Scode.openProject(ROOT, "untrusted");
  let sawIndex = false;
  const deadline = now() + 20000;
  while (now() < deadline && !sawIndex) {
    const evs = Scode.pollEvents(50);
    sawIndex = evs.some((e) => e.kind === "indexReady" && e.complete);
  }
  console.log("W29TIMING indexReadySeen " + sawIndex);
  const hits = await Scode.quickOpen(project, "lib", 10);
  console.log("W29TIMING quickOpen " + JSON.stringify(hits.map((h) => h.path)));
  expect(hits.some((h) => h.path === LIB)).toBe(true);

  const doc = Scode.openDocument(project, MAIN);
  const infos = await Scode.documents(project);
  const info = infos.find((d) => d.handle === doc);
  expect(info).toBeTruthy();

  const tHl0 = now();
  const hl = Scode.highlight(doc, { start: 0, end: info!.lenBytes }, 100);
  const hlMs = now() - tHl0;
  console.log("W29TIMING highlightSmall ms=" + hlMs + " tokens=" + hl.tokens.length + " complete=" + hl.complete);

  const folds = Scode.folds(doc);
  const bracket = Scode.bracketAt(doc, 12);
  console.log("W29TIMING folds " + folds.length + " bracket " + JSON.stringify(bracket));

  const edits = Scode.applyEdits(doc, [{ startUtf16: 0, endUtf16: 0, newText: "// edited\n" }], "programmatic");
  expect(edits.length).toBeGreaterThan(0);

  const found = Scode.findInDocument(doc, { pattern: "helper", isRegex: false, case: "smart", wholeWord: false });
  console.log("W29TIMING find " + JSON.stringify(found));
  expect(found.length).toBeGreaterThan(0);

  const replaced = Scode.replaceInDocument(
    doc,
    { pattern: "helper", isRegex: false, case: "smart", wholeWord: false },
    "renamedHelper",
    { kind: "all" },
  );
  expect(replaced.length).toBeGreaterThan(0);

  const saved = await Scode.saveDocument(doc);
  console.log("W29TIMING save " + JSON.stringify(saved));
  expect(saved.bytesWritten).toBeGreaterThan(0);

  const evs = Scode.pollEvents(0);
  console.log("W29TIMING pollKinds " + JSON.stringify(evs.map((e) => e.kind)));

  const closed = await Scode.closeProject(project, "discard");
  console.log("W29TIMING close " + JSON.stringify(closed));
  expect(closed.closed).toBe(true);
}, 60000);

test("big doc sync calls", async () => {
  await open("./App.tsx");
  const project = await Scode.openProject(ROOT, "untrusted");
  const deadline = now() + 20000;
  let saw = false;
  while (now() < deadline && !saw) {
    saw = Scode.pollEvents(50).some((e) => e.kind === "indexReady" && e.complete);
  }
  const doc = Scode.openDocument(project, BIG);
  const infos = await Scode.documents(project);
  const info = infos.find((d) => d.handle === doc);
  console.log("W29TIMING bigInfo lenUtf16=" + info!.lenUtf16 + " lenBytes=" + info!.lenBytes);

  const endSamples = [];
  for (let i = 0; i < 31; i++) {
    const t0 = now();
    Scode.applyEdits(doc, [{ startUtf16: info!.lenUtf16, endUtf16: info!.lenUtf16, newText: "" }], "programmatic");
    endSamples.push(now() - t0);
  }
  console.log("W29TIMING applyEditsEndNoop " + JSON.stringify(quantiles(endSamples)));

  const realSamples = [];
  for (let i = 0; i < 31; i++) {
    const t0 = now();
    Scode.applyEdits(doc, [{ startUtf16: info!.lenUtf16, endUtf16: info!.lenUtf16, newText: "x" }], "programmatic");
    realSamples.push(now() - t0);
  }
  console.log("W29TIMING applyEditsEndInsert1 " + JSON.stringify(quantiles(realSamples)));

  const hlSamples = [];
  let tokCount = -1;
  for (let i = 0; i < 11; i++) {
    const t0 = now();
    const b = Scode.highlight(doc, { start: 0, end: info!.lenBytes }, 1000);
    tokCount = b.tokens.length;
    hlSamples.push(now() - t0);
  }
  console.log("W29TIMING highlightBig tokens=" + tokCount + " " + JSON.stringify(quantiles(hlSamples)));

  const findSamples = [];
  for (let i = 0; i < 11; i++) {
    const t0 = now();
    Scode.findInDocument(doc, { pattern: "helper", isRegex: false, case: "smart", wholeWord: false });
    findSamples.push(now() - t0);
  }
  console.log("W29TIMING findBig " + JSON.stringify(quantiles(findSamples)));

  await Scode.closeProject(project, "discard");
}, 120000);
