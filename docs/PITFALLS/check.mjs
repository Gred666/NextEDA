// Every entry in this folder names the test that fails when its trap comes back, or says why there is
// none. A named test that was renamed or moved fails here.
//   node docs/PITFALLS/check.mjs
import { existsSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";

const dir = import.meta.dirname;
const root = path.join(dir, "..", "..");
// No such lines yet. Take a file off the list when its entries have them.
const notDone = ["desktop.md", "eda.md", "instruments.md", "testcases.md"];
const problems = [];

/** A `##` or `###` section, or each of its bullets when it begins with one. */
function entries(text) {
  return text.split(/^(?=###? )/m).slice(1).flatMap((section) => {
    const [title, ...rest] = section.split("\n");
    const body = rest.join("\n").trim();
    if (!body.startsWith("- ")) return [{ title, body }];
    return body.split(/^(?=- )/m).map((bullet) => ({ title: `${title}: ${bullet.slice(0, 30)}`, body: bullet }));
  });
}

for (const file of readdirSync(dir).filter((f) => f.endsWith(".md") && !notDone.includes(f))) {
  for (const { title, body } of entries(readFileSync(path.join(dir, file), "utf8").replaceAll("\r\n", "\n"))) {
    const fail = (why) => problems.push(`${file}, ${title.replace(/^#+ /, "")}: ${why}`);
    const lines = body.split("\n").filter((l) => /^\s*(守它的测试|没有测试守)：\S/.test(l));
    if (lines.length === 0) fail("no 守它的测试 or 没有测试守 line");
    for (const line of lines.filter((l) => l.trim().startsWith("守"))) {
      const refs = [...line.matchAll(/`([^`]+)` 的 `([^`]+)`/g)];
      if (refs.length === 0) fail("the line names no test as `path` 的 `name`");
      for (const [, test, name] of refs) {
        const at = path.join(root, test);
        if (!existsSync(at)) fail(`${test} does not exist`);
        else if (!readFileSync(at, "utf8").includes(name)) fail(`${test} has no ${name}`);
      }
    }
  }
}

if (problems.length > 0) {
  console.error(problems.join("\n"));
  process.exit(1);
}
