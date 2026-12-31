import { useEffect, useRef, useState } from "react";
import type { ExportStatus } from "../../shared/agent-protocol";
import { explainProblem } from "../../shared/problem";
import type { ProjectView } from "../../shared/project";
import { Mark } from "../Mark";
import type { Leaving } from "../shell/StopGate";
import { Explained, Technical } from "../Technical";
import styles from "./Project.module.css";
import type { ProjectActions } from "./useProjectActions";

export const baseName = (dir: string) => dir.split(/[\\/]/).filter(Boolean).at(-1) ?? dir;

/** 信任、在嘉立创打开两个对话框。信任是用户逐个项目做的决定，要先看懂后果 */
export function ProjectDialogs({
  project,
  change,
  actions,
}: {
  project: ProjectView;
  change: (leaving: Leaving, action: () => Promise<ProjectView | null>) => Promise<boolean>;
  actions: ProjectActions;
}) {
  const confirming = useRef(false);
  return (
    <>
      {actions.openInEda && <OpenInEdaDialog onClose={() => actions.setOpenInEda(false)} />}
      {actions.trustAsked && (
        <TrustDialog
          name={project.dir ? baseName(project.dir) : ""}
          onCancel={() => actions.setTrustAsked(false)}
          onConfirm={async () => {
            if (confirming.current) return;
            confirming.current = true;
            try {
              // 还有一轮在跑、用户选了先不信任时，这个框留着
              if (await change("trust", () => window.nexteda.project.setTrusted(true)))
                actions.setTrustAsked(false);
            } finally {
              confirming.current = false;
            }
          }}
        />
      )}
    </>
  );
}

/** 项目动作的结果和出错：放在输入框上方，看得见、不盖住别的 */
export function ProjectNotices({ error, actions }: { error: string | null; actions: ProjectActions }) {
  const [dismissed, setDismissed] = useState<ExportStatus | null>(null);
  const { exportError, exportStatus } = actions;
  const status = exportStatus !== dismissed ? exportStatus : null;
  if (!error && !exportError && !status) return null;
  return (
    <section className={styles.notices} aria-label="项目操作结果">
      {error && (
        <div role="alert" className={styles.exportLine}>
          <Mark kind="fail" />
          <Explained raw={error} />
        </div>
      )}
      {exportError ? (
        <div className={styles.exportLine} role="alert">
          <Mark kind="fail" />
          <Explained raw={exportError} />
        </div>
      ) : (
        status && (
          <div className={styles.exportRow}>
            <ExportLine status={status} />
            {status.state !== "running" && (
              <button type="button" className={styles.text} onClick={() => setDismissed(status)}>
                收起
              </button>
            )}
          </div>
        )
      )}
    </section>
  );
}

const mb = (bytes: number) =>
  bytes >= 1_000_000 ? `${(bytes / 1_000_000).toFixed(1)} MB` : `${Math.max(1, Math.round(bytes / 1000))} KB`;

/** 导出交付包的进度和结果：一行 */
function ExportLine({ status }: { status: ExportStatus }) {
  return (
    <p className={styles.exportLine} role="status">
      <Mark kind={status.state === "done" ? "pass" : status.state === "failed" ? "fail" : "progress"} />
      {status.state === "running" && `正在导出交付包到 ${status.path}…`}
      {status.state === "done" && (
        <span>
          {`交付包已导出：${status.path}（${status.fileCount} 个文件，${mb(status.totalBytes)}）`}
          {status.keyId && `。密钥编号 ${status.keyId}，打电话或当面告诉收的人，对方才能确认是你给的`}
          {status.leftOut &&
            `。没放进去：${status.leftOut.slice(0, 3).join("、")}${status.leftOut.length > 3 ? ` 等 ${status.leftOut.length} 处` : ""}`}
          {status.namesLocalFolders &&
            `。有 ${status.namesLocalFolders.length} 个文件提到你电脑上的文件夹，给外人之前先看看：${status.namesLocalFolders.slice(0, 3).join("、")}`}
        </span>
      )}
      {status.state === "failed" && (
        <span>
          导出交付包没有成功：{explainProblem(status.message).text}
          <Technical detail={`${explainProblem(status.message).detail ?? status.message}\n${status.path}`} />
        </span>
      )}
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
          <div role="alert" className={styles.error}>
            <Explained raw={error} />
          </div>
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
          联网发送、改动或删除工程文件、下单付款，助手会先问你；写在脚本文件里的动作看不出来，不会问。在
          Windows 上，改动或删除普通文件也不问。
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
