// ============================================================
// SemantiClip — Ghost Overlay UI (App.tsx)
// Module B: The "Ghost" Overlay Interface
// ============================================================

import { useState, useEffect, useRef, useCallback } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { register, unregister } from "@tauri-apps/plugin-global-shortcut";
import { getCurrentWindow } from "@tauri-apps/api/window";

// ── Types ──────────────────────────────────────────────────────
interface ClipboardUpdatePayload {
  content: string;
  timestamp: string;
}

interface AiTokenPayload {
  token: string;
  done: boolean;
}

interface AiCompletePayload {
  full_text: string;
}

interface AiErrorPayload {
  message: string;
}

interface ClipEntry {
  id: number;
  content: string;
  timestamp: string;
}

type ActionType = "summarize" | "table" | "translate" | "codeify";
type AppStatus = "idle" | "streaming" | "done" | "error";

// ── Quick Action Definitions ───────────────────────────────────
const QUICK_ACTIONS: Array<{
  id: ActionType;
  label: string;
  desc: string;
}> = [
  { id: "summarize", label: "Summarize",     desc: "Condense to key points" },
  { id: "table",     label: "Format Table",  desc: "Convert to Markdown table" },
  { id: "translate", label: "Translate",     desc: "EN ↔ ES auto-detect" },
  { id: "codeify",   label: "Codeify",       desc: "Natural lang → code" },
];

// ── Utility Helpers ────────────────────────────────────────────
function formatTimestamp(iso: string): string {
  try {
    const d = new Date(iso);
    return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  } catch {
    return "";
  }
}

function truncate(text: string, maxLen: number): string {
  if (text.length <= maxLen) return text;
  return text.slice(0, maxLen) + "…";
}

