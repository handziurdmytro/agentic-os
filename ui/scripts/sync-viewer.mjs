import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const src = path.join(root, "dist", "index.html");
const dst = path.join(root, "viewer.html");

fs.copyFileSync(src, dst);
