// Builds the npm package `regrex-wasm` in target/npm/regrex-wasm: the
// engine compiled to WebAssembly, its JavaScript glue and TypeScript types
// (wasm-bindgen --target web), a README and a package.json with the
// version of the workspace. Needs what build-wasm.mjs needs.
//
//   node web/scripts/build-npm.mjs && cd target/npm/regrex-wasm && npm pack
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const target = process.env.CARGO_TARGET_DIR ?? join(root, "target");
const out = join(target, "npm", "regrex-wasm");
// 128-bit SIMD, as in build-wasm.mjs.
const rustflags = [process.env.RUSTFLAGS, "-C target-feature=+simd128"].filter(Boolean).join(" ");
const run = (cmd, args, env = {}) =>
  execFileSync(cmd, args, { cwd: root, stdio: "inherit", env: { ...process.env, ...env } });

const cargo = readFileSync(join(root, "Cargo.toml"), "utf8");
const version = /\[workspace\.package\][^[]*?\nversion\s*=\s*"([^"]+)"/.exec(cargo)?.[1];
if (!version) throw new Error("no version in [workspace.package] of Cargo.toml");

rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });
run("cargo", ["build", "--release", "-p", "regrex-wasm", "--target", "wasm32-unknown-unknown"], {
  RUSTFLAGS: rustflags,
});
run("wasm-bindgen", [
  join(target, "wasm32-unknown-unknown", "release", "regrex_wasm.wasm"),
  "--target", "web",
  "--out-dir", out,
]);
copyFileSync(join(root, "crates", "regrex-wasm", "npm", "README.md"), join(out, "README.md"));
copyFileSync(join(root, "LICENSE"), join(out, "LICENSE"));
const pkg = {
  name: "regrex-wasm",
  version,
  description: "Find the formulas behind your data: the Regrex engine compiled to WebAssembly",
  license: "MIT",
  repository: { type: "git", url: "git+https://github.com/dabupr/regrex.git", directory: "crates/regrex-wasm" },
  homepage: "https://dabupr.github.io/regrex/",
  keywords: ["symbolic-regression", "formulas", "data-quality", "spreadsheet", "wasm"],
  type: "module",
  main: "regrex_wasm.js",
  types: "regrex_wasm.d.ts",
  exports: {
    ".": { types: "./regrex_wasm.d.ts", default: "./regrex_wasm.js" },
    "./regrex_wasm_bg.wasm": "./regrex_wasm_bg.wasm",
  },
  files: ["regrex_wasm.js", "regrex_wasm.d.ts", "regrex_wasm_bg.wasm", "regrex_wasm_bg.wasm.d.ts", "README.md", "LICENSE"],
  sideEffects: false,
};
writeFileSync(join(out, "package.json"), JSON.stringify(pkg, null, 2) + "\n");
console.log(`regrex-wasm ${version} in ${out}`);
