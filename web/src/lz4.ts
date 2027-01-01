// LZ4 frames, as Arrow IPC (Feather 2) files compress their buffers by
// default when written by pandas or pyarrow. Only decoding is needed.
// Format: https://github.com/lz4/lz4/blob/dev/doc/lz4_Frame_format.md

const MAGIC = 0x184d2204;

/** The bytes an LZ4 frame holds. Blocks may refer back to earlier ones, so they go into one buffer. */
export function decodeLz4Frame(input: Uint8Array): Uint8Array {
  const view = new DataView(input.buffer, input.byteOffset, input.byteLength);
  if (input.length < 7 || view.getUint32(0, true) !== MAGIC) throw new Error("not an LZ4 frame");
  const flags = input[4];
  const blockChecksum = (flags & 0x10) !== 0;
  const contentSize = (flags & 0x08) !== 0;
  const maxBlock = 1 << (8 + 2 * ((input[5] >> 4) & 7));
  let i = 6;
  let size = maxBlock;
  if (contentSize) {
    size = Math.max(1, Number(view.getBigUint64(i, true)));
    i += 8;
  }
  if (flags & 0x01) i += 4; // dictionary id
  i += 1; // header checksum
  let out = new Uint8Array(size);
  let o = 0;
  const room = (n: number) => {
    if (o + n <= out.length) return;
    const bigger = new Uint8Array(Math.max(out.length * 2, o + n));
    bigger.set(out.subarray(0, o));
    out = bigger;
  };
  for (;;) {
    const word = view.getUint32(i, true);
    i += 4;
    if (word === 0) break;
    const length = word & 0x7fffffff;
    const block = input.subarray(i, i + length);
    i += length + (blockChecksum ? 4 : 0);
    if (word & 0x80000000) {
      room(length);
      out.set(block, o);
      o += length;
      continue;
    }
    room(maxBlock);
    o = decodeBlock(block, out, o);
  }
  return out.subarray(0, o);
}

/** Decodes one LZ4 block into `out` from `o`; returns where the output ends. */
function decodeBlock(input: Uint8Array, out: Uint8Array, o: number): number {
  let i = 0;
  while (i < input.length) {
    const token = input[i++];
    let literals = token >> 4;
    if (literals === 15) {
      let b;
      do literals += b = input[i++];
      while (b === 255);
    }
    out.set(input.subarray(i, i + literals), o);
    i += literals;
    o += literals;
    if (i >= input.length) break;
    const offset = input[i] | (input[i + 1] << 8);
    i += 2;
    let match = token & 15;
    if (match === 15) {
      let b;
      do match += b = input[i++];
      while (b === 255);
    }
    match += 4;
    // Byte by byte: a match may overlap the bytes it writes.
    for (let from = o - offset, end = o + match; o < end; ) out[o++] = out[from++];
  }
  return o;
}
