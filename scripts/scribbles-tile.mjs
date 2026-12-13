// Rebuilds www/img/scribbles.svg, the static desk shown when JavaScript is off, from the
// doodle list in www/desk.js, so both show the same doodles. Run it after changing that list:
//   node scripts/scribbles-tile.mjs
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
const root = fileURLToPath(new URL("..", import.meta.url));
const [deskPath = root + "www/desk.js", outPath = root + "www/img/scribbles.svg"] = process.argv.slice(2);
const src = readFileSync(deskPath, "utf8");
const ringSrc = src.match(/const ring = .*?;\n/s)[0];
const list = src.slice(src.indexOf("const DOODLES = ["), src.indexOf("].map((d) => ({ ...d, path:")) + "]";
const DOODLES = new Function(ringSrc + list.replace("const DOODLES =", "return"))();
let seed = 11; const rnd = () => ((seed = (seed * 16807) % 2147483647) - 1) / 2147483646;
const T = 448, GAP = 112, SC = 0.7;
let out = `<svg xmlns="http://www.w3.org/2000/svg" width="${T}" height="${T}" viewBox="0 0 ${T} ${T}" fill="none" stroke-width="3" stroke-linecap="round" stroke-linejoin="round">\n<!-- The no-JS desk: generated from the doodle list in desk.js, one tile, repeated. -->\n`;
let i = Math.floor(rnd() * DOODLES.length);
for (let y = GAP / 2; y < T; y += GAP) for (let x = GAP / 2; x < T; x += GAP) {
  const d = DOODLES[i++ % DOODLES.length];
  const cx = x + (rnd() - 0.5) * GAP * 0.4, cy = y + (rnd() - 0.5) * GAP * 0.4, rot = (rnd() - 0.5) * 28, hot = rnd() < 0.25;
  out += `<g transform="translate(${cx.toFixed(1)} ${cy.toFixed(1)}) rotate(${rot.toFixed(1)}) scale(${SC}) translate(${-d.s[0] / 2} ${-d.s[1] / 2})">`;
  for (const [p, w] of d.p) out += `<path d="${p}" stroke="${w && hot ? "rgba(242,106,58,0.45)" : "#2c2c2c"}"/>`;
  out += "</g>\n";
}
writeFileSync(outPath, out + "</svg>\n");
console.log("wrote", outPath);
