import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { Markdown } from "./Markdown";

/** 渲染结果里真正的标签名（文字里的尖括号已被转义成 &lt;，不算） */
const realTags = (out: string) =>
  [...out.matchAll(/<\/?([a-z][a-z0-9]*)/gi)].map((m) => (m[1] ?? "").toLowerCase());
const OWN_TAGS = new Set([
  "div",
  "p",
  "strong",
  "em",
  "del",
  "code",
  "br",
  "span",
  "a",
  "pre",
  "blockquote",
  "hr",
  "ul",
  "ol",
  "li",
  "table",
  "thead",
  "tbody",
  "tr",
  "th",
  "td",
]);

const html = (text: string) => renderToStaticMarkup(createElement(Markdown, { text }));

describe("Markdown：结构", () => {
  it("段落、加粗、斜体、行内代码、删除线", () => {
    const out = html("一段 **粗** 和 *斜* 和 `code` 和 ~~删~~\n\n第二段");
    expect(out).toContain("<strong>粗</strong>");
    expect(out).toContain("<em>斜</em>");
    expect(out).toContain("<code>code</code>");
    expect(out).toContain("<del>删</del>");
    expect(out.match(/<p>/g)).toHaveLength(2);
  });

  it("标题一律是加粗的正文，不出现 h1 到 h6", () => {
    const out = html("# 一\n\n## 二\n\n### 三");
    expect(out).not.toMatch(/<h[1-6]/);
    expect(out.match(/class="[^"]*heading[^"]*"/g)).toHaveLength(3);
  });

  it("列表、有序列表、任务列表、引用、分隔线", () => {
    expect(html("- a\n- b")).toContain("<ul><li>a</li><li>b</li></ul>");
    expect(html("1. a\n2. b")).toContain("<ol>");
    expect(html("- [x] 做完\n- [ ] 没做")).toMatch(/☑ .*做完.*☐ .*没做/);
    expect(html("> 引用")).toContain("<blockquote>");
    expect(html("a\n\n---\n\nb")).toContain("<hr/>");
  });

  it("代码块原样放进 pre，里面的尖括号是文字", () => {
    const out = html("```c\nif (a < b && c > d) { <b>x</b> }\n```");
    expect(out).toContain("<pre><code>");
    expect(out).toContain("a &lt; b &amp;&amp; c &gt; d");
    expect(out).toContain("&lt;b&gt;x&lt;/b&gt;");
  });

  it("表格（GFM）放进可横向滚动的容器", () => {
    const out = html("| 项 | 值 |\n|---|---|\n| R1 | 10k |");
    expect(out).toContain("<table>");
    expect(out).toContain("<th>项</th>");
    expect(out).toContain("<td>10k</td>");
    expect(out).toMatch(/<div class="[^"]*tableWrap[^"]*"><table>/);
  });

  it("空文字不抛错；只有空白也不抛错", () => {
    expect(html("")).toContain("<div");
    expect(html("\n\n  \n")).not.toContain("<p>");
  });
});

describe("Markdown：XSS", () => {
  it("原始 HTML（块级和行内）一律当文字显示，不会变成标签", () => {
    const out = html(
      "<script>alert(1)</script>\n\n<img src=x onerror=alert(1)>\n\n文字 <b>粗</b> <a href='javascript:1' onclick='x()'>h</a> <iframe src=x></iframe>",
    );
    // 真标签的 < 不会被转义；渲染结果里出现的标签只能是我们自己生成的那几种，且没有任何 on* 属性
    expect(realTags(out).filter((tag) => !OWN_TAGS.has(tag))).toEqual([]);
    expect(out).not.toMatch(/<[^>]*\son\w+\s*=/i);
    expect(out).toContain("&lt;script&gt;alert(1)&lt;/script&gt;");
    expect(out).toContain("&lt;img src=x onerror=alert(1)&gt;");
    expect(out).toContain("&lt;iframe src=x&gt;&lt;/iframe&gt;");
  });

  it("链接只放 http(s)：javascript:、data:、file:、相对路径、vbscript 都退成纯文字", () => {
    for (const href of [
      "javascript:alert(1)",
      "JaVaScRiPt:alert(1)",
      "data:text/html,x",
      "file:///C:/x",
      "vbscript:x",
      "./a",
      "//evil.example/x",
      "ms-msdt:/id",
    ]) {
      const out = html(`[点我](${href})`);
      expect(out).not.toContain("<a");
      expect(out).not.toContain("href");
      expect(out).toContain("<span>点我</span>");
    }
    const ok = html("[官网](https://example.com/a?b=1) 和 <https://example.org>");
    expect(ok).toContain('href="https://example.com/a?b=1"');
    expect(ok).toContain('href="https://example.org"');
  });

  it("图片不渲染成 img（不加载任何地址，包括 data:），只留一行说明", () => {
    const out = html(
      "![一张图](http://tracker.example/x.png) ![](data:image/png;base64,AAAA) ![b](javascript:1)",
    );
    expect(out).not.toContain("<img");
    expect(out).not.toContain("tracker.example");
    expect(out).toContain("[图片：一张图]");
    expect(out.match(/\[图片/g)).toHaveLength(3);
  });

  it("引用式链接、自动链接里的危险协议也被挡", () => {
    const out = html("[x][1]\n\n[1]: javascript:alert(1)\n\n<javascript:alert(1)>");
    expect(out).not.toContain("<a");
  });

  it("属性注入：标题里带引号和尖括号的链接文字、title 不会逃出属性", () => {
    const out = html('[a" onmouseover="alert(1)](https://example.com "t\\" onfocus=\\"x")');
    expect(out).not.toMatch(/<a[^>]*\sonmouseover=/);
    expect(out).not.toMatch(/<a[^>]*\sonfocus=/);
  });

  it("很深的嵌套和很长的一行不会卡死（线性时间）", () => {
    const started = performance.now();
    html(`${"> ".repeat(200)}深\n\n${"*".repeat(5000)}\n\n${"[".repeat(2000)}`);
    expect(performance.now() - started).toBeLessThan(2000);
  });
});
