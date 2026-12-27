// Songs AutoMix finds a beat in, for tools/dev-server.sh: drums, bass and chords with a drum intro and outro, each
// song's own noise under them so one moment is told from another. Each is an album of its own: AutoMix joins the songs
// of one album without a gap rather than mix them. `node web/check/beats.mjs FOLDER`
import { spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

const RATE = 44100;
const SECONDS = 100;
const songs = [
  { bpm: 124, root: 55 },
  { bpm: 126, root: 49 },
  { bpm: 122, root: 58.27 },
  { bpm: 125, root: 51.9 },
];
const scale = [0, 2, 3, 5, 7, 8, 10];
const folder = process.argv[2];

/** The same numbers each run, from `seed`. */
function dice(seed) {
  let s = seed * 0x9e3779b9;
  return () => {
    s = (s + 0x6d2b79f5) | 0;
    let t = Math.imul(s ^ (s >>> 15), 1 | s);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32;
  };
}

function samples({ bpm, root }, n) {
  const roll = dice(n + 1);
  const noise = () => roll() + roll() + roll() - 1.5;
  const x = new Float32Array(RATE * SECONDS);
  const add = (at, seconds, v) => {
    const from = Math.floor(at * RATE);
    const to = Math.min(x.length, from + Math.floor(seconds * RATE));
    for (let i = from; i < to; i++) x[i] += v((i - from) / RATE);
  };
  const beat = 60 / bpm;
  const beats = Math.floor(SECONDS / beat);
  for (let b = 0; b < beats; b++) {
    const at = b * beat;
    const full = b >= 32 && b < beats - 32;
    add(at, 0.22, (t) => 0.8 * Math.sin(2 * Math.PI * (50 * t + 3 * (1 - Math.exp(-t * 30)))) * Math.exp(-t * 14));
    if (b % 2) add(at, 0.16, (t) => 0.5 * noise() * Math.exp(-t * 28));
    add(at + beat / 2, 0.05, (t) => 0.3 * noise() * Math.exp(-t * 90));
    for (const half of [0, 1]) {
      const f = root * 2 ** (scale[Math.floor(roll() * 7)] / 12);
      add(at + (half * beat) / 2, beat / 2, (t) => (full ? 0.12 : 0.04) * Math.sign(Math.sin(2 * Math.PI * f * t)) * Math.exp(-t * 6));
    }
    if (full && b % 4 === 0) {
      const low = Math.floor(roll() * 5);
      for (const step of [0, 2, 4]) {
        const f = 4 * root * 2 ** (scale[(low + step) % 7] / 12);
        add(at, 4 * beat, (t) => 0.07 * Math.sin(2 * Math.PI * f * t) * Math.min(1, t * 20) * Math.exp(-t * 0.5));
      }
    }
  }
  const pcm = new Int16Array(x.length * 2);
  for (let i = 0; i < x.length; i++) {
    const v = Math.tanh(x[i] + 0.03 * noise()) * 0.8;
    pcm[2 * i] = v * 32767;
    pcm[2 * i + 1] = (v * 0.97 + 0.004 * noise()) * 32767;
  }
  return Buffer.from(pcm.buffer);
}

await Promise.all(
  songs.map((song, n) => {
    const file = path.join(folder, `Floor ${n + 1}`, `1 - Beat ${n + 1}.flac`);
    if (fs.existsSync(file)) return;
    fs.mkdirSync(path.dirname(file), { recursive: true });
    const tags = { title: `Beat ${n + 1}`, artist: "Nori Beats", album_artist: "Nori Beats", album: `Floor ${n + 1}`, track: 1 };
    const args = Object.entries(tags).flatMap(([k, v]) => ["-metadata", `${k}=${v}`]);
    const part = `${file}.part`;
    const ffmpeg = spawn("ffmpeg", ["-y", "-loglevel", "error", "-f", "s16le", "-ar", RATE, "-ac", 2, "-i", "-", ...args, "-f", "flac", part], { stdio: ["pipe", "inherit", "inherit"] });
    ffmpeg.stdin.end(samples(song, n));
    return new Promise((done, failed) => ffmpeg.on("close", (code) => (code ? failed(new Error(`ffmpeg: ${code}`)) : done(fs.renameSync(part, file)))));
  }),
);
