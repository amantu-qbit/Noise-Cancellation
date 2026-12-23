// Makes the banner of the README and the picture for link previews: node banner.mjs
//
// It is the living picture of the app for a place without scripts. Noise comes in from the left and ends at the
// threshold, a voice goes on behind it. Everything is drawn once and moves; after WIDTH it begins again without a seam.

import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { layRows } from "../../apps/desktop/ui/engraving.js";

const { chromium } = createRequire(import.meta.url)("playwright");
const here = (name) => new URL(name, import.meta.url);

const LIGHT = { paper: "#e4ebe8", ink: "#12333b", noise: "#b3195f", still: "#6f8d92" };
const DARK = { paper: "#0e1d22", ink: "#e9eadb", noise: "#d4709c", still: "#49676e" };

const WIDTH = 1200;
const HEIGHT = 480;
const HORIZON = 230; // on which the lettering stands
const THRESHOLD = 370; // below its Q
const PERIOD = WIDTH / 3; // after which the noise repeats; more than is seen of it at once
const SECONDS = 30; // for the way from the left edge to the right
const STEPS = 30; // a second; more would be work that nobody sees

// How "Your voice, without the noise." sounds: its loudness in 36 steps, from 0 to z, and in bands from high to low.
// The picture moves to the right, so what is said last stands on the left.
const VOICE = [
  "38eiifbabdgiheb7400038dgfb730038cdcceeddddb730000000039hmmiecdfhgeb7300005aeghhea600",
  "38fjic6000000000000000058a730048cb600369850000000000039hnmg8300034430000000000000000",
  "38fjjhda765544454000036897500037a964468bdda500000000039hmmjeb98654430000000345677400",
  "05adgimrtutsqmfa50005dkmjd8300058bflqrolllib50000000006chlorttrojd96300005aeiknole70",
  "0369cglpsuvvsoic73005cikhc60000579cglnlklmic600000000048cgkortutph9400005dlsuurnib50",
  "00036aglmjda8750000048efb730000579bgklighkic6000000000048chlmjfedb85000000036bgif940",
  "0047bfjnpmf99ced94007goqld600004666ckqpjeca6000000000036adgknmg843443000000037bb6000",
  "00033335cmsusmd500006dklha40000369gpvwqh96653000000000034555aiong9530000048dikha4000",
  "000000038gptpf6000004aghe95000047bhpvwqh956750000000000355548fpuska300007gpwxsi80000",
  "000037dkrwzzxslfa5007gprld6000059djpqnifgjjga5000000000004ahouyzwpha50007gqxywpf7000",
  "037djnrtuvvwvurmf8306dlonib500036bglonnosvvqg7000000000038hptuuusokf83006entwwvsld60",
  "038fknpqqqrrssroh8305cjnmjc500047aejmnnopqple7000000000007eloqqqonkg94004ahmpqqple60",
];
const COLUMN = 10; // from one loudness to the next
const START = 260; // where the voice is in the still picture

// The first row runs into the foot of the Q. The app counts waves in columns of sound, which are 4.6 units wide here.
const rows = layRows({ count: VOICE.length + 1, height: 256, scale: 1.6 }).map((row, _, [horizon]) => ({
  ...row,
  y: HORIZON - 2 + row.y - horizon.y,
  crests: Math.round(PERIOD / (4.6 * row.period)),
}));

/** A number between 0 and 1, by chance, but always the same one. */
function chance(a, b) {
  const value = Math.sin(a * 127.1 + b * 311.7) * 43758.5453;
  return value - Math.floor(value);
}

/** The crests `first` to `last` of the noise in a row and the troughs between them: [x, how high]. */
function chop({ y, gap, crests }, first, last) {
  const crest = (i) => {
    const n = (i + crests) % crests;
    return [((i + 0.7 * chance(n, y)) * PERIOD) / crests, gap * (0.25 + 1.15 * chance(n, y + 0.2) ** 1.6)];
  };
  const points = [crest(first)];
  for (let i = first + 1; i <= last; i++) {
    const [x, height] = points.at(-1);
    const next = crest(i);
    const share = 0.25 + (0.5 * height) / (height + next[1]); // the higher crest is the wider one
    points.push([x + share * (next[0] - x), 0], next);
  }
  return points;
}

/** The curve through such points, pointed at crests and round in troughs. `level` says how high each of them lies. */
function wave(points, level) {
  const at = points.map(([x, height]) => [x, level(height, x)]);
  const towards = (from, to) => {
    const [[x, y], [x2, y2]] = [at[from], at[to]];
    return points[from][1] ? [x + 0.3 * (x2 - x), y2 + 0.36 * (y - y2)] : [x + 0.38 * (x2 - x), y];
  };
  return at.flatMap((point, i) => (i ? [towards(i - 1, i), towards(i, i - 1), point] : [point]));
}

/** What lies between two curves. A curve is a list of points: its start, then three for every piece of it. */
function shape(upper, lower) {
  const outline = [...upper, upper.at(-1), lower.at(-1), ...lower.toReversed()];
  const points = outline.map((point) => point.map((value) => Math.round(value * 10)));
  let data = `M${points[0][0] / 10} ${points[0][1] / 10}`;
  for (let i = 1; i < points.length; i += 3) {
    const [x, y] = points[i - 1];
    const piece = points.slice(i, i + 3).flatMap((point) => [(point[0] - x) / 10, (point[1] - y) / 10]);
    if (piece.some(Boolean)) data += `c${piece.join(" ")}`;
  }
  return `<path d="${data.replaceAll(" -", "-").replace(/(?<!\d)0\./g, ".")}z"/>`;
}

