// Reads the files of a ZIP archive in the browser, so a download from an
// open-data portal (data.zip holding data.csv) opens as it is. Handles the
// two usual methods, stored and deflated, with the browser's own
// DecompressionStream; ZIP64 and encrypted archives are refused.

export interface ZipEntry {
  name: string;
  size: number;
  read: () => Promise<ArrayBuffer>;
}

/** The files of a ZIP archive, without folders and macOS's `__MACOSX` copies. */
export function zipEntries(bytes: ArrayBuffer): ZipEntry[] {
  const view = new DataView(bytes);
  // The end-of-central-directory record is in the last 64 KB + 22 bytes.
  let end = -1;
  for (let i = bytes.byteLength - 22; i >= Math.max(0, bytes.byteLength - 65_557); i--) {
    if (view.getUint32(i, true) === 0x06054b50) {
      end = i;
      break;
    }
  }
  if (end < 0) throw new Error("this ZIP file is damaged: its list of files is missing");
  const count = view.getUint16(end + 10, true);
  let at = view.getUint32(end + 16, true);
  if (count === 0xffff || at === 0xffffffff) throw new Error("this ZIP file is too large to open here: unzip it first");
  const decoder = new TextDecoder();
  const entries: ZipEntry[] = [];
  for (let k = 0; k < count; k++) {
    if (view.getUint32(at, true) !== 0x02014b50) throw new Error("this ZIP file is damaged");
    const flags = view.getUint16(at + 8, true);
    const method = view.getUint16(at + 10, true);
    const packed = view.getUint32(at + 20, true);
    const size = view.getUint32(at + 24, true);
    const nameLength = view.getUint16(at + 28, true);
    const skip = nameLength + view.getUint16(at + 30, true) + view.getUint16(at + 32, true);
    const local = view.getUint32(at + 42, true);
    const name = decoder.decode(new Uint8Array(bytes, at + 46, nameLength));
    at += 46 + skip;
    if (name.endsWith("/") || name.startsWith("__MACOSX/") || name.split("/").pop()!.startsWith(".")) continue;
    entries.push({
      name,
      size,
      read: async () => {
        if (flags & 1) throw new Error(`${name} is protected with a password: unzip it first`);
        const start = local + 30 + view.getUint16(local + 26, true) + view.getUint16(local + 28, true);
        const data = new Uint8Array(bytes, start, packed);
        if (method === 0) return data.slice().buffer;
        if (method !== 8) throw new Error(`${name} is compressed in a way the browser cannot unpack: unzip it first`);
        const stream = new Blob([data]).stream().pipeThrough(new DecompressionStream("deflate-raw"));
        return new Response(stream).arrayBuffer();
      },
    });
  }
  return entries;
}
