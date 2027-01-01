// MessagePack subset shared with nori_pack::to_vec_named. Only records, arrays,
// byte views and scalar values cross the page/worker boundary.
const utf8 = new TextEncoder();
const text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
const maxDepth = 127;
const word = 2 ** 32;

function stringHeader(n: number) {
  return n < 32 ? 1 : n < 256 ? 2 : n < 65536 ? 3 : 5;
}

class Writer {
  bytes: Uint8Array<ArrayBuffer>;
  view: DataView<ArrayBuffer>;

  constructor(size = 1024) {
    this.bytes = new Uint8Array(size);
    this.view = new DataView(this.bytes.buffer);
  }

  at = 0;

  reserve(size: number) {
    if (this.at + size <= this.bytes.length) return;
    const next = new Uint8Array(Math.max(this.at + size, this.bytes.length * 2));
    next.set(this.bytes);
    this.bytes = next;
    this.view = new DataView(next.buffer);
  }

  // The 16- and 32-bit length tags are consecutive for all four families.
  length(n: number, tag16: number) {
    if (n <= 65535) {
      this.bytes[this.at++] = tag16;
      this.view.setUint16(this.at, n);
      this.at += 2;
    } else {
      if (n >= word) throw new RangeError("Record too large");
      this.bytes[this.at++] = tag16 + 1;
      this.view.setUint32(this.at, n);
      this.at += 4;
    }
  }

  string(s: string) {
    this.reserve(5 + 3 * s.length);
    const start = this.at;
    let pos = start + stringHeader(s.length);
    const first = pos;
    for (let i = 0; i < s.length; i++) {
      const c = s.charCodeAt(i);
      if (c >= 128) {
        pos += utf8.encodeInto(s.slice(i), this.bytes.subarray(pos)).written;
        break;
      }
      this.bytes[pos++] = c;
    }
    const n = pos - first;
    // Multibyte characters can widen the header beyond the UTF-16 estimate.
    const target = start + stringHeader(n);
    if (target !== first) this.bytes.copyWithin(target, first, pos);
    if (n < 32) this.bytes[this.at++] = 0xa0 + n;
    else if (n < 256) {
      this.bytes[this.at++] = 0xd9;
      this.bytes[this.at++] = n;
    } else this.length(n, 0xda);
    this.at += n;
  }

  number(n: number) {
    if (!Number.isSafeInteger(n)) {
      this.bytes[this.at++] = 0xcb;
      this.view.setFloat64(this.at, n);
      this.at += 8;
    } else if (n >= -32 && n <= 127) this.bytes[this.at++] = n;
    else if (n >= -128 && n <= 255) {
      this.bytes[this.at++] = n < 0 ? 0xd0 : 0xcc;
      this.bytes[this.at++] = n;
    } else if (n >= -32768 && n <= 65535) {
      this.bytes[this.at++] = n < 0 ? 0xd1 : 0xcd;
      this.view.setUint16(this.at, n);
      this.at += 2;
    } else if (n >= -2147483648 && n < word) {
      this.bytes[this.at++] = n < 0 ? 0xd2 : 0xce;
      this.view.setUint32(this.at, n);
      this.at += 4;
    } else {
      this.bytes[this.at++] = n < 0 ? 0xd3 : 0xcf;
      this.view.setUint32(this.at, Math.floor(n / word));
      this.view.setUint32(this.at + 4, n);
      this.at += 8;
    }
  }

  binary(value: ArrayBufferView) {
    const n = value.byteLength;
    if (n < 256) {
      this.bytes[this.at++] = 0xc4;
      this.bytes[this.at++] = n;
    } else this.length(n, 0xc5);
    this.bytes.set(value instanceof Uint8Array ? value : new Uint8Array(value.buffer, value.byteOffset, n), this.at);
    this.at += n;
  }

  write(value: unknown, depth: number) {
    this.reserve(9);
    if (value == null) this.bytes[this.at++] = 0xc0;
    else if (typeof value === "boolean") this.bytes[this.at++] = value ? 0xc3 : 0xc2;
    else if (typeof value === "number") this.number(value);
    else if (typeof value === "string") this.string(value);
    else if (ArrayBuffer.isView(value)) {
      this.reserve(5 + value.byteLength);
      this.binary(value);
    } else if (depth >= maxDepth) throw new RangeError("Record too deep");
    else if (Array.isArray(value)) {
      const n = value.length;
      if (n < 16) this.bytes[this.at++] = 0x90 + n;
      else this.length(n, 0xdc);
      for (let i = 0; i < n; i++) this.write(value[i], depth + 1);
    } else if (typeof value === "object") {
      const record = value as Record<string, unknown>;
      const keys = Object.keys(record);
      // Read getters once. Omitted fields can shrink the map header.
      const start = this.at;
      this.at += keys.length < 16 ? 1 : keys.length < 65536 ? 3 : 5;
      const first = this.at;
      let count = 0;
      for (const key of keys) {
        const field = record[key];
        if (field === undefined) continue;
        count++;
        this.string(key);
        this.write(field, depth + 1);
      }
      const end = this.at;
      this.at = start;
      if (count < 16) this.bytes[this.at++] = 0x80 + count;
      else this.length(count, 0xde);
      if (first !== this.at) this.bytes.copyWithin(this.at, first, end);
      this.at += end - first;
    } else throw new TypeError("Unsupported record value");
  }
}

