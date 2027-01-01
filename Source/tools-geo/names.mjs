// The names of the countries in the languages of the wallet, from the ICU of Node.
import { readFileSync } from "node:fs";
const codes = readFileSync(process.argv[2], "utf8").trim().split(/\s+/);
const names = ["en", "ru", "de", "es", "fr", "ja", "ko", "tr", "zh"].map(l => new Intl.DisplayNames([l], { type: "region", style: "long", fallback: "none" }));
for (const code of codes) console.log([code, ...names.map(n => n.of(code) ?? "")].join("|"));
