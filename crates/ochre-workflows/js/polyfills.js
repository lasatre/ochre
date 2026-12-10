(() => {
  if (typeof TextEncoder === "undefined") {
    globalThis.TextEncoder = class TextEncoder {
      get encoding() { return "utf-8"; }
      encode(s = "") {
        s = String(s);
        const out = [];
        for (let i = 0; i < s.length; i++) {
          let c = s.codePointAt(i);
          if (c > 0xffff) i++;
          if (c >= 0xd800 && c <= 0xdfff) c = 0xfffd;
          if (c < 0x80) out.push(c);
          else if (c < 0x800) out.push(0xc0 | (c >> 6), 0x80 | (c & 63));
          else if (c < 0x10000) out.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
          else out.push(0xf0 | (c >> 18), 0x80 | ((c >> 12) & 63), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
        }
        return Uint8Array.from(out);
      }
    };
  }
  if (typeof TextDecoder === "undefined") {
    globalThis.TextDecoder = class TextDecoder {
      constructor(label = "utf-8") { this.encoding = String(label).toLowerCase(); }
      decode(buf) {
        if (!buf) return "";
        const b = buf instanceof Uint8Array ? buf : new Uint8Array(buf.buffer || buf);
        let s = "";
        for (let i = 0; i < b.length; ) {
          const c = b[i++];
          let cp;
          if (c < 0x80) cp = c;
          else if (c < 0xe0) cp = ((c & 31) << 6) | (b[i++] & 63);
          else if (c < 0xf0) { cp = ((c & 15) << 12) | ((b[i++] & 63) << 6) | (b[i++] & 63); }
          else { cp = ((c & 7) << 18) | ((b[i++] & 63) << 12) | ((b[i++] & 63) << 6) | (b[i++] & 63); }
          s += String.fromCodePoint(cp);
        }
        return s;
      }
    };
  }
  if (typeof performance === "undefined") {
    const t0 = Date.now();
    globalThis.performance = { now: () => Date.now() - t0, timeOrigin: t0 };
  }
  if (typeof structuredClone === "undefined") {
    globalThis.structuredClone = (v) => (v === undefined ? v : JSON.parse(JSON.stringify(v)));
  }
})();
