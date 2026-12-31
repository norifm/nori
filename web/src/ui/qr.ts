import { unpack } from "../records";
import { ask } from "../rpc";

export type Qr = { size: number; path: string };

/** The QR code of `text`: its modules a side, and one square per dark module as one path. Null: too long for one. */
export async function qrCode(text: string): Promise<Qr | null> {
  const code = unpack<{ size: number; dark: string } | null>(await ask("qr", text));
  if (!code) return null;
  const { size, dark } = code;
  let path = "";
  for (let i = 0; i < dark.length; i++) if (dark[i] === "1") path += `M${i % size} ${Math.floor(i / size)}h1v1h-1z`;
  return { size, path };
}
