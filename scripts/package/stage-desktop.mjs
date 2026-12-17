import { cpSync } from "node:fs";
import { basename, join } from "node:path";
import { fileURLToPath } from "node:url";

// go:embed 需要前端产物位于 Go 包内，两端都在本次构建目录中生成它。
const source = fileURLToPath(new URL("../../apps/desktop/", import.meta.url));
const destination = process.argv[2];
cpSync(join(source, "backend"), destination, { recursive: true });
cpSync(join(source, "assets"), join(destination, "assets"), { recursive: true });
const generated = new Set(["node_modules", "dist"].map(name => join(source, "frontend", name)));
cpSync(join(source, "frontend"), join(destination, "frontend"), {
  recursive: true,
  filter: path => !generated.has(path) && basename(path) !== ".DS_Store",
});
