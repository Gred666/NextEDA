// 后端给的错误原话多半是英文、带本机路径：界面上说出了什么事、能做什么，原话放进「技术细节」。

export interface Problem {
  /** 给人看的一句话 */
  text: string;
  /** 原话；本来就是人话时没有 */
  detail?: string;
}

/** 认得出的原因：出了什么事，接着能做什么。顺序有意义，前面的先认 */
const KNOWN: [RegExp, string][] = [
  [
    /os error 17\b|EXDEV|cross-device/i,
    "应用数据目录写不进去。如果是从别的程序里启动的 NextEDA，改从开始菜单或终端启动再试。",
  ],
  [/needs Node\b/i, "缺少运行插件要用的组件。重新安装 NextEDA。"],
  [
    /not found next to the host|ENOENT|os error [23]\b|cannot find the (file|path)/i,
    "缺少需要的文件。确认它没有被移走或删掉；是安装目录里的文件就重新安装 NextEDA。",
  ],
  [
    /EACCES|EPERM|os error (5|32)\b|permission denied|access is denied/i,
    "没有权限读写需要的文件。关掉正在占用它的程序（杀毒软件、同步盘）后再试。",
  ],
  [/ENOSPC|os error 112\b|no space left/i, "磁盘空间不够。清出空间后再试。"],
  [/timed? ?out|ETIMEDOUT/i, "等了太久没有回应。再试一次。"],
  [
    /connection closed|EPIPE|ECONNRESET|process (has )?exited|exit code \d/i,
    "负责这件事的程序中途退出了。重新启动后再试。",
  ],
];

const UNKNOWN = "出了没有料到的错。再试一次；还不行就把技术细节发给维护者。";

/** 中文写的、没带路径和成串英文的，本来就是给人看的话 */
const readable = (raw: string) =>
  /[\u4e00-\u9fff]/.test(raw) && !/[A-Za-z]:\\|\\\\|\/[\w.-]+\/|(?:\b[A-Za-z_]{2,}\b[ :,']+){3}/.test(raw);

export function explainProblem(raw: string): Problem {
  const known = KNOWN.find(([pattern]) => pattern.test(raw));
  if (known) return { text: known[1], detail: raw };
  return readable(raw) ? { text: raw } : { text: UNKNOWN, detail: raw };
}