// Reuse scratch space between calls. A getter can itself call pack.
let spare: Writer | undefined;
export function pack(value: unknown): Uint8Array<ArrayBuffer> {
  // A standalone binary packet has a known size and needs only one copy.
  if (ArrayBuffer.isView(value)) {
    const n = value.byteLength;
    const packet = new Writer(n + (n < 256 ? 2 : n < 65536 ? 3 : 5));
    packet.binary(value);
    return packet.bytes;
  }
  const writer = spare ?? new Writer();
  spare = undefined;
  writer.at = 0;
  writer.write(value, 0);
  const bytes = writer.bytes.slice(0, writer.at);
  if (writer.bytes.length <= 256 * 1024) spare = writer;
  return bytes;
}

// Cache short ASCII field names without retaining the source buffers.
const keys: string[] = Array(1024).fill("");

class Reader {
  bytes: Uint8Array;
  view: DataView;
  at = 0;

  constructor(bytes: Uint8Array) {
    this.bytes = bytes;
    this.view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  }

  take(n: number) {
    const start = this.at;
    this.at += n;
    if (this.at > this.bytes.length) throw new RangeError("Truncated record");
    return start;
  }

  size(tag: number, tag16: number) {
    if (tag === tag16 - 1) return this.bytes[this.take(1)];
    return tag === tag16 ? this.view.getUint16(this.take(2)) : this.view.getUint32(this.take(4));
  }

  string(n: number) {
    const start = this.take(n);
    if (n < 32) {
      let s = "";
      let i = start;
      for (; i + 4 <= this.at; i += 4) {
        const chunk = this.view.getUint32(i);
        if (chunk & 0x80808080) return text.decode(this.bytes.subarray(start, this.at));
        s += String.fromCharCode(chunk >>> 24, (chunk >>> 16) & 255, (chunk >>> 8) & 255, chunk & 255);
      }
      for (; i < this.at; i++) {
        const c = this.bytes[i];
        if (c >= 128) return text.decode(this.bytes.subarray(start, this.at));
        s += String.fromCharCode(c);
      }
      return s;
    }
    return text.decode(this.bytes.subarray(start, this.at));
  }

  key() {
    const tag = this.bytes[this.take(1)];
    if (tag >= 0xd9 && tag <= 0xdb) return this.string(this.size(tag, 0xda));
    if (tag < 0xa0 || tag > 0xbf) throw new TypeError("Invalid record key");
    const n = tag - 0xa0;
    if (!n) return "";
    const start = this.at;
    const slot = (n * 31 + this.bytes[start] * 17 + this.bytes[start + (n >> 1)] * 7 + this.bytes[start + n - 1]) & 1023;
    const cached = keys[slot];
    if (cached?.length === n && start + n <= this.bytes.length) {
      let i = 0;
      while (i < n && cached.charCodeAt(i) === this.bytes[start + i]) i++;
      if (i === n) {
        this.at += n;
        return cached;
      }
    }
    const key = this.string(n);
    if (key.length === n) keys[slot] = key;
    return key;
  }

  read(depth: number): unknown {
    const tag = this.bytes[this.take(1)];
    if (tag < 128) return tag;
    if (tag >= 0xe0) return tag - 256;
    if (tag >= 0xa0 && tag < 0xc0) return this.string(tag - 0xa0);
    switch (tag) {
      case 0xc0: return null;
      case 0xc2: return false;
      case 0xc3: return true;
      case 0xc4: case 0xc5: case 0xc6: {
        const start = this.take(this.size(tag, 0xc5));
        return this.bytes.subarray(start, this.at);
      }
      case 0xca: return this.view.getFloat32(this.take(4));
      case 0xcb: return this.view.getFloat64(this.take(8));
      case 0xcc: return this.bytes[this.take(1)];
      case 0xcd: return this.view.getUint16(this.take(2));
      case 0xce: return this.view.getUint32(this.take(4));
      case 0xd0: return this.view.getInt8(this.take(1));
      case 0xd1: return this.view.getInt16(this.take(2));
      case 0xd2: return this.view.getInt32(this.take(4));
      case 0xcf: case 0xd3: {
        const pos = this.take(8);
        const high = tag === 0xcf ? this.view.getUint32(pos) : this.view.getInt32(pos);
        const n = high * word + this.view.getUint32(pos + 4);
        if (!Number.isSafeInteger(n)) throw new RangeError("Unsafe record integer");
        return n;
      }
      case 0xd9: case 0xda: case 0xdb: return this.string(this.size(tag, 0xda));
    }
    if (depth >= maxDepth) throw new RangeError("Record too deep");
    if (tag >= 0x90 && tag < 0xa0 || tag === 0xdc || tag === 0xdd) {
      const n = tag < 0xa0 ? tag - 0x90 : this.size(tag, 0xdc);
      if (n > this.bytes.length - this.at) throw new RangeError("Truncated array");
      // Nested length claims can all point at the same remaining bytes.
      const items: unknown[] = [];
      for (let i = 0; i < n; i++) items[i] = this.read(depth + 1);
      return items;
    }
    if (tag >= 0x80 && tag < 0x90 || tag === 0xde || tag === 0xdf) {
      const n = tag < 0x90 ? tag - 0x80 : this.size(tag, 0xde);
      if (2 * n > this.bytes.length - this.at) throw new RangeError("Truncated map");
      const record: Record<string, unknown> = {};
      for (let i = 0; i < n; i++) {
        const key = this.key();
        if (key === "__proto__") throw new TypeError("Invalid record key");
        record[key] = this.read(depth + 1);
      }
      return record;
    }
    throw new TypeError("Unsupported record tag");
  }
}

export function unpack<T>(bytes: Uint8Array): T {
  const reader = new Reader(bytes);
  const value = reader.read(0);
  if (reader.at !== bytes.length) throw new RangeError("Trailing record bytes");
  return value as T;
}
