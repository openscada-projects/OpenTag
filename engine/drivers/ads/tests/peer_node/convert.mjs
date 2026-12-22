// The IEC 61131-3 date and time types as the ads-client library (jisotalo/ads-client 2.2.0, MIT, a Node.js ADS client
// that people run against real TwinCAT systems) converts them. Used by tests/dates.rs as an independent process: it
// knows nothing of opentag.
//
//   node convert.mjs <node_modules directory>    (a JSON list of jobs on stdin, a JSON list of answers on stdout)
//
// a job is {"op": "decode", "type": "DT", "hex": "..."}  -> {"date": "<ISO 8601 UTC>"} or {"number": "<decimal>"}
//        or {"op": "encode", "type": "DT", "iso": "2026-11-16T10:15:00.000Z"} -> {"hex": "..."}
// "type" is an IEC type name; the library's own table decides the width and what the bytes mean.
import { createRequire } from "node:module";
import path from "node:path";

const dir = process.argv[2];
const require = createRequire(path.join(dir, "x.js"));
const commons = require("ads-client/dist/ads-commons.js");
const T = commons.BASE_DATA_TYPES;

const input = JSON.parse(
  await new Promise((res) => {
    let s = "";
    process.stdin.on("data", (d) => (s += d));
    process.stdin.on("end", () => res(s));
  }),
);

const out = input.map((job) => {
  const t = T.find(job.type);
  if (!t) return { error: `unknown type ${job.type}` };
  if (job.op === "decode") {
    const v = t.fromBuffer(Buffer.from(job.hex, "hex"), true);
    if (v instanceof Date) return { date: v.toISOString(), size: t.size };
    return { number: v.toString(), size: t.size };
  }
  if (job.op === "encode") {
    const buf = Buffer.alloc(t.size);
    t.toBuffer(new Date(job.iso), buf);
    return { hex: buf.toString("hex"), size: t.size };
  }
  return { error: "unknown op" };
});
process.stdout.write(JSON.stringify(out));
