// ============================================================
// SemantiClip — Rust Backend (lib.rs)
// ============================================================
// Implements all four core modules:
//   Module A: Clipboard Sentinel (background polling + debouncing + SQLite)
//   Module C: AI Transformation Pipeline (Ollama streaming via reqwest)
//   Module D: Smart Paste (enigo Ctrl+V injection)
//   Global Shortcut + Window management
// ============================================================

use arboard::Clipboard;
use chrono::Utc;
use enigo::{Direction::Click, Direction::Press, Direction::Release, Enigo, Key, Keyboard, Settings};
use futures_util::StreamExt;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

// ============================================================
// DATA STRUCTURES
// ============================================================

/// Application-wide state shared across all Tauri commands.
pub struct AppState {
    /// SQLite connection wrapped in Mutex for thread-safe access.
    pub db: Mutex<Connection>,
    /// The last captured clipboard content — used for debouncing.
    pub last_clip: Mutex<String>,
}

/// A single clipboard history entry returned to the frontend.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ClipEntry {
    pub id: i64,
    pub content: String,
    pub timestamp: String,
}

/// Payload emitted when the clipboard content changes.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ClipboardUpdatePayload {
    pub content: String,
    pub timestamp: String,
}

/// A single NDJSON token chunk from the Ollama streaming API.
#[derive(Debug, Deserialize)]
struct OllamaChunk {
    response: Option<String>,
    done: bool,
    #[serde(default)]
    error: Option<String>,
}

/// Payload emitted as each AI token arrives from Ollama.
#[derive(Debug, Serialize, Clone)]
pub struct AiTokenPayload {
    pub token: String,
    pub done: bool,
}

/// Payload emitted when AI transformation is fully complete.
#[derive(Debug, Serialize, Clone)]
pub struct AiCompletePayload {
    pub full_text: String,
}

/// Payload emitted when an error occurs during AI transformation.
#[derive(Debug, Serialize, Clone)]
pub struct AiErrorPayload {
    pub message: String,
}

// ============================================================
// DATABASE HELPERS
// ============================================================

/// Initialize the SQLite database schema.
/// Creates the `clips` table if it doesn't exist.
fn init_db(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS clips (
            id        INTEGER PRIMARY KEY AUTOINCREMENT,
            content   TEXT    NOT NULL,
            timestamp TEXT    NOT NULL
        );",
    )?;
    Ok(())
}

/// Insert a new clip and prune the history to the most recent 50 entries.
fn insert_clip(conn: &Connection, content: &str) -> rusqlite::Result<()> {
    let timestamp = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO clips (content, timestamp) VALUES (?1, ?2)",
        params![content, timestamp],
    )?;
    // Keep only the latest 50 clips
    conn.execute(
        "DELETE FROM clips WHERE id NOT IN (
            SELECT id FROM clips ORDER BY id DESC LIMIT 50
        )",
        [],
    )?;
    Ok(())
}

// ============================================================
// MODULE A: CLIPBOARD SENTINEL
// ============================================================

/// Spawns a background thread that polls the system clipboard every 500ms.
/// When a change is detected (debounced by comparing to last known content),
/// it emits a `clipboard-update` event to the frontend and persists to SQLite.
fn start_clipboard_sentinel(app: AppHandle, state: tauri::State<AppState>) {
    // Clone state references for the background thread
    let last_clip_mutex = state.last_clip.lock().unwrap().clone();
    drop(state); // Release the borrow before moving into thread

    // We need the AppState from the app handle inside the thread
    let app_clone = app.clone();

    thread::spawn(move || {
        // Initialize arboard clipboard accessor
        let mut clipboard = match Clipboard::new() {
            Ok(cb) => cb,
            Err(e) => {
                eprintln!("[SemantiClip] Failed to initialize clipboard: {e}");
                return;
            }
        };

        let mut last_content = last_clip_mutex;

        loop {
            thread::sleep(Duration::from_millis(500));

            // Attempt to read clipboard text
            match clipboard.get_text() {
                Ok(current_content) => {
                    // Debounce: only process if content changed and is non-empty
                    if current_content != last_content && !current_content.trim().is_empty() {
                        last_content = current_content.clone();

                        // Update the shared last_clip state
                        let state = app_clone.state::<AppState>();
                        {
                            let mut lc = state.last_clip.lock().unwrap();
                            *lc = current_content.clone();
                        }

                        // Persist to SQLite history
                        {
                            let db = state.db.lock().unwrap();
                            if let Err(e) = insert_clip(&db, &current_content) {
                                eprintln!("[SemantiClip] DB insert error: {e}");
                            }
                        }

                        // Emit event to the frontend
                        let payload = ClipboardUpdatePayload {
                            content: current_content,
                            timestamp: Utc::now().to_rfc3339(),
                        };

                        if let Err(e) = app_clone.emit("clipboard-update", &payload) {
                            eprintln!("[SemantiClip] Emit error: {e}");
                        }
                    }
                }
                Err(_) => {
                    // Clipboard read failed (e.g. clipboard held by another app) — skip silently
                }
            }
        }
    });
}

