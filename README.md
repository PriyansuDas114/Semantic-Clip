# SemantiClip

SemantiClip is a high-performance, local-first "Semantic Clipboard" utility designed to silently intercept clipboard changes and provide on-demand AI transformations using a local Ollama API.

## Features

- **Ghost Overlay UI**: A lightweight, transparent React-based interface that appears exactly where your cursor is via a global hotkey (`Alt+X`).
- **Local AI Powered**: Seamlessly integrates with your local Ollama instance (e.g., `gemma3:1b`) to stream real-time text transformations directly to the overlay.
- **Smart Paste**: Automatically injects AI-transformed text directly into your active applications using simulated keystrokes.
- **Clipboard History**: Maintains a fast, local SQLite history of your most recent clipboard contents so you never lose context.
- **Quick Actions**: Includes one-click options to Summarize, Format Tables, Translate, and Codeify clipboard text.

## Technology Stack

- **Backend**: Rust + Tauri 2.0
- **Frontend**: React + TypeScript + Vite
- **Database**: Embedded SQLite (rusqlite)
- **AI Integration**: Local Ollama via asynchronous streaming (reqwest + tokio)
- **Styling**: Pure CSS with monospace typography and solid flat designs.

## Prerequisites

- **Node.js** (v18+)
- **Rust** (stable toolchain)
- **Visual Studio Build Tools 2022** with the **Desktop development with C++** workload installed (required by Tauri on Windows).
- **Ollama** running locally on `localhost:11434` with the `gemma3:1b` model pulled (`ollama run gemma3:1b`).

## How to Run Locally

1. Install Node dependencies:
   ```bash
   npm install
   ```
2. Start the Tauri development server:
   ```bash
   npm run tauri dev
   ```

## Usage Instructions

1. Ensure the app is running in the system tray.
2. Highlight and copy any text (`Ctrl+C`).
3. Press **`Alt+X`** to summon the SemantiClip overlay at your mouse cursor.
4. Click an AI Quick Action to transform your text.
5. Click **Smart Paste** to replace your clipboard and automatically paste the new content back into your previous window!