// ============================================================
// MAIN APP COMPONENT
// ============================================================
export default function App() {
  // ── State ────────────────────────────────────────────────────
  const [currentClip, setCurrentClip]   = useState<string>("");
  const [outputText, setOutputText]      = useState<string>("");
  const [status, setStatus]             = useState<AppStatus>("idle");
  const [errorMsg, setErrorMsg]         = useState<string>("");
  const [activeAction, setActiveAction] = useState<ActionType | null>(null);
  const [showHistory, setShowHistory]   = useState(false);
  const [history, setHistory]           = useState<ClipEntry[]>([]);
  const [copyFlash, setCopyFlash]       = useState(false);
  const [pasteFlash, setPasteFlash]     = useState(false);

  // ── Refs ─────────────────────────────────────────────────────
  const outputBoxRef   = useRef<HTMLDivElement>(null);
  const appWindow      = getCurrentWindow();

  // ── Auto-scroll output as tokens arrive ─────────────────────
  useEffect(() => {
    if (outputBoxRef.current) {
      outputBoxRef.current.scrollTop = outputBoxRef.current.scrollHeight;
    }
  }, [outputText]);

  // ── Bootstrap: load initial clip + register event listeners ──
  useEffect(() => {
    let unlisteners: UnlistenFn[] = [];

    async function bootstrap() {
      // 1. Get current clipboard content from Rust
      try {
        const clip = await invoke<string>("get_current_clip");
        if (clip) setCurrentClip(clip);
      } catch (e) {
        console.warn("[SemantiClip] Could not get initial clip:", e);
      }

      // 2. Listen for clipboard changes from the Sentinel
      const ulClip = await listen<ClipboardUpdatePayload>("clipboard-update", (event) => {
        setCurrentClip(event.payload.content);
        // Reset output area when a new clip arrives
        if (status !== "streaming") {
          setOutputText("");
          setStatus("idle");
          setActiveAction(null);
          setErrorMsg("");
        }
      });

      // 3. Listen for AI tokens streaming in
      const ulToken = await listen<AiTokenPayload>("ai-token", (event) => {
        setOutputText((prev) => prev + event.payload.token);
        setStatus("streaming");
      });

      // 4. Listen for AI completion
      const ulComplete = await listen<AiCompletePayload>("ai-complete", (event) => {
        setOutputText(event.payload.full_text);
        setStatus("done");
      });

      // 5. Listen for AI errors
      const ulError = await listen<AiErrorPayload>("ai-error", (event) => {
        setErrorMsg(event.payload.message);
        setStatus("error");
      });

      unlisteners = [ulClip, ulToken, ulComplete, ulError];

      // 6. Register Alt+X as a toggle shortcut (frontend-side as fallback)
      try {
        await register("Alt+X", async (event) => {
          if (event.state === "Pressed") {
            const visible = await appWindow.isVisible();
            if (visible) {
              await appWindow.hide();
            } else {
              await invoke("show_overlay");
            }
          }
        });
      } catch (e) {
        // Shortcut already registered from Rust side — this is fine
        console.info("[SemantiClip] Shortcut already registered in Rust:", e);
      }
    }

    bootstrap();

    // Escape key hides the overlay
    const onKeyDown = async (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        await appWindow.hide();
      }
    };
    window.addEventListener("keydown", onKeyDown);

    return () => {
      unlisteners.forEach((fn) => fn());
      window.removeEventListener("keydown", onKeyDown);
      unregister("Alt+X").catch(() => {});
    };
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  // ── Load history when panel opens ───────────────────────────
  useEffect(() => {
    if (showHistory) {
      invoke<ClipEntry[]>("get_clip_history")
        .then(setHistory)
        .catch(console.error);
    }
  }, [showHistory]);

  // ── Action Handlers ──────────────────────────────────────────
  const handleAction = useCallback(async (action: ActionType) => {
    if (!currentClip.trim()) return;
    if (status === "streaming") return;

    setActiveAction(action);
    setOutputText("");
    setErrorMsg("");
    setStatus("streaming");

    try {
      await invoke("invoke_ai_transformation", {
        text: currentClip,
        action,
      });
    } catch (e) {
      setErrorMsg(String(e));
      setStatus("error");
    }
  }, [currentClip, status]);

  const handleCopy = useCallback(async () => {
    if (!outputText) return;
    try {
      await navigator.clipboard.writeText(outputText);
      setCopyFlash(true);
      setTimeout(() => setCopyFlash(false), 1500);
    } catch {
      // Fallback via Tauri clipboard
      await invoke("smart_paste", { text: outputText }).catch(console.error);
    }
  }, [outputText]);

  const handleSmartPaste = useCallback(async () => {
    if (!outputText) return;
    setPasteFlash(true);
    try {
      await invoke("smart_paste", { text: outputText });
    } catch (e) {
      setErrorMsg(String(e));
      setStatus("error");
    }
    setTimeout(() => setPasteFlash(false), 1500);
  }, [outputText]);

  const handleHistorySelect = useCallback((entry: ClipEntry) => {
    setCurrentClip(entry.content);
    setShowHistory(false);
    setOutputText("");
    setStatus("idle");
    setActiveAction(null);
  }, []);

  const handleDismiss = useCallback(async () => {
    await appWindow.hide();
  }, [appWindow]);

  // ── Derived State ────────────────────────────────────────────
  const hasOutput   = outputText.length > 0;
  const isStreaming = status === "streaming";
  const isError     = status === "error";
  const canAct      = !!currentClip.trim() && !isStreaming;

  // ── Render ───────────────────────────────────────────────────
  return (
    <div className="overlay" data-tauri-drag-region>

      {/* ── Header ────────────────────────────────────────────── */}
      <header className="overlay-header" data-tauri-drag-region>
        <div className="overlay-logo" data-tauri-drag-region>
          <span className="overlay-logo-text">SemantiClip</span>
        </div>

        <div className="header-actions">
          <button
            id="btn-history"
            className={`icon-btn ${showHistory ? "active" : ""}`}
            onClick={() => setShowHistory((v) => !v)}
            title="Clip History"
            aria-label="Toggle clip history"
          >
            History
          </button>
          <button
            id="btn-close"
            className="icon-btn"
            onClick={handleDismiss}
            title="Hide (Esc)"
            aria-label="Hide overlay"
          >
            X
          </button>
        </div>
      </header>

      {/* ── Clipboard Preview ──────────────────────────────────── */}
      <section className="clip-preview" aria-label="Current clipboard content">
        <div className="clip-preview-label">Clipboard</div>
        {currentClip ? (
          <div className="clip-preview-text" title={currentClip}>
            {truncate(currentClip, 200)}
          </div>
        ) : (
          <div className="clip-preview-empty">
            Copy something to get started…
          </div>
        )}
      </section>

      {/* ── Quick Actions ──────────────────────────────────────── */}
      <section className="actions-section" aria-label="AI Quick Actions">
        <div className="actions-label">Quick Actions</div>
        <div className="actions-grid" role="group">
          {QUICK_ACTIONS.map((action) => (
            <button
              key={action.id}
              id={`btn-action-${action.id}`}
              className={`action-btn ${isStreaming && activeAction === action.id ? "loading" : ""}`}
              data-action={action.id}
              onClick={() => handleAction(action.id)}
              disabled={!canAct}
              title={action.desc}
              aria-label={`${action.label}: ${action.desc}`}
            >
              <span className="action-btn-icon" role="img" aria-hidden="true">
                {isStreaming && activeAction === action.id ? "..." : ">"}
              </span>
              <span className="action-btn-body">
                <span className="action-btn-label">{action.label}</span>
                <span className="action-btn-desc">{action.desc}</span>
              </span>
            </button>
          ))}
        </div>
      </section>

      <div className="divider" role="separator" />

      {/* ── Streaming Output ───────────────────────────────────── */}
      <section className="output-section" aria-label="AI transformation output">
        <div className="output-header">
          <span className="output-label">
            {activeAction
              ? QUICK_ACTIONS.find((a) => a.id === activeAction)?.label ?? "Output"
              : "Output"}
          </span>

          {isStreaming && (
            <div className="streaming-indicator" aria-live="polite">
              <div className="streaming-dot" />
              Generating…
            </div>
          )}
        </div>

        <div
          ref={outputBoxRef}
          className={`output-box ${isStreaming ? "streaming" : ""} ${isError ? "has-error" : ""}`}
          aria-live="polite"
          aria-label="AI output"
          role="region"
        >
          {/* Error state */}
          {isError && errorMsg && (
            <span className="fade-in">Error: {errorMsg}</span>
          )}

          {/* Streaming / completed text */}
          {!isError && hasOutput && (
            <>
              {outputText}
              {isStreaming && <span className="output-cursor" aria-hidden="true" />}
            </>
          )}

          {/* Empty placeholder */}
          {!isError && !hasOutput && (
            <span className="output-placeholder">
              {currentClip
                ? "Select an action above to transform your clipboard content"
                : "Copy text to your clipboard, then choose an action"}
            </span>
          )}
        </div>

        {/* Result action buttons */}
        <div className="result-actions" aria-label="Result actions">
          <button
            id="btn-copy"
            className={`result-btn ${copyFlash ? "success-flash" : ""}`}
            onClick={handleCopy}
            disabled={!hasOutput || isStreaming}
            title="Copy result to clipboard"
            aria-label="Copy result to clipboard"
          >
            {copyFlash ? "Copied!" : "Copy"}
          </button>

          <button
            id="btn-smart-paste"
            className={`result-btn primary ${pasteFlash ? "success-flash" : ""}`}
            onClick={handleSmartPaste}
            disabled={!hasOutput || isStreaming}
            title="Replace clipboard & paste into active app"
            aria-label="Smart paste result into active application"
          >
            {pasteFlash ? "Pasted!" : "Smart Paste"}
          </button>
        </div>
      </section>

      {/* ── Clip History Panel ─────────────────────────────────── */}
      <div
        className={`history-panel ${showHistory ? "open" : ""}`}
        aria-hidden={!showHistory}
        aria-label="Clipboard history"
      >
        <div className="history-list" role="list">
          {history.length === 0 ? (
            <div className="history-empty">No history yet</div>
          ) : (
            history.map((entry) => (
              <button
                key={entry.id}
                className="history-item"
                role="listitem"
                onClick={() => handleHistorySelect(entry)}
                title={entry.content}
                aria-label={`Use clip: ${truncate(entry.content, 60)}`}
              >
                <span className="history-item-text">
                  {truncate(entry.content, 55)}
                </span>
                <span className="history-item-time">
                  {formatTimestamp(entry.timestamp)}
                </span>
              </button>
            ))
          )}
        </div>
      </div>

      {/* ── Status Bar ────────────────────────────────────────────── */}
      <footer className="status-bar" aria-label="Status">
        <span className="status-text">
          {isStreaming
            ? `Generating via gemma3:1b…`
            : status === "done"
            ? `Transformation complete`
            : status === "error"
            ? `Error — see output above`
            : currentClip
            ? `${currentClip.length} chars in clipboard`
            : `Waiting for clipboard input`}
        </span>
        <div className="status-shortcut">
          <span className="kbd">Alt</span>
          <span>+</span>
          <span className="kbd">X</span>
          &nbsp;toggle &nbsp;|&nbsp;
          <span className="kbd">Esc</span>
          &nbsp;hide
        </div>
      </footer>
    </div>
  );
}
