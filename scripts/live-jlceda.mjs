#!/usr/bin/env node
// 在装着嘉立创EDA 专业版的电脑上跑一遍真机测试，写一份能直接贴回来的结果。
//   node scripts/live-jlceda.mjs [--cli <lceda-pro 的位置>] [--blank <空白工程的文件夹>]
// 要 Rust、Node 22.13+，嘉立创设成半离线并登录。只碰自己建的工程：空白工程建在编辑器的工程目录里，抄出来就删。
import { spawnSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const exe = process.platform === "win32" ? ".exe" : "";
const option = (name) => {
  const at = process.argv.indexOf(name);
  return at < 0 ? undefined : process.argv[at + 1];
};
const work = fs.mkdtempSync(path.join(os.tmpdir(), "nexteda-live-"));

/** 编辑器的命令行：说了用哪个就用哪个，没说就找 PATH */
function findCli() {
  const said = option("--cli") ?? process.env.NEXTEDA_EDA_CLI;
  const folders = (process.env.PATH ?? "").split(path.delimiter).filter(path.isAbsolute);
  const names = ["lceda-pro", "easyeda-pro"].map((name) => name + exe);
  const found = said
    ? [path.resolve(said)]
    : folders.flatMap((dir) => names.map((name) => path.join(dir, name)));
  const cli = found.find((file) => fs.statSync(file, { throwIfNoEntry: false })?.isFile());
  if (!cli) throw new Error(`${said ?? "PATH 上"}没有 lceda-pro：用 --cli <它的完整路径> 指给我`);
  return cli;
}
const cli = findCli();
const env = {
  ...process.env,
  NEXTEDA_EDA_CLI: cli,
  // 真宿主按自己的规则找，PATH 是头一处
  PATH: path.dirname(cli) + path.delimiter + (process.env.PATH ?? ""),
  NEXTEDA_TEST_WASM: path.join(repo, "target", "debug", `nexteda-wasm${exe}`),
};
delete env.Path;

function editor(...args) {
  const end = spawnSync(cli, args, { encoding: "utf8", timeout: 120_000, maxBuffer: 64 << 20 });
  if (end.error) throw end.error;
  return end.stdout;
}
function ask(...args) {
  const said = editor(...args);
  const answer = JSON.parse(said);
  if (!answer.ok) throw new Error(`${args[0]}：${JSON.stringify(answer.error)}`);
  return answer.value;
}

/** 编辑器建一份空白工程，抄到临时目录，再把它建的删掉 */
function blankProject() {
  const name = `nexteda-live-${randomUUID()}`;
  const script = path.join(work, "create.js");
  fs.writeFileSync(
    script,
    `const name = ${JSON.stringify(name)};
if (!eda.sys_Environment.isHalfOfflineMode()) throw Error("not half-offline");
const roots = await eda.sys_FileSystem.getProjectsPaths();
const id = await eda.dmt_Project.createProject(name, name);
if (!id || !await eda.dmt_Project.openProject(id) || !await eda.dmt_Project.waitForReady(id, 8000)) throw Error("cannot create a project");
let board;
for (let n = 0; n < 3 && !board; n++) {
  const all = (await eda.dmt_Schematic.getAllSchematicsInfo())?.filter((s) => s.parentBoardName);
  if (all?.length === 1) board = all[0].parentBoardName;
  else await new Promise((go) => eda.sys_Timer.setTimeoutTimer("first-board", 1500, go));
}
if (!board || !await eda.dmt_Project.waitForReady(id, 8000)) throw Error("the project has no board");
const saved = await eda.sch_SourceDocument.waitForPersistReady({ projectId: id, timeoutMs: 6000 });
if (!saved.ok || saved.value.notApplicable) throw Error("the project was not saved");
return { roots };`,
  );
  const { sessionId } = ask("open", "--headless", "true");
  let roots;
  try {
    ({ roots } = ask("invoke", "--session", sessionId, "--code-file", script, "--timeout", "60000"));
  } finally {
    ask("session", "close", "--session", sessionId, "--destroy");
  }
  const made = roots.map((root) => path.join(root, name)).filter((dir) => fs.existsSync(dir));
  if (made.length !== 1) throw new Error(`没找到刚建的工程 ${name}，请在 ${roots.join("、")} 里看一眼`);
  const copy = path.join(work, "blank");
  fs.cpSync(made[0], copy, { recursive: true });
  fs.rmSync(made[0], { recursive: true, maxRetries: 5, retryDelay: 500 });
  return copy;
}

const results = [];
const lines = (text, count) => text.trimEnd().split(/\r?\n/).slice(-count).join("\n");

/** 跑一步并记下来；`needs` 是先要做成的那几步 */
function step(what, run) {
  process.stdout.write(`${what} … `);
  const began = Date.now();
  let said;
  try {
    said = { ok: true, note: run() ?? "" };
  } catch (error) {
    said = { ok: false, note: error.message };
  }
  const seconds = Math.round((Date.now() - began) / 1000);
  console.log(`${said.ok ? "过" : "没过"}（${seconds} 秒）`);
  results.push({ what, seconds, ...said });
  return said.ok;
}

function program(name, args, more = {}) {
  const end = spawnSync(name, args, {
    cwd: repo,
    env: { ...env, ...more },
    encoding: "utf8",
    maxBuffer: 256 << 20,
  });
  if (end.error) throw end.error;
  const said = `${end.stdout}\n${end.stderr}`;
  if (end.status !== 0) throw new Error(lines(said, 60));
  return said;
}

/** 一条 `#[ignore]` 的测试。名字写错了 cargo 也算过，所以数一数 */
function test(where, name, more) {
  const said = program("cargo", ["test", "--locked", ...where, name, "--", "--ignored", "--nocapture"], more);
  if (!/test result: ok\. 1 passed/.test(said)) throw new Error(`没有跑到这条测试\n${lines(said, 20)}`);
  const times = said.match(/^\S*jlceda_\w+: [\d.]+ s$/gm) ?? [];
  return times.map((line) => line.replace(/^nexteda_eda_jlceda__/, "")).join("；");
}

let build = "";
const plugin = ["-p", "nexteda-eda-jlceda", "--test", "live"];
const host = ["-p", "nexteda-host", "--test", "mcp_stdio"];
const project = path.join(work, "drawn");
const blank = { NEXTEDA_EDA_SEED: path.join(work, "blank") };
const drawn = { NEXTEDA_EDA_PROJECT: path.join(project, "project") };

const ready =
  step("嘉立创的命令行能用、是半离线、登录了", () => {
    build = editor("--help").trim().split(/\r?\n/)[0];
    const { mode } = ask("mode", "query");
    if (mode !== "HALF_OFFLINE") throw new Error(`现在是 ${mode}，请在嘉立创的设置里改成半离线再跑`);
    // 旧版没有这条命令，问不出来就往下跑
    if (/"logged_out"/.test(editor("auth", "status"))) throw new Error("没有登录：打开嘉立创登录账号，开着它再跑");
    return build;
  }) &&
  step("编译", () => {
    const parts = ["host", "wasm", "run", "pkg"].flatMap((name) => ["-p", `nexteda-${name}`]);
    program("cargo", ["build", "--locked", ...parts]);
    program(process.execPath, ["scripts/build-plugins.mjs"]);
  }) &&
  step("建一份空白工程", () => {
    const given = option("--blank");
    if (given) fs.cpSync(given, blank.NEXTEDA_EDA_SEED, { recursive: true });
    else blankProject();
  });
if (ready) {
  if (build.includes("4.1.123"))
    step("接口和存的基线一致", () => test(plugin, "the_reviewed_api_is_the_one_on_file"));
  step("查料", () => test(plugin, "parts_are_found_in_the_library"));
  step("每个工具在小板上走一遍", () => test(plugin, "every_tool_works_on_a_small_board", blank));
  step("一次改很多项", () => test(plugin, "many_changes_go_in_one_edit", blank));
  step("删器件、断引脚", () => test(plugin, "removing_and_disconnecting_work_on_all_wire_shapes", blank));
  step("手画的图上删器件、断引脚", () =>
    test(plugin, "pins_keep_their_nets_when_a_page_drawn_by_hand_is_cut", blank),
  );
  step("用例 5：两个 CC 脚共用的电阻原地改对", () =>
    test(plugin, "testcase_5_shared_cc_resistor_is_fixed_in_place", blank),
  );
  fs.mkdirSync(project);
  step("画出用例 1、摆件布线、故意短路要退回", () =>
    test(plugin, "testcase_1_is_drawn_and_laid_out", { ...blank, NEXTEDA_KEEP: project }),
  );
  if (fs.existsSync(drawn.NEXTEDA_EDA_PROJECT)) {
    step("画好的工程渲染、导出审图", () =>
      test(plugin, "a_finished_project_is_rendered_and_exported_for_review", drawn),
    );
    step("经真宿主改图、转正", () =>
      test(host, "live_an_edit_is_read_back_and_promoted_through_the_host", drawn),
    );
    step("经真宿主导出、审图", () => test(host, "live_an_export_feeds_the_review_through_the_host", drawn));
  }
  step("宿主走了以后，嘉立创的后台服务还在，没留下我们开的会话", () => {
    if (!ask("doctor").connected) throw new Error("后台服务没了：宿主把它一起结束了");
    const left = ask("session", "list").filter((row) => row.origin === "cli" && row.status !== "closed");
    if (left.length > 0) throw new Error(`还开着：${JSON.stringify(left)}`);
  });
}

const commit = spawnSync("git", ["rev-parse", "--short=12", "HEAD"], {
  cwd: repo,
  encoding: "utf8",
}).stdout.trim();
// 贴出来的东西里不带用户名
const plain = (text) =>
  ["\\", "/", "\\\\"].reduce((t, slash) => t.replaceAll(os.homedir().replaceAll("\\", slash), "~"), text);
const failed = results.filter((one) => !one.ok);
const report = plain(
  [
    `### 嘉立创真机测试：${results.length - failed.length} 过，${failed.length} 没过`,
    "",
    `${build}；${os.type()} ${os.release()}；代码 ${commit}。多页工程只画一页那条没跑（要一份多页的工程）。`,
    "",
    "| 做了什么 | 结果 | 用时 | |",
    "| --- | --- | --- | --- |",
    ...results.map(
      (one) =>
        `| ${one.what} | ${one.ok ? "过" : "**没过**"} | ${one.seconds} 秒 | ${one.ok ? one.note : "见下"} |`,
    ),
    ...failed.flatMap((one) => ["", `#### ${one.what}`, "", "```text", one.note, "```"]),
    "",
  ].join("\n"),
);
const file = path.join(repo, "target", "live-jlceda.md");
fs.mkdirSync(path.dirname(file), { recursive: true });
fs.writeFileSync(file, report);
fs.rmSync(work, { recursive: true, force: true, maxRetries: 5, retryDelay: 500 });
console.log(`\n${report}\n上面这些也在 ${file}，整份贴回来就行。`);
process.exitCode = failed.length > 0 ? 1 : 0;
