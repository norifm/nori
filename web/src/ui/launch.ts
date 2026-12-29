export const rad = Math.PI / 180;
export const clamp = (x: number) => Math.min(1, Math.max(0, x));
export const ease = (x: number) => clamp(x) ** 2 * (3 - 2 * clamp(x));

export function sector(a: number, b: number, x = 0, y = 0) {
  const point = (r: number, d: number) => `${x + r * Math.cos(d * rad)} ${y + r * Math.sin(d * rad)}`;
  return `M${point(51, a)}A51 51 0 0 1 ${point(51, b)}L${point(20, b)}A20 20 0 0 0 ${point(20, a)}Z`;
}

// The cutout on nori.fm turns at 33⅓ rpm in view and crosses the hidden arc in 260 ms.
// Close each gap from behind as the mark expands, without rewinding to a fixed angle.
export function vinyl(ms: number, spin = 0, close = 0) {
  const p = ms % 1335;
  const angle = p < 620 ? p / 5 : p < 880 ? 124 + (p - 620) * 145 / 260 : 269 + (p - 880) / 5;
  const phase = (angle - spin + 360) % 360;
  let from = -16;
  let path = "";
  for (const shift of [phase - 360, phase]) {
    for (const [a, b] of [[32, 41], [49, 75]]) {
      const lo = shift + a + (b - a) * close;
      const hi = shift + b;
      if (hi <= from || lo >= 156 || hi <= lo) continue;
      if (lo > from) path += sector(from, lo);
      from = hi;
    }
  }
  return path + (from < 156 ? sector(from, 156) : "");
}

// Match the angle and velocity of the expanding pieces halfway through. Before
// then both size and angle increase from rest, with no backwards windup.
function approach(t: number, offset: number, span: number) {
  const mid = 0.345 / 0.845;
  const value = offset + span * ease(mid);
  const slope = span * 6 * mid * (1 - mid) / 0.845;
  return t < 0.5 ? value * (2 * t) ** (0.5 * slope / value) : offset + span * ease((t - 0.155) / 0.845);
}

/** Angles in degrees, scale relative to the 51-unit radius of the wordmark. */
export function expansion(t: number, radius: number, reach: number) {
  const spin = approach(t, -9, 92) + 3 * clamp((t - 0.81) / 0.19) ** 2;
  const zoom = Math.exp(approach(t, Math.log(0.915), Math.log((reach + 40) / (radius * 0.915))));
  return { spin, zoom };
}
