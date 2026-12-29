import { Component, type ReactNode } from "react";
import { Mascot } from "../ui/Mascot";

/**
 * Last-resort recovery: a render crash must never leave a white
 * screen. Shows the mascot with a reload action; local desk data
 * in storage is untouched by a reload.
 */
export class ErrorBoundary extends Component<{ children: ReactNode }, { failed: boolean }> {
  state = { failed: false };
  static getDerivedStateFromError() { return { failed: true }; }
  componentDidCatch(error: unknown) {
    console.error("DriftPad UI error", error);
  }
  render() {
    if (!this.state.failed) return this.props.children;
    return (
      <div className="dp-privacy-lock" role="alert">
        <Mascot pose="idle" size={84} />
        <h2>Something hiccuped</h2>
        <p>Your chat, notes and Work Desk data are safe on this system.</p>
        <button type="button" className="dp-ofc-primary"
          onClick={() => window.location.reload()}>Reload DriftPad</button>
      </div>
    );
  }
}
