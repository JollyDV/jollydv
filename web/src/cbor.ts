// Strict CBOR profile, mirroring crates/jdv-proto/src/cbor.rs: definite lengths
// only, no tags, no duplicate map keys, depth <= 4, <= 256 entries per array or map, text <= 4096
// bytes, valid UTF-8, no trailing bytes. Byte strings are Uint8Array; integers beyond 2^53 are bigint.

export const MAX_DEPTH = 4;
export const MAX_ITEMS = 256;
export const MAX_TEXT = 4096;

export type Value = null | boolean | number | bigint | string | Uint8Array | Value[] | { [k: string]: Value };

export type CborCode =
  | "truncated" | "trailing" | "indefinite" | "tag" | "too_deep" | "too_many_items"
  | "text_too_long" | "bad_utf8" | "duplicate_key" | "bad_key" | "unsupported";

export class CborError extends Error {
  readonly code: CborCode;
  constructor(code: CborCode) {
    super(`cbor: ${code}`);
    this.code = code;
  }
}

const utf8 = new TextDecoder("utf-8", { fatal: true });

export function decode(bytes: Uint8Array): Value {
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let pos = 0;
  const need = (n: number) => {
    if (n > bytes.length - pos) throw new CborError("truncated");
  };
  const uint = (ai: number): number | bigint => {
    if (ai < 24) return ai;
    const w = ai === 24 ? 1 : ai === 25 ? 2 : ai === 26 ? 4 : ai === 27 ? 8 : 0;
    if (w === 0) throw new CborError(ai === 31 ? "indefinite" : "truncated");
    need(w);
    const v = w === 1 ? dv.getUint8(pos) : w === 2 ? dv.getUint16(pos) : w === 4 ? dv.getUint32(pos) : dv.getBigUint64(pos);
    pos += w;
    return typeof v === "bigint" && v <= BigInt(Number.MAX_SAFE_INTEGER) ? Number(v) : v;
  };
  const len = (ai: number): number => {
    const n = uint(ai);
    if (typeof n === "bigint") throw new CborError("truncated"); // cannot fit in the input
    return n;
  };
  const half = (h: number): number => {
    const e = (h >> 10) & 0x1f, m = h & 0x3ff, s = h & 0x8000 ? -1 : 1;
    if (e === 0) return s * m * 2 ** -24;
    return e === 31 ? (m ? NaN : s * Infinity) : s * (1 + m / 1024) * 2 ** (e - 15);
  };
  const item = (depth: number): Value => {
    need(1);
    const ib = bytes[pos++]!;
    const major = ib >> 5, ai = ib & 31;
    switch (major) {
      case 0: return uint(ai);
      case 1: {
        const n = uint(ai);
        return typeof n === "bigint" ? -1n - n : -1 - n;
      }
      case 2: case 3: {
        if (ai === 31) throw new CborError("indefinite");
        const n = len(ai);
        if (major === 3 && n > MAX_TEXT) throw new CborError("text_too_long");
        need(n);
        const b = bytes.slice(pos, pos + n);
        pos += n;
        if (major === 2) return b;
        try { return utf8.decode(b); } catch { throw new CborError("bad_utf8"); }
      }
      case 4: case 5: {
        if (ai === 31) throw new CborError("indefinite");
        const n = len(ai);
        if (depth + 1 > MAX_DEPTH) throw new CborError("too_deep");
        if (n > MAX_ITEMS) throw new CborError("too_many_items");
        if (major === 4) {
          const a: Value[] = [];
          for (let i = 0; i < n; i++) a.push(item(depth + 1));
          return a;
        }
        const o: { [k: string]: Value } = Object.create(null);
        const seen = new Set<string>();
        let badKey = false;
        for (let i = 0; i < n; i++) {
          const k = item(depth + 1);
          // Keys compare on the decoded value, so non-canonical encodings still collide.
          const id = typeof k === "string" ? `s${k}` : typeof k === "number" || typeof k === "bigint" ? `n${k}` : null;
          if (id === null) throw new CborError("bad_key");
          if (seen.has(id)) throw new CborError("duplicate_key");
          seen.add(id);
          const val = item(depth + 1);
          if (typeof k === "string") o[k] = val;
          else badKey = true; // reported after the walk so a duplicate still wins
        }
        if (badKey) throw new CborError("bad_key");
        return { ...o };
      }
      case 6: throw new CborError("tag");
      default:
        if (ai === 20) return false;
        if (ai === 21) return true;
        if (ai === 22 || ai === 23) return null;
        if (ai === 25) { need(2); pos += 2; return half(dv.getUint16(pos - 2)); }
        if (ai === 26) { need(4); pos += 4; return dv.getFloat32(pos - 4); }
        if (ai === 27) { need(8); pos += 8; return dv.getFloat64(pos - 8); }
        if (ai === 31) throw new CborError("indefinite");
        throw new CborError(ai === 24 ? "truncated" : "unsupported");
    }
  };
  const v = item(0);
  if (pos !== bytes.length) throw new CborError("trailing");
  return v;
}

export function encode(value: Value): Uint8Array {
  const out: number[] = [];
  const head = (major: number, n: number | bigint) => {
    const m = major << 5;
    if (n < 24) out.push(m | Number(n));
    else if (n < 0x100) out.push(m | 24, Number(n));
    else if (n < 0x10000) out.push(m | 25, Number(n) >> 8, Number(n) & 255);
    else if (n < 0x100000000) {
      const b = new Uint8Array(4);
      new DataView(b.buffer).setUint32(0, Number(n));
      out.push(m | 26, ...b);
    } else {
      if (n > 0xffffffffffffffffn) throw new CborError("unsupported");
      const b = new Uint8Array(8);
      new DataView(b.buffer).setBigUint64(0, BigInt(n));
      out.push(m | 27, ...b);
    }
  };
  const put = (v: Value, depth: number): void => {
    if (v === null) out.push(0xf6);
    else if (typeof v === "boolean") out.push(v ? 0xf5 : 0xf4);
    else if (typeof v === "bigint") v >= 0n ? head(0, v) : head(1, -1n - v);
    else if (typeof v === "number") {
      if (Number.isInteger(v) && Number.isSafeInteger(v)) v >= 0 ? head(0, v) : head(1, -1 - v);
      else {
        const b = new Uint8Array(9);
        const dv = new DataView(b.buffer);
        if (Math.fround(v) === v || Number.isNaN(v)) { b[0] = 0xfa; dv.setFloat32(1, v); out.push(...b.subarray(0, 5)); }
        else { b[0] = 0xfb; dv.setFloat64(1, v); out.push(...b); }
      }
    } else if (typeof v === "string") {
      const b = new TextEncoder().encode(v);
      if (b.length > MAX_TEXT) throw new CborError("text_too_long");
      head(3, b.length);
      out.push(...b);
    } else if (v instanceof Uint8Array) {
      head(2, v.length);
      for (const x of v) out.push(x);
    } else {
      if (depth + 1 > MAX_DEPTH) throw new CborError("too_deep");
      const ent = Array.isArray(v) ? v : Object.entries(v);
      if (ent.length > MAX_ITEMS) throw new CborError("too_many_items");
      head(Array.isArray(v) ? 4 : 5, ent.length);
      for (const e of ent) {
        if (Array.isArray(v)) put(e as Value, depth + 1);
        else { put((e as [string, Value])[0], depth + 1); put((e as [string, Value])[1], depth + 1); }
      }
    }
  };
  put(value, 0);
  return Uint8Array.from(out);
}