// ============================================================
// MODULE C: AI TRANSFORMATION PIPELINE
// ============================================================

/// Builds a prompt string tailored to the requested transformation action.
fn build_prompt(text: &str, action: &str) -> String {
    match action {
        "summarize" => format!(
            "Summarize the following text concisely in 2-3 sentences. \
             Output only the summary, nothing else:\n\n{text}"
        ),
        "table" => format!(
            "Convert the following text into a well-structured Markdown table. \
             Extract all key information into rows and columns. \
             Output only the Markdown table, nothing else:\n\n{text}"
        ),
        "translate" => format!(
            "Translate the following text to English. \
             If it is already in English, translate it to Spanish. \
             Output only the translation, nothing else:\n\n{text}"
        ),
        "codeify" => format!(
            "Convert the following natural language description into clean, well-commented code. \
             Choose the most appropriate programming language. \
             Output only the code block with proper syntax highlighting markers, nothing else:\n\n{text}"
        ),
        _ => format!(
            "Process the following text:\n\n{text}"
        ),
    }
}

/// Tauri command: invokes an AI transformation via the local Ollama instance.
///
/// Streams the response token-by-token, emitting `ai-token` events for each chunk
/// so the frontend can display a real-time "typing" effect.
/// Emits `ai-complete` when done, or `ai-error` on failure.
#[tauri::command]
async fn invoke_ai_transformation(
    app: AppHandle,
    text: String,
    action: String,
) -> Result<(), String> {
    let prompt = build_prompt(&text, &action);

    // Spawn as a separate async task so the command returns immediately
    tauri::async_runtime::spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .unwrap_or_default();

        // Construct the Ollama request body
        let body = serde_json::json!({
            "model": "gemma3:1b",
            "prompt": prompt,
            "stream": true,
            "options": {
                "temperature": 0.7,
                "top_p": 0.9
            }
        });

        // Send POST to Ollama's generate endpoint
        let response = client
            .post("http://localhost:11434/api/generate")
            .json(&body)
            .send()
            .await;

        match response {
            Err(e) => {
                // Ollama server is not running or connection refused
                let msg = if e.is_connect() {
                    "Ollama is not running. Please start Ollama and ensure it is accessible at localhost:11434.".to_string()
                } else {
                    format!("Connection error: {e}")
                };
                app.emit("ai-error", AiErrorPayload { message: msg }).ok();
            }
            Ok(res) => {
                // Check HTTP status — 404 usually means model not found
                if res.status() == 404 {
                    app.emit(
                        "ai-error",
                        AiErrorPayload {
                            message: "Model 'gemma3:1b' not found. Run: ollama pull gemma3:1b".to_string(),
                        },
                    )
                    .ok();
                    return;
                }

                if !res.status().is_success() {
                    app.emit(
                        "ai-error",
                        AiErrorPayload {
                            message: format!("Ollama returned HTTP {}", res.status()),
                        },
                    )
                    .ok();
                    return;
                }

                // Process the NDJSON stream line by line
                let mut stream = res.bytes_stream();
                let mut full_text = String::new();
                let mut buffer = String::new();

                while let Some(chunk_result) = stream.next().await {
                    match chunk_result {
                        Err(e) => {
                            app.emit(
                                "ai-error",
                                AiErrorPayload {
                                    message: format!("Stream error: {e}"),
                                },
                            )
                            .ok();
                            return;
                        }
                        Ok(bytes) => {
                            // Append raw bytes to buffer and split on newlines
                            buffer.push_str(&String::from_utf8_lossy(&bytes));

                            // Process each complete line in the buffer
                            while let Some(newline_pos) = buffer.find('\n') {
                                let line = buffer[..newline_pos].trim().to_string();
                                buffer = buffer[newline_pos + 1..].to_string();

                                if line.is_empty() {
                                    continue;
                                }

                                // Parse the NDJSON chunk
                                match serde_json::from_str::<OllamaChunk>(&line) {
                                    Err(e) => {
                                        eprintln!("[SemantiClip] JSON parse error: {e} | Line: {line}");
                                    }
                                    Ok(chunk) => {
                                        // Check if Ollama returned an error field
                                        if let Some(err_msg) = chunk.error {
                                            app.emit(
                                                "ai-error",
                                                AiErrorPayload { message: err_msg },
                                            )
                                            .ok();
                                            return;
                                        }

                                        // Emit the token to the frontend
                                        if let Some(token) = chunk.response {
                                            if !token.is_empty() {
                                                full_text.push_str(&token);
                                                app.emit(
                                                    "ai-token",
                                                    AiTokenPayload {
                                                        token,
                                                        done: chunk.done,
                                                    },
                                                )
                                                .ok();
                                            }
                                        }

                                        // Final chunk — emit completion event
                                        if chunk.done {
                                            app.emit(
                                                "ai-complete",
                                                AiCompletePayload {
                                                    full_text: full_text.clone(),
                                                },
                                            )
                                            .ok();
                                            return;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // Stream ended without a `done: true` chunk — still signal completion
                if !full_text.is_empty() {
                    app.emit("ai-complete", AiCompletePayload { full_text }).ok();
                }
            }
        }
    });

    Ok(())
}

// ============================================================
// MODULE D: SMART PASTE
// ============================================================

/// Tauri command: writes transformed text to the system clipboard,
/// hides the overlay window, waits briefly for focus to return
/// to the previously active application, then simulates Ctrl+V.
#[tauri::command]
fn smart_paste(app: AppHandle, text: String) -> Result<(), String> {
    // Step 1: Write the transformed text to the system clipboard
    let mut clipboard = Clipboard::new().map_err(|e| format!("Clipboard error: {e}"))?;
    clipboard
        .set_text(text)
        .map_err(|e| format!("Clipboard write error: {e}"))?;

    // Step 2: Hide the overlay window so focus returns to the previous app
    if let Some(window) = app.get_webview_window("main") {
        window.hide().ok();
    }

    // Step 3: Wait for the OS to transfer focus (~200ms is sufficient on Windows)
    thread::sleep(Duration::from_millis(250));

    // Step 4: Simulate Ctrl+V using enigo
    let mut enigo = Enigo::new(&Settings::default()).map_err(|e| format!("Enigo error: {e}"))?;

    enigo
        .key(Key::Control, Press)
        .map_err(|e| format!("Key press error: {e}"))?;
    enigo
        .key(Key::Unicode('v'), Click)
        .map_err(|e| format!("Key click error: {e}"))?;
    enigo
        .key(Key::Control, Release)
        .map_err(|e| format!("Key release error: {e}"))?;

    Ok(())
}

// ============================================================
// CLIPBOARD HISTORY COMMAND
// ============================================================

/// Tauri command: returns the last 50 clipboard entries from SQLite,
/// ordered from most recent to oldest.
#[tauri::command]
fn get_clip_history(state: State<AppState>) -> Result<Vec<ClipEntry>, String> {
    let db = state.db.lock().map_err(|e| e.to_string())?;

    let mut stmt = db
        .prepare(
            "SELECT id, content, timestamp FROM clips ORDER BY id DESC LIMIT 50",
        )
        .map_err(|e| e.to_string())?;

    let entries = stmt
        .query_map([], |row| {
            Ok(ClipEntry {
                id: row.get(0)?,
                content: row.get(1)?,
                timestamp: row.get(2)?,
            })
        })
        .map_err(|e| e.to_string())?
        .filter_map(|r| r.ok())
        .collect::<Vec<_>>();

    Ok(entries)
}

// ============================================================
// WINDOW MANAGEMENT COMMANDS
// ============================================================

/// Tauri command: shows the overlay window and positions it near the cursor.
#[tauri::command]
fn show_overlay(window: WebviewWindow) -> Result<(), String> {
    // Get current cursor position and offset slightly so cursor is above the palette
    if let Ok(cursor_pos) = window.cursor_position() {
        let offset_x = cursor_pos.x - 220.0; // center the 440px-wide palette horizontally
        let offset_y = cursor_pos.y - 30.0;  // place slightly above cursor

        // Clamp to positive coordinates to avoid off-screen placement
        let x = offset_x.max(10.0);
        let y = offset_y.max(10.0);

        window
            .set_position(tauri::PhysicalPosition::new(x as i32, y as i32))
            .map_err(|e| e.to_string())?;
    }

    window.show().map_err(|e| e.to_string())?;
    window.set_focus().map_err(|e| e.to_string())?;
    Ok(())
}

/// Tauri command: hides the overlay window.
#[tauri::command]
fn hide_overlay(window: WebviewWindow) -> Result<(), String> {
    window.hide().map_err(|e| e.to_string())
}

/// Tauri command: get the current clipboard content.
#[tauri::command]
fn get_current_clip(state: State<AppState>) -> String {
    state.last_clip.lock().unwrap().clone()
}

// ============================================================
// APPLICATION ENTRY POINT
// ============================================================

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // ── Plugins ────────────────────────────────────────────────────────
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        // ── App Setup ──────────────────────────────────────────────────────
        .setup(|app| {
            // ── Initialize SQLite database ─────────────────────────────────
            let app_data_dir = app
                .path()
                .app_local_data_dir()
                .expect("[SemantiClip] Could not resolve app local data dir");
            std::fs::create_dir_all(&app_data_dir)
                .expect("[SemantiClip] Failed to create app data directory");

            let db_path = app_data_dir.join("semanticlip.db");
            let conn = Connection::open(&db_path)
                .expect("[SemantiClip] Failed to open SQLite database");
            init_db(&conn).expect("[SemantiClip] Failed to initialize database schema");

            println!("[SemantiClip] Database initialized at: {}", db_path.display());

            // ── Register managed application state ─────────────────────────
            app.manage(AppState {
                db: Mutex::new(conn),
                last_clip: Mutex::new(String::new()),
            });

            // ── Module A: Start the Clipboard Sentinel ─────────────────────
            let app_handle = app.handle().clone();
            let state = app.state::<AppState>();
            start_clipboard_sentinel(app_handle, state);
            println!("[SemantiClip] Clipboard sentinel started (polling every 500ms)");

            // ── Register Global Shortcut: Alt+X ─────────────────────────────
            let app_handle_shortcut = app.handle().clone();

            let shortcut = Shortcut::new(Some(Modifiers::ALT), Code::KeyX);

            app.handle()
                .plugin(
                    tauri_plugin_global_shortcut::Builder::new()
                        .with_handler(move |_app, sc, event| {
                            if sc == &shortcut && event.state() == ShortcutState::Pressed {
                                let window = app_handle_shortcut
                                    .get_webview_window("main")
                                    .expect("main window not found");

                                // Toggle visibility
                                if window.is_visible().unwrap_or(false) {
                                    window.hide().ok();
                                } else {
                                    // Position at cursor then show
                                    if let Ok(cursor_pos) = window.cursor_position() {
                                        let x = (cursor_pos.x - 220.0).max(10.0) as i32;
                                        let y = (cursor_pos.y - 30.0).max(10.0) as i32;
                                        window
                                            .set_position(tauri::PhysicalPosition::new(x, y))
                                            .ok();
                                    }
                                    window.show().ok();
                                    window.set_focus().ok();
                                }
                            }
                        })
                        .build(),
                )
                .map_err(|e| format!("Failed to register shortcut plugin: {e}"))?;

            // Register the actual shortcut
            app.handle()
                .global_shortcut()
                .register(Shortcut::new(Some(Modifiers::ALT), Code::KeyX))
                .map_err(|e| format!("Failed to register Alt+X shortcut: {e}"))?;

            println!("[SemantiClip] Global shortcut Alt+X registered");
            println!("[SemantiClip] Application ready — press Alt+X to activate overlay");

            Ok(())
        })
        // ── Command Handlers ───────────────────────────────────────────────
        .invoke_handler(tauri::generate_handler![
            invoke_ai_transformation,
            smart_paste,
            get_clip_history,
            show_overlay,
            hide_overlay,
            get_current_clip,
        ])
        .run(tauri::generate_context!())
        .expect("[SemantiClip] Fatal error while running application");
}
