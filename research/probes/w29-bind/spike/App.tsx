
import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Scode } from "scode-native";

const ROOT = "/home/thragg/cache/w29-bind/fixture";
const MAIN = ROOT + "/src/main.rs";
const LIB = ROOT + "/src/lib.rs";
const BIG = ROOT + "/perf/big.rs";

function quantiles(xs: number[]) {
  const a = [...xs].sort((x, y) => x - y);
  const at = (p: number) => a[Math.min(a.length - 1, Math.floor(p * a.length))];
  return "min=" + a[0].toFixed(4) + " p50=" + at(0.5).toFixed(4) + " p95=" + at(0.95).toFixed(4) + " n=" + a.length;
}

async function runAll(setStatus: (s: string) => void) {
  try {
  setStatus("RUNNING start");
  const lines: string[] = [];
  const sync: number[] = [];
  for (let i = 0; i < 1000; i++) {
    const t0 = performance.now();
    Scode.ping();
    sync.push(performance.now() - t0);
  }
  lines.push("W29 pingSync " + quantiles(sync));
  const asy: number[] = [];
  for (let i = 0; i < 200; i++) {
    const t0 = performance.now();
    await Scode.pingAsync();
    asy.push(performance.now() - t0);
  }
  lines.push("W29 pingAsync " + quantiles(asy));

  const project = await Scode.openProject(ROOT, "untrusted");
  let saw = false;
  const deadline = performance.now() + 20000;
  while (performance.now() < deadline && !saw) {
    saw = Scode.pollEvents(50).some((e) => e.kind === "indexReady" && e.complete);
  }
  lines.push("W29 indexReady " + saw);
  const hits = await Scode.quickOpen(project, "lib", 10);
  lines.push("W29 quickOpenHit " + hits.some((h) => h.path === LIB));

  const doc = Scode.openDocument(project, MAIN);
  const infos = await Scode.documents(project);
  const info = infos.find((d) => d.handle === doc)!;
  const tHl = performance.now();
  const hl = Scode.highlight(doc, { start: 0, end: info.lenBytes }, 100);
  lines.push("W29 highlightSmall ms=" + (performance.now() - tHl).toFixed(4) + " tokens=" + hl.tokens.length);
  lines.push("W29 foldsSmall " + Scode.folds(doc).length + " bracket " + JSON.stringify(Scode.bracketAt(doc, 12)));
  Scode.applyEdits(doc, [{ startUtf16: 0, endUtf16: 0, newText: "// edited\n" }], "programmatic");
  const found = Scode.findInDocument(doc, { pattern: "helper", isRegex: false, case: "smart", wholeWord: false });
  lines.push("W29 findSmall " + found.length);
  Scode.replaceInDocument(doc, { pattern: "helper", isRegex: false, case: "smart", wholeWord: false }, "renamedHelper", { kind: "all" });
  const saved = await Scode.saveDocument(doc);
  lines.push("W29 saveBytes " + saved.bytesWritten);
  lines.push("W29 pollKinds " + Scode.pollEvents(0).map((e) => e.kind).join(","));

  const bigDoc = Scode.openDocument(project, BIG);
  const bigInfo = (await Scode.documents(project)).find((d) => d.handle === bigDoc)!;
  const endSamples: number[] = [];
  for (let i = 0; i < 31; i++) {
    const t0 = performance.now();
    Scode.applyEdits(bigDoc, [{ startUtf16: bigInfo.lenUtf16, endUtf16: bigInfo.lenUtf16, newText: "x" }], "programmatic");
    endSamples.push(performance.now() - t0);
  }
  lines.push("W29 applyEditsBigEnd " + quantiles(endSamples));
  const hlSamples: number[] = [];
  let tok = -1;
  for (let i = 0; i < 11; i++) {
    const t0 = performance.now();
    tok = Scode.highlight(bigDoc, { start: 0, end: bigInfo.lenBytes }, 1000).tokens.length;
    hlSamples.push(performance.now() - t0);
  }
  lines.push("W29 highlightBig tokens=" + tok + " " + quantiles(hlSamples));
  const findSamples: number[] = [];
  for (let i = 0; i < 11; i++) {
    const t0 = performance.now();
    Scode.findInDocument(bigDoc, { pattern: "helper", isRegex: false, case: "smart", wholeWord: false });
    findSamples.push(performance.now() - t0);
  }
  lines.push("W29 findBig " + quantiles(findSamples));

  const closed = await Scode.closeProject(project, "discard");
  lines.push("W29 closed " + closed.closed);
  setStatus("D1OK " + lines.join(" | "));
  } catch (e) { setStatus("ERR " + String(e)); }
}

function App() {
  const status = signal("idle");
  return (
    <View>
      <Text>{"ping " + Scode.ping()}</Text>
      <View onPress={() => { void runAll((s) => status.set(s)); }}><Text>RunD1</Text></View>
      <Text>{status()}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
