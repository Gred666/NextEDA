import { useEffect, useRef, useState } from "react";
import type { ExportStatus } from "../../shared/agent-protocol";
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
  exportStatus,
}: ReturnType<typeof useProject> & {
  confirming: boolean;
  setConfirming: (open: boolean) => void;
  exportStatus: ExportStatus | null;
}) {
  const [opening, setOpening] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [exportError, setExportError] = useState<string | null>(null);
  const exportBundle = async () => {
    setExporting(true);
    setExportError(null);
    try {
      const r = await window.nexteda.project.exportBundle();
      if (!r.started && r.reason) setExportError(r.reason);
    } catch (e) {
      setExportError(e instanceof Error ? e.message : String(e));
    } finally {
      setExporting(false);
    }
  };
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
          <button type="button" className={styles.outlined} onClick={() => setOpening(true)}>
            在嘉立创打开
          </button>
          <button
            type="button"
            className={styles.outlined}
            disabled={exporting || exportStatus?.state === "running"}
            onClick={exportBundle}
          >
            导出交付包
          </button>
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
      {exportError ? (
        <p className={styles.exportLine} role="alert">
          <Mark kind="fail" />
          {exportError}
        </p>
      ) : (
        exportStatus && <ExportLine status={exportStatus} />
      )}
      {opening && <OpenInEdaDialog onClose={() => setOpening(false)} />}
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

const mb = (bytes: number) =>
  bytes >= 1_000_000 ? `${(bytes / 1_000_000).toFixed(1)} MB` : `${Math.max(1, Math.round(bytes / 1000))} KB`;

/** 导出交付包的进度和结果：在项目条下面一行 */
function ExportLine({ status }: { status: ExportStatus }) {
  return (
    <p className={styles.exportLine} role="status">
      <Mark kind={status.state === "done" ? "pass" : status.state === "failed" ? "fail" : "progress"} />
      {status.state === "running" && `正在导出交付包到 ${status.path}…`}
      {status.state === "done" &&
        `交付包已导出：${status.path}（${status.fileCount} 个文件，${mb(status.totalBytes)}）`}
      {status.state === "failed" && `导出交付包没有成功：${status.message}（${status.path}）`}
    </p>
  );
}

/**
 * 在嘉立创里打开项目里的工程文件。先把后果说清楚再打开：会开出可见的编辑器窗口，
 * 并且嘉立创和磁盘上的工程文件双向同步（`lceda-pro open --help` 的原话：磁盘上的改动自动重载，编辑器里的保存自动落盘）。
 */
function OpenInEdaDialog({ onClose }: { onClose: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [files, setFiles] = useState<string[] | null>(null);
  const [chosen, setChosen] = useState<string>("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    window.nexteda.project.edaFiles().then(
      (r) => {
        if (r.ok) {
          setFiles(r.files);
          setChosen(r.files[0] ?? "");
        } else setError(r.reason);
      },
      (e: unknown) => setError(e instanceof Error ? e.message : String(e)),
    );
  }, []);
  useEffect(() => {
    const el = dialog.current;
    if (el && !el.open) el.showModal();
  }, []);
  const open = async () => {
    setBusy(true);
    setError(null);
    try {
      const r = await window.nexteda.project.openInEda(chosen);
      if (r.ok) dialog.current?.close();
      else setError(r.reason);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <dialog ref={dialog} className={styles.dialog} aria-labelledby="eda-open-title" onClose={onClose}>
      <form
        className={styles.dialogForm}
        onSubmit={(e) => {
          e.preventDefault();
          void open();
        }}
      >
        <h2 id="eda-open-title" className={styles.dialogTitle}>
          在嘉立创EDA 里打开这个工程吗？
        </h2>
        <p className={styles.dialogBody}>会用这台电脑上的嘉立创EDA 打开它，并出现一个可见的编辑器窗口。</p>
        <p className={styles.dialogBody}>
          嘉立创会和磁盘上的工程文件双向同步：你在编辑器里保存，文件就跟着变；助手把改动写回工程，嘉立创也会自动重新载入。想改的话，先让助手把手头的事做完，别两边同时改。
        </p>
        {files === null && !error && <p className={styles.dialogBody}>正在找项目里的工程文件…</p>}
        {files?.length === 0 && <p className={styles.dialogBody}>项目里没有找到 .eprj3 工程文件。</p>}
        {files && files.length > 0 && (
          <fieldset className={styles.files}>
            <legend className={styles.dialogBody}>选一个工程文件</legend>
            {files.map((f) => (
              <label key={f} className={styles.fileChoice}>
                <input type="radio" name="eda-file" checked={chosen === f} onChange={() => setChosen(f)} />
                {f}
              </label>
            ))}
          </fieldset>
        )}
        {error && (
          <p role="alert" className={styles.error}>
            {error}
          </p>
        )}
        <div className={styles.actions}>
          <button type="button" className={styles.text} onClick={() => dialog.current?.close()}>
            取消
          </button>
          <button type="submit" className={styles.solid} disabled={busy || !chosen}>
            打开
          </button>
        </div>
      </form>
    </dialog>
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
