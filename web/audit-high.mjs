// CI's dev-dependency audit: fail on any high or critical advisory, except the listed ones.
// Each allowed advisory names why it can't be fixed yet and is removed once a patched version exists.
// Production dependencies are audited separately at --audit-level=low, with no exceptions.
import { readFileSync } from "node:fs";

const ALLOW = new Map([
  // picomatch ReDoS (17 Nov 2026): reached only through vite at build time; no patched version (<= 4.0.7).
  ["GHSA-fc5q-39xc-vjpf", "picomatch, build-time only, no fix published"],
]);

const report = JSON.parse(readFileSync(process.argv[2], "utf8"));
// Fail closed: npm's error report (e.g. the registry unreachable) or an empty object is not a clean audit.
if (!report || report.error || typeof report.vulnerabilities !== "object" || typeof report.metadata !== "object") {
  console.error("npm audit gave no usable report");
  process.exit(1);
}
const bad = [];
for (const [name, v] of Object.entries(report.vulnerabilities)) {
  if (v.severity !== "high" && v.severity !== "critical") continue;
  const ids = v.via.filter((x) => typeof x === "object").map((x) => String(x.url).split("/").pop());
  if (ids.length === 0) continue; // inherited: the package it names is judged on its own entry
  const left = ids.filter((id) => !ALLOW.has(id));
  if (left.length > 0) bad.push(`${name} (${left.join(", ")})`);
}
for (const [id, why] of ALLOW) console.log(`allowed ${id}: ${why}`);
if (bad.length > 0) {
  console.error(`high or critical advisories: ${bad.join("; ")}`);
  process.exit(1);
}
console.log("no other high or critical advisories");
