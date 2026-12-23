import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

/** 不给它，应用读写的是这台电脑上用户自己的设置、密钥和最近项目：跑测试的结果随用户选了什么模型变 */
export const freshUserData = () => `--user-data-dir=${mkdtempSync(join(tmpdir(), "nexteda-ud-"))}`;
