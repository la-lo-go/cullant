// Reads and changes the cache of one project: packed entries and loose files.
// The format is in src-tauri/src/thumbs/segments.rs. Change it only when the app is closed.
import { appendFile, mkdir, open, readFile, unlink, writeFile } from "node:fs/promises";
import { dirname, isAbsolute, join, relative, resolve } from "node:path";

function loosePath(cache, key) {
  const target = resolve(cache, key), rel = relative(cache, target);
  if (!rel || rel.startsWith("..") || isAbsolute(rel)) throw new Error("Cache path leaves the project");
  return target;
}

const missing = error => { if (error.code !== "ENOENT") throw error; return null; };

async function packed(cache, key) {
  const log = await readFile(join(cache, "pack", "index.log"), "utf8").catch(missing);
  let entry = null;
  for (const line of log?.split("\n").slice(0, -1) ?? []) {
    const fields = line.split(" ");
    if (fields.at(-1) === key) entry = fields[0] === "+" ? fields : null;
  }
  return entry && { segment: entry[1], offset: Number(entry[2]), length: Number(entry[3]) };
}

export async function readCached(cache, key) {
  const entry = await packed(cache, key);
  if (!entry) return readFile(loosePath(cache, key)).catch(missing);
  const file = await open(join(cache, "pack", entry.segment)).catch(missing);
  if (!file) return null;
  try {
    const bytes = Buffer.alloc(entry.length);
    const { bytesRead } = await file.read(bytes, 0, entry.length, entry.offset);
    return bytesRead === entry.length ? bytes : null;
  } finally { await file.close(); }
}

export async function removeCached(cache, key) {
  if (await packed(cache, key)) await appendFile(join(cache, "pack", "index.log"), `\n- ${key}\n`);
  await unlink(loosePath(cache, key)).catch(missing);
}

// Replaces the entry with a loose file. A script can then damage or delete it.
export async function writeLoose(cache, key, bytes) {
  await removeCached(cache, key);
  await mkdir(dirname(loosePath(cache, key)), { recursive: true });
  await writeFile(loosePath(cache, key), bytes);
}
