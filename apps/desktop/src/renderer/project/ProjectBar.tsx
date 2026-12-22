import { useEffect, useRef } from "react";
import { Mark } from "../Mark";
import styles from "./Project.module.css";
import type { useProject } from "./useProject";

const baseName = (dir: string) => dir.split(/[\\/]/).filter(Boolean).at(-1) ?? dir;

/** 看板顶部的项目条：打开项目文件夹、信任或改回只读。信任是用户逐个项目做的决定，要先看懂后果 */
export function ProjectBar({
  project,
  error,
  run,
  confirming,
  setConfirming,
}: ReturnType<typeof useProject> & { confirming: boolean; setConfirming: (open: boolean) => void }) {
  if (!project) return null;
  return (
    <section className={styles.bar} aria-label="项目">
      {project.dir === null ? (
        <>
          <span className={styles.text}>还没有打开项目</span>
          <button
            type="button"
            className={styles.solid}
            onClick={() => run(() => window.nexteda.project.open())}
          >
            打开项目文件夹
          </button>
        </>
      ) : (
        <>
          <span className={styles.name} title={project.dir}>
            {baseName(project.dir)}
          </span>
          <span className={styles.trust}>
            <Mark kind={project.trusted ? "pass" : "none"} />
            {project.trusted ? "已信任" : "只读"}
          </span>
          {project.trusted ? (
            <button
              type="button"
              className={styles.outlined}
              onClick={() => run(() => window.nexteda.project.setTrusted(false))}
            >
              改为只读
            </button>
          ) : (
            <button type="button" className={styles.outlined} onClick={() => setConfirming(true)}>
              信任此项目
            </button>
          )}
          <button
            type="button"
            className={styles.text}
            onClick={() => run(() => window.nexteda.project.open())}
          >
            更换
          </button>
          <button
            type="button"
            className={styles.text}
            onClick={() => run(() => window.nexteda.project.close())}
          >
            关闭
          </button>
        </>
      )}
      {error && (
        <span role="alert" className={styles.error}>
          {error}
        </span>
      )}
      {confirming && (
        <TrustDialog
          name={project.dir ? baseName(project.dir) : ""}
          onCancel={() => setConfirming(false)}
          onConfirm={() => {
            setConfirming(false);
            void run(() => window.nexteda.project.setTrusted(true));
          }}
        />
      )}
    </section>
  );
}

function TrustDialog({
  name,
  onCancel,
  onConfirm,
}: {
  name: string;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const el = dialog.current;
    if (el && !el.open) el.showModal();
  }, []);
  return (
    <dialog ref={dialog} className={styles.dialog} aria-labelledby="trust-title" onClose={onCancel}>
      <form
        className={styles.dialogForm}
        onSubmit={(e) => {
          e.preventDefault();
          onConfirm();
        }}
      >
        <h2 id="trust-title" className={styles.dialogTitle}>
          信任「{name}」吗？
        </h2>
        <p className={styles.dialogBody}>
          信任后，助手可以在这个文件夹里运行本机命令，并把对话、工作副本写进其中的 .nexteda 目录。
        </p>
        <p className={styles.dialogBody}>
          联网发送、删除或覆盖文件、修改原生 EDA 工程、下单付款，仍然每次都先问你。
        </p>
        <p className={styles.dialogBody}>
          只信任你自己的、来源可靠的项目：别人的文件夹里可能藏着会被运行的脚本。
        </p>
        <div className={styles.actions}>
          <button type="button" className={styles.text} onClick={() => dialog.current?.close()}>
            取消
          </button>
          <button type="submit" className={styles.solid}>
            信任
          </button>
        </div>
      </form>
    </dialog>
  );
}
