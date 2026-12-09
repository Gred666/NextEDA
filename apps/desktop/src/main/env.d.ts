// electron-vite 在主进程构建时替换 import.meta.env：dev 构建 DEV 为 true，build 出的 out/ 和安装包为 false
interface ImportMetaEnv {
  readonly DEV: boolean;
}

interface ImportMeta {
  readonly env: ImportMetaEnv;
}
