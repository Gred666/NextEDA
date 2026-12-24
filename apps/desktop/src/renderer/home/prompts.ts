// 首页的问题和例子。成对写：问什么，例子就示范怎么答。一次打开里不换（App 只挑一次）。
// 例子就是输入框里的占位字，要一行放得下。
import type { RecentStatus } from "../../shared/project";

export interface Prompt {
  title: string;
  example: string;
  /** 说的是已经做过的板子：没有项目的人不问 */
  returning?: true;
  /** 上次那块板的对话停在这几种状态时，先问它 */
  after?: readonly RecentStatus[];
  /** 只在晚上或只在白天问 */
  time?: "day" | "night";
}

const STUCK: readonly RecentStatus[] = ["waiting", "failed", "stopped", "working"];
const ANSWERED: readonly RecentStatus[] = ["answered"];

export const PROMPTS: readonly Prompt[] = [
  // 开新板
  { title: "想做一块什么板子？", example: "ESP32-C3 温湿度小板，USB-C 供电" },
  { title: "手上有个什么想法？", example: "鱼缸超过 30 度就蜂鸣，锂电池供电" },
  { title: "哪件事想用一块板解决？", example: "车库门加手机开关，保留原遥控器" },
  { title: "今天从哪块板开始？", time: "day", example: "24 V 转 5 V 3 A 降压，长边 40 mm 内" },
  // 带图来审
  { title: "有图要过一遍吗？", example: "查一下电源和复位，打样前别留错" },
  { title: "打样之前，先看哪里？", example: "USB 的 ESD 防护和差分线对不对" },
  { title: "这版敢直接下单吗？", returning: true, after: ANSWERED, example: "按嘉立创贴片过一遍封装和物料" },
  // 上电调试
  {
    title: "板子回来了，哪里不对？",
    returning: true,
    after: ANSWERED,
    example: "3.3 V 只有 2.1 V，LDO 发烫",
  },
  { title: "现在卡在哪一步？", returning: true, after: STUCK, example: "能下载程序，但 I2C 扫不到传感器" },
  {
    title: "今晚要调通什么？",
    time: "night",
    returning: true,
    after: STUCK,
    example: "晶振冷机时偶尔不起振",
  },
  // 改版
  { title: "下一版想改什么？", returning: true, after: ANSWERED, example: "Micro USB 换 USB-C，别的不动" },
  {
    title: "上一版留下了什么问题？",
    returning: true,
    after: ANSWERED,
    example: "补测试点，改掉压焊盘的丝印",
  },
  { title: "哪颗料要换掉？", returning: true, example: "LDO 停产了，找颗脚位兼容的" },
];

export function pickPrompt(
  context: {
    hasProject: boolean;
    hour: number;
    /** 最近那个项目离开时的状态 */
    last?: RecentStatus | undefined;
  },
  random = Math.random,
): Prompt {
  const time = context.hour >= 18 || context.hour < 5 ? "night" : "day";
  const fit = PROMPTS.filter(
    (p) => (!p.returning || context.hasProject) && (p.time === undefined || p.time === time),
  );
  const last = context.last;
  const matching = last ? fit.filter((p) => p.after?.includes(last)) : [];
  const from = matching.length > 0 ? matching : fit;
  return from[Math.floor(random() * from.length)] ?? (PROMPTS[0] as Prompt);
}
