import { Component, type ErrorInfo, type ReactNode } from "react";
import styles from "./App.module.css";

interface State {
  error: Error | null;
}

// 一块界面出错只替换那一块，不白屏
export class ErrorBoundary extends Component<{ children: ReactNode }, State> {
  state: State = { error: null };

  static getDerivedStateFromError(error: Error): State {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo): void {
    console.error(error, info.componentStack);
  }

  render(): ReactNode {
    if (this.state.error) {
      return (
        <div role="alert" className={styles.crash}>
          界面出错：{this.state.error.message}
        </div>
      );
    }
    return this.props.children;
  }
}
