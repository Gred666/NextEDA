# TS Agent 运行时

## 中文 Windows 上子进程输出按 GBK 写管道

#223 审查时在 Windows 11（代码页 936）实测：`python -c "print('电阻 R1')"`、`echo 电容`、`dir /b`（含 `元件库` 目录）、`powershell -c "Write-Output 电感"` 写进管道的都是 GBK 字节，按 UTF-8 解码全是 `�`。在同一行命令前加 `chcp 65001` 管不到 cmd 内建命令（cmd 在解析整行时就定了代码页）。

做法：子进程环境设 `PYTHONIOENCODING=utf-8`；Windows 上输出不是合法 UTF-8 时，按 `chcp.com` 报告的代码页用 `TextDecoder` 解码（`exec.ts` 的 `decodeCommandOutput`）。不用 `PYTHONUTF8=1`，它还会改掉脚本里 `open()` 的默认编码。

## 追加式 JSONL 的末行可能是半条

`appendFileSync` 写到一半进程被杀，会留下没有换行的半条记录。整份会话因此读不出来，下一条追加还会接在半条后面，变成文件中间的坏行。读取时跳过未换行且解析失败的末行；每个 `JsonlSessionStore` 第一次追加前把它截掉。文件中间的坏行仍然报错，不静默跳过。