/** The noise in a row, heavier at its crests. */
function noise(row) {
  const points = chop(row, -1, row.crests);
  return shape(
    wave(points, (height) => row.y - height - 0.6 * row.line),
    wave(points, (height) => row.y - 0.65 * height + 0.6 * row.line),
  );
}

/** Every word in every row: where it begins, how long it is, and half the thickness that it gives the line. */
const words = VOICE.flatMap((band, i) =>
  [...band.matchAll(/[^0]+/g)].map(({ 0: loudness, index }) => {
    const row = rows[i + 1];
    const loud = (column) => parseInt(loudness[column] ?? 0, 36) / 35;
    const half = (column) => {
      const before = Math.floor(column);
      const level = loud(before) + (column - before) * (loud(before + 1) - loud(before));
      return 0.42 * row.gap * level ** 1.1;
    };
    return { row, left: START + index * COLUMN, columns: loudness.length, half };
  }),
);

/** A word before the threshold. The noise throws it about, its upper edge more than the lower one. */
function rough({ row, left, columns, half }) {
  const wide = PERIOD / row.crests;
  const points = chop(row, Math.floor(left / wide) - 2, Math.ceil((left + columns * COLUMN) / wide) + 1);
  const thick = (x) => half((x - left) / COLUMN);
  const heavy = (x) => Math.min(1, thick(x) / (0.1 * row.gap));
  return shape(
    wave(points, (height, x) => row.y - height * (1 - 0.5 * heavy(x)) - thick(x)),
    wave(points, (height, x) => row.y - height * (1 - 0.7 * heavy(x)) + thick(x)),
  );
}

/** The same word behind it. */
function calm({ row, left, columns, half }) {
  const edge = (side) => {
    const at = (column, thickness) => [left + column * COLUMN, row.y + side * thickness];
    const points = [at(-2, 0)];
    for (let i = -2; i <= columns; i++) {
      const [a, b, c] = [half(i), half(i + 1), half(i + 2)];
      points.push(at(i + 1 / 3, (2 * a + b) / 3), at(i + 2 / 3, (a + 2 * b) / 3), at(i + 1, (a + 4 * b + c) / 6));
    }
    return points;
  };
  return shape(edge(-1), edge(1));
}

/** A row behind the threshold as long as nobody speaks. */
const still = ({ y, line }) => `<path stroke-width="${line.toFixed(1)}" d="M${THRESHOLD} ${y}H${WIDTH}"/>`;

/** Shapes, and the same ones again further to the left. */
const repeated = (id, shapes, ...shifts) => `<g id="${id}">
        ${shapes.join("\n        ")}
      </g>
      ${shifts.map((shift) => `<use href="#${id}" x="-${shift}"/>`).join("")}`;

const lettering = readFileSync(here("lettering.svg"), "utf8").match(/<path[^]*\/>/)[0];

const banner = (colours) => `\
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${WIDTH} ${HEIGHT}" fill="${colours.ink}">
  <title>Quell. Your voice, without the noise.</title>
  <style>
    .flow { animation: flow ${SECONDS}s steps(${SECONDS * STEPS}) infinite }
    @keyframes flow { to { transform: translate(${WIDTH}px) } }
    @media (prefers-reduced-motion: reduce) { .flow { animation: none } }
  </style>
  <clipPath id="before"><path d="M0 0H${THRESHOLD}V${HEIGHT}H0Z"/></clipPath>
  <clipPath id="behind"><path d="M${THRESHOLD} 0H${WIDTH}V${HEIGHT}H${THRESHOLD}Z"/></clipPath>
  <rect width="${WIDTH}" height="${HEIGHT}" rx="14" fill="${colours.paper}"/>
  <g clip-path="url(#before)">
    <g class="flow" fill="${colours.noise}">
      ${repeated("noise", rows.map(noise), PERIOD, 2 * PERIOD, 3 * PERIOD, 4 * PERIOD)}
    </g>
    <g class="flow">
      ${repeated("rough", words.map(rough), WIDTH)}
    </g>
  </g>
  <g stroke="${colours.still}">
    ${rows.slice(1).map(still).join("\n    ")}
  </g>
  <g clip-path="url(#behind)">
    <g class="flow">
      ${repeated("calm", words.map(calm), WIDTH)}
    </g>
  </g>
  <path d="M${THRESHOLD - 1} ${HORIZON}h2V${HEIGHT}h-2Z"/>
  ${lettering}
</svg>
`;

writeFileSync(here("banner-light.svg"), banner(LIGHT));
writeFileSync(here("banner-dark.svg"), banner(DARK));

const browser = await chromium.launch();
const tab = await browser.newPage({ viewport: { width: 1280, height: 640 }, reducedMotion: "reduce" });
await tab.setContent(`<body style="margin:128px 0 0;background:${LIGHT.paper}">${banner(LIGHT)}`);
writeFileSync(here("social.png"), await tab.screenshot());
await browser.close();
