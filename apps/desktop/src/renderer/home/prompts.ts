// 首页的问题和例子。成对写：问什么，例子就示范怎么答。一次打开里不换（App 只挑一次）。
export interface Prompt {
  title: string;
  example: string;
  /** 只在手上已经有项目时问（接着做的话） */
  returning?: true;
  /** 只在晚上或只在白天问 */
  time?: "day" | "night";
}

export const PROMPTS: readonly Prompt[] = [
  // 开新板
  {
    title: "想做一块什么板子？",
    example: "用 ESP32-C3 和 SHT40 做一块 USB-C 供电的温湿度小板，双层，在嘉立创贴片",
  },
  {
    title: "手上有个什么想法？",
    example: "给鱼缸做个水温提醒器，超过 30 度蜂鸣，一节锂电池用一个月以上",
  },
  {
    title: "哪件事想用一块板解决？",
    example: "车库门想用手机开，原来的遥控器保留，装在现有的接线盒里",
  },
  {
    title: "今天从哪块板开始？",
    time: "day",
    example: "24 V 进、5 V 3 A 出的降压模块，长边不超过 40 mm，要过流保护",
  },
  // 审图
  {
    title: "有图要过一遍吗？",
    example: "帮我查这张原理图的电源和复位部分，打样之前不想留低级错误",
  },
  {
    title: "打样之前，先看哪里？",
    example: "检查 USB 接口的 ESD 防护和差分线，说清哪些是算过的、哪些只是看起来对",
  },
  {
    title: "这版敢直接下单吗？",
    example: "按嘉立创贴片的要求过一遍封装和物料，缺货的给替代料",
  },
  // 上电调试
  {
    title: "板子回来了，哪里不对？",
    example: "上电后 3.3 V 只有 2.1 V，LDO 发烫。帮我排一下先量哪几个点",
  },
  {
    title: "现在卡在哪一步？",
    returning: true,
    example: "能下载程序，但 I2C 扫不到传感器。上拉是 10k，走线大概 15 cm",
  },
  {
    title: "今晚要调通什么？",
    time: "night",
    returning: true,
    example: "晶振偶尔不起振，冷机更明显。帮我看看负载电容怎么改",
  },
  // 改版
  {
    title: "下一版想改什么？",
    returning: true,
    example: "把供电从 Micro USB 换成 USB-C，其他器件和板框不动",
  },
  {
    title: "上一版留下了什么问题？",
    returning: true,
    example: "测试点不够、丝印压焊盘、天线旁边铺了铜，改掉之后出新的生产文件",
  },
  {
    title: "哪颗料要换掉？",
    returning: true,
    example: "原来的 LDO 停产了，找一颗脚位兼容的，重新核一遍压差和温升",
  },
];

export function pickPrompt(context: { hasProject: boolean; hour: number }, random = Math.random): Prompt {
  const time = context.hour >= 18 || context.hour < 5 ? "night" : "day";
  const fit = PROMPTS.filter(
    (p) => (!p.returning || context.hasProject) && (p.time === undefined || p.time === time),
  );
  return fit[Math.floor(random() * fit.length)] ?? (PROMPTS[0] as Prompt);
}
