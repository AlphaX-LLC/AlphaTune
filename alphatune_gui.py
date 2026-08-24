#!/usr/bin/env python3
"""
AlphaTune / LibreTune Development, Build & Packaging GUI
Provides a comprehensive GUI for building, testing, developing, and releasing
AlphaTune (LibreTune) - Modern ECU Tuning Software for Speeduino, rusEFI, epicEFI.
"""

import json
import os
import queue
import re
import shutil
import signal
import subprocess
import sys
import threading
import time
import webbrowser
from datetime import datetime

# Force XWayland mode on Linux/Wayland to fix Tkinter popdown positioning bug (top-left of screen)
if sys.platform.startswith("linux"):
    os.environ["WAYLAND_DISPLAY"] = ""

import tkinter as tk
from tkinter import filedialog, messagebox, simpledialog, ttk

# --- CONFIG & LOG FILES ---
CONFIG_FILE = os.path.join(os.path.expanduser("~"), ".alphatune_gui.json")
ERROR_LOG_FILE = os.path.join(os.path.expanduser("~"), "alphatune_gui_last_error.log")
ERROR_PATTERN = re.compile(
    r"error(\[E\d+\])?|fatal|failed|failure|undefined reference|exception|cannot find|no such file|\*\*\* \[|panic|abort",
    re.IGNORECASE,
)

# --- THEME (Catppuccin Mocha dark theme matching build_gui.py and dash_gui.py) ---
BG_MAIN = "#1e1e2e"
BG_PANEL = "#252538"
BG_CARD = "#2a2a3f"
FG_MAIN = "#cdd6f4"
FG_MUTED = "#a6adc8"
ACCENT = "#cba6f7"  # Lavender
ACCENT_HOVER = "#b4befe"
SUCCESS = "#a6e3a1"  # Green
ERROR = "#f38ba8"  # Red
WARNING = "#fab387"  # Peach / Orange
HIGHLIGHT = "#89b4fa"  # Blue


def get_git_branch(repo_path):
    try:
        result = subprocess.run(
            ["git", "-C", repo_path, "rev-parse", "--abbrev-ref", "HEAD"],
            capture_output=True,
            text=True,
            timeout=5,
        )
        if result.returncode == 0:
            return result.stdout.strip()
    except Exception:
        pass
    return None


def get_git_commit(repo_path):
    try:
        result = subprocess.run(
            ["git", "-C", repo_path, "rev-parse", "--short", "HEAD"],
            capture_output=True,
            text=True,
            timeout=5,
        )
        if result.returncode == 0:
            return result.stdout.strip()
    except Exception:
        pass
    return None


def open_in_file_manager(path):
    if not os.path.exists(path):
        return
    try:
        if sys.platform.startswith("linux"):
            subprocess.Popen(["xdg-open", path])
        elif sys.platform == "darwin":
            subprocess.Popen(["open", path])
        elif sys.platform == "win32":
            os.startfile(path)
    except Exception:
        pass


class AlphaTuneApp(tk.Tk):
    def __init__(self):
        super().__init__()
        self.title("AlphaTune Suite - Dev, Build & Release Manager")
        self.geometry("960x800")
        self.configure(bg=BG_MAIN)
        self.minsize(850, 650)

        # State Variables
        self.workspace_root = tk.StringVar()
        self.current_branch = None
        self.current_commit = None
        self.app_version = "0.1.0"

        # Tab 1: Dev Options
        self.dev_sanitize_env = tk.BooleanVar(value=True)
        self.dev_clean_cargo = tk.BooleanVar(value=False)
        self.dev_verbose = tk.BooleanVar(value=False)
        self.dev_demo_mode = tk.BooleanVar(value=False)
        self.dev_custom_log = tk.StringVar(value="")

        # Tab 2: Release Options
        self.release_target = tk.StringVar(value="Full Release (AppImage + Deb + Binary)")
        self.release_output_dir = tk.StringVar()
        self.release_clean_first = tk.BooleanVar(value=False)
        self.release_open_folder_after = tk.BooleanVar(value=True)

        # Tab 3: Test Options
        self.test_package = tk.StringVar(value="Workspace (All)")
        self.test_nocapture = tk.BooleanVar(value=False)
        self.test_quiet = tk.BooleanVar(value=False)

        # Tab 4: Clean Options
        self.clean_cargo_opt = tk.BooleanVar(value=True)
        self.clean_dist_opt = tk.BooleanVar(value=True)
        self.clean_node_opt = tk.BooleanVar(value=False)

        # Tab 5: Docs Options
        self.doc_build_rust = tk.BooleanVar(value=True)
        self.doc_build_frontend = tk.BooleanVar(value=True)
        self.doc_build_user = tk.BooleanVar(value=True)

        # Process management
        self.process = None
        self.active_thread = None
        self.stop_requested = False
        self.queue = queue.Queue()

        # Tool versions state
        self.tool_versions = {
            "rustc": "Checking...",
            "cargo": "Checking...",
            "node": "Checking...",
            "npm": "Checking...",
            "tauri": "Checking...",
        }

        # UI Setup
        self.setup_styles()
        self.create_widgets()
        self.process_queue()

        # Auto-detect repository root
        self.detect_default_repo()

        # Load configuration
        self.load_config()
        self.release_output_dir.trace_add("write", self.save_config)

        # Check toolchain versions in background
        threading.Thread(target=self.detect_tool_versions, daemon=True).start()

    def detect_default_repo(self):
        """Scan upwards from script location to find AlphaTune/LibreTune root."""
        curr = os.path.dirname(os.path.abspath(__file__))
        detected_root = None
        while True:
            # Check for markers: Cargo.toml with crates or scripts/tauri-dev.sh
            if os.path.exists(os.path.join(curr, "Cargo.toml")) and os.path.exists(
                os.path.join(curr, "crates", "libretune-app")
            ):
                detected_root = curr
                break
            parent = os.path.dirname(curr)
            if parent == curr:
                break
            curr = parent

        if detected_root:
            self.workspace_root.set(detected_root)
            self.on_repo_changed()
        else:
            self.append_log(
                "[WARNING] Could not auto-detect AlphaTune repository root. Please select it manually.\n",
                "warn",
            )
            self.update_repo_status(False)

    def on_repo_changed(self, *args):
        path = self.workspace_root.get().strip()
        if not path:
            self.update_repo_status(False)
            return

        cargo_path = os.path.join(path, "Cargo.toml")
        app_dir = os.path.join(path, "crates", "libretune-app")

        if os.path.exists(cargo_path) and os.path.exists(app_dir):
            self.update_repo_status(True)
            self.current_branch = get_git_branch(path)
            self.current_commit = get_git_commit(path)
            self.update_git_labels()
            self.parse_app_version()

            # Set default release output directory if empty
            if not self.release_output_dir.get():
                self.release_output_dir.set(os.path.join(path, "releases"))
        else:
            self.update_repo_status(False)
            self.current_branch = None
            self.current_commit = None
            self.update_git_labels()

    def parse_app_version(self):
        root = self.workspace_root.get().strip()
        tauri_conf = os.path.join(
            root, "crates", "libretune-app", "src-tauri", "tauri.conf.json"
        )
        if os.path.exists(tauri_conf):
            try:
                with open(tauri_conf, "r") as f:
                    cfg = json.load(f)
                    self.app_version = cfg.get("version", "0.1.0")
                    self.version_lbl.configure(text=f"v{self.app_version}")
            except Exception:
                pass

    def update_git_labels(self):
        if self.current_branch:
            commit_text = f" ({self.current_commit})" if self.current_commit else ""
            self.branch_lbl.configure(
                text=f"🌿 Branch: {self.current_branch}{commit_text}", foreground=HIGHLIGHT
            )
        else:
            self.branch_lbl.configure(text="🌿 Branch: unknown", foreground=FG_MUTED)

    def update_repo_status(self, is_valid):
        if is_valid:
            self.repo_status_lbl.configure(
                text="✓ Valid AlphaTune Workspace", foreground=SUCCESS
            )
            self.enable_action_buttons(True)
        else:
            self.repo_status_lbl.configure(
                text="✗ Invalid Workspace (Needs Cargo.toml & crates/libretune-app)",
                foreground=ERROR,
            )
            self.enable_action_buttons(False)

    def enable_action_buttons(self, enable):
        state = tk.NORMAL if enable else tk.DISABLED
        if hasattr(self, "launch_dev_btn"):
            self.launch_dev_btn.configure(state=state)
        if hasattr(self, "launch_vite_btn"):
            self.launch_vite_btn.configure(state=state)
        if hasattr(self, "build_rel_btn"):
            self.build_rel_btn.configure(state=state)
        if hasattr(self, "run_prepush_btn"):
            self.run_prepush_btn.configure(state=state)

    def browse_repo(self):
        folder = filedialog.askdirectory(
            title="Select AlphaTune Repository Root",
            initialdir=self.workspace_root.get() or os.path.expanduser("~"),
        )
        if folder:
            self.workspace_root.set(folder)
            self.on_repo_changed()

    def browse_release_dir(self):
        folder = filedialog.askdirectory(
            title="Select Release Output Directory",
            initialdir=self.release_output_dir.get()
            or self.workspace_root.get()
            or os.path.expanduser("~"),
        )
        if folder:
            self.release_output_dir.set(folder)

    def create_new_release_folder(self):
        current = (
            self.release_output_dir.get().strip()
            or self.workspace_root.get()
            or os.path.expanduser("~")
        )
        name = simpledialog.askstring(
            "Create Folder",
            f"Enter name of new folder to create in:\n{current}",
            parent=self,
        )
        if name:
            new_path = os.path.join(current, name.strip())
            try:
                os.makedirs(new_path, exist_ok=True)
                self.release_output_dir.set(new_path)
                self.append_log(f"[INFO] Created new folder: {new_path}\n", "info")
            except Exception as e:
                messagebox.showerror("Error", f"Failed to create folder:\n{str(e)}")

    def detect_tool_versions(self):
        """Probe installed toolchains (Rust, Cargo, Node, npm, Tauri)."""
        root = self.workspace_root.get().strip() or os.getcwd()
        env = self.get_execution_env()

        def check_cmd(cmd):
            try:
                res = subprocess.run(
                    cmd,
                    cwd=root,
                    env=env,
                    capture_output=True,
                    text=True,
                    timeout=4,
                )
                if res.returncode == 0:
                    first_line = res.stdout.strip().split("\n")[0]
                    return first_line
            except Exception:
                pass
            return None

        rustc_ver = check_cmd(["rustc", "--version"])
        cargo_ver = check_cmd(["cargo", "--version"])
        node_ver = check_cmd(["node", "--version"])
        npm_ver = check_cmd(["npm", "--version"])
        tauri_ver = check_cmd(["npx", "tauri", "--version"])

        def update_labels():
            if rustc_ver:
                short_rust = rustc_ver.split()[1] if len(rustc_ver.split()) > 1 else rustc_ver
                self.tool_rust_lbl.configure(text=f"🦀 Rust: {short_rust}", foreground=SUCCESS)
            else:
                self.tool_rust_lbl.configure(text="🦀 Rust: Not Found", foreground=ERROR)

            if node_ver:
                self.tool_node_lbl.configure(text=f"🟢 Node: {node_ver}", foreground=SUCCESS)
            else:
                self.tool_node_lbl.configure(text="🟢 Node: Not Found", foreground=ERROR)

            if npm_ver:
                self.tool_npm_lbl.configure(text=f"📦 npm: v{npm_ver}", foreground=SUCCESS)
            else:
                self.tool_npm_lbl.configure(text="📦 npm: Not Found", foreground=ERROR)

            if tauri_ver:
                short_tauri = (
                    tauri_ver.replace("tauri-cli ", "").replace("Tauri CLI ", "").strip()
                )
                self.tool_tauri_lbl.configure(
                    text=f"⚡ Tauri: v{short_tauri}", foreground=SUCCESS
                )
            else:
                self.tool_tauri_lbl.configure(text="⚡ Tauri: v2.x", foreground=HIGHLIGHT)

        self.queue.put(update_labels)

    def setup_styles(self):
        self.style = ttk.Style()
        self.style.theme_use("default")

        # Global styles
        self.style.configure(
            ".",
            background=BG_MAIN,
            foreground=FG_MAIN,
            fieldbackground=BG_PANEL,
            insertcolor=FG_MAIN,
        )
        self.style.configure(
            "TLabel", background=BG_MAIN, foreground=FG_MAIN, font=("Helvetica", 10)
        )
        self.style.configure(
            "Title.TLabel",
            font=("Helvetica", 15, "bold"),
            foreground=ACCENT,
            background=BG_MAIN,
        )
        self.style.configure(
            "Sub.TLabel",
            font=("Helvetica", 11, "bold"),
            foreground=HIGHLIGHT,
            background=BG_MAIN,
        )
        self.style.configure(
            "Muted.TLabel", foreground=FG_MUTED, font=("Helvetica", 9), background=BG_MAIN
        )
        self.style.configure(
            "Badge.TLabel",
            foreground=FG_MAIN,
            background=BG_PANEL,
            font=("Helvetica", 9, "bold"),
            padding=(6, 2),
        )

        # Frames & Labelframes
        self.style.configure("TFrame", background=BG_MAIN)
        self.style.configure("Panel.TFrame", background=BG_PANEL)
        self.style.configure("Card.TFrame", background=BG_CARD)
        self.style.configure("TLabelframe", background=BG_MAIN, foreground=ACCENT)
        self.style.configure(
            "TLabelframe.Label",
            background=BG_MAIN,
            foreground=ACCENT,
            font=("Helvetica", 10, "bold"),
        )

        # Comboboxes
        self.style.configure(
            "TCombobox",
            fieldbackground=BG_PANEL,
            background=BG_PANEL,
            foreground=FG_MAIN,
            arrowcolor=ACCENT,
        )
        self.style.map(
            "TCombobox",
            fieldbackground=[("readonly", BG_PANEL)],
            foreground=[("readonly", FG_MAIN)],
            selectbackground=[("readonly", ACCENT)],
            selectforeground=[("readonly", BG_MAIN)],
        )

        # Buttons
        self.style.configure(
            "TButton",
            background=BG_PANEL,
            foreground=FG_MAIN,
            borderwidth=0,
            relief="flat",
            font=("Helvetica", 10, "bold"),
            padding=6,
        )
        self.style.map(
            "TButton",
            background=[("active", ACCENT), ("pressed", BG_MAIN)],
            foreground=[("active", BG_MAIN), ("pressed", FG_MAIN)],
        )

        self.style.configure(
            "Accent.TButton",
            background=ACCENT,
            foreground=BG_MAIN,
            borderwidth=0,
            font=("Helvetica", 10, "bold"),
            padding=8,
        )
        self.style.map(
            "Accent.TButton",
            background=[("active", ACCENT_HOVER), ("pressed", BG_MAIN)],
            foreground=[("active", BG_MAIN), ("pressed", FG_MAIN)],
        )

        self.style.configure(
            "Warn.TButton",
            background=WARNING,
            foreground=BG_MAIN,
            borderwidth=0,
            font=("Helvetica", 10, "bold"),
            padding=6,
        )
        self.style.map(
            "Warn.TButton",
            background=[("active", "#ffc09f"), ("pressed", BG_MAIN)],
            foreground=[("active", BG_MAIN), ("pressed", FG_MAIN)],
        )

        self.style.configure(
            "Success.TButton",
            background=SUCCESS,
            foreground=BG_MAIN,
            borderwidth=0,
            font=("Helvetica", 10, "bold"),
            padding=6,
        )
        self.style.map(
            "Success.TButton",
            background=[("active", "#c3f3bd"), ("pressed", BG_MAIN)],
            foreground=[("active", BG_MAIN), ("pressed", FG_MAIN)],
        )

        # Notebook tabs
        self.style.configure("TNotebook", background=BG_MAIN, borderwidth=0)
        self.style.configure(
            "TNotebook.Tab",
            background=BG_PANEL,
            foreground=FG_MAIN,
            padding=[14, 7],
            font=("Helvetica", 10, "bold"),
        )
        self.style.map(
            "TNotebook.Tab",
            background=[("selected", ACCENT), ("active", BG_CARD)],
            foreground=[("selected", BG_MAIN), ("active", HIGHLIGHT)],
        )

        # Entry
        self.style.configure(
            "TEntry", fieldbackground=BG_PANEL, foreground=FG_MAIN, insertcolor=FG_MAIN
        )

    def create_widgets(self):
        main_frame = ttk.Frame(self, padding=16)
        main_frame.pack(fill=tk.BOTH, expand=True)

        # --- 1. HEADER SECTION ---
        header_frame = ttk.Frame(main_frame)
        header_frame.pack(fill=tk.X, pady=(0, 8))

        title_box = ttk.Frame(header_frame)
        title_box.pack(side=tk.LEFT)

        ttk.Label(
            title_box, text="⚡ AlphaTune Dev & Build Suite", style="Title.TLabel"
        ).pack(side=tk.LEFT)

        self.version_lbl = ttk.Label(
            title_box,
            text=f"v{self.app_version}",
            style="Badge.TLabel",
            foreground=HIGHLIGHT,
        )
        self.version_lbl.pack(side=tk.LEFT, padx=(10, 0))

        ttk.Label(
            header_frame,
            text="Speeduino / rusEFI / epicEFI ECU Tuning Platform",
            style="Muted.TLabel",
        ).pack(side=tk.RIGHT, pady=(5, 0))

        # --- 2. REPOSITORY & TOOLCHAIN INFO BAR ---
        top_card = ttk.Frame(main_frame, style="Panel.TFrame", padding=10)
        top_card.pack(fill=tk.X, pady=(0, 10))

        # Row 1: Workspace root path & browse
        repo_row = ttk.Frame(top_card, style="Panel.TFrame")
        repo_row.pack(fill=tk.X)
        repo_row.columnconfigure(1, weight=1)

        ttk.Label(
            repo_row,
            text="Workspace Root: ",
            font=("Helvetica", 10, "bold"),
            background=BG_PANEL,
        ).grid(row=0, column=0, sticky=tk.W, pady=2)
        repo_entry = ttk.Entry(repo_row, textvariable=self.workspace_root)
        repo_entry.grid(row=0, column=1, sticky=tk.EW, padx=6, pady=2)
        self.workspace_root.trace_add("write", self.on_repo_changed)

        ttk.Button(repo_row, text="Browse...", command=self.browse_repo).grid(
            row=0, column=2, padx=(2, 4), pady=2
        )
        ttk.Button(
            repo_row, text="Refresh", command=lambda: self.on_repo_changed()
        ).grid(row=0, column=3, pady=2)

        # Row 2: Status & Toolchain Badges
        status_row = ttk.Frame(top_card, style="Panel.TFrame")
        status_row.pack(fill=tk.X, pady=(6, 0))

        self.repo_status_lbl = ttk.Label(
            status_row,
            text="Checking workspace...",
            font=("Helvetica", 9, "bold"),
            background=BG_PANEL,
        )
        self.repo_status_lbl.pack(side=tk.LEFT)

        self.branch_lbl = ttk.Label(
            status_row,
            text="🌿 Branch: unknown",
            font=("Helvetica", 9, "bold"),
            background=BG_PANEL,
        )
        self.branch_lbl.pack(side=tk.LEFT, padx=(16, 0))

        # Badges on right
        tools_box = ttk.Frame(status_row, style="Panel.TFrame")
        tools_box.pack(side=tk.RIGHT)

        self.tool_rust_lbl = ttk.Label(
            tools_box,
            text="🦀 Rust: ...",
            font=("Helvetica", 8, "bold"),
            background=BG_PANEL,
            foreground=FG_MUTED,
        )
        self.tool_rust_lbl.pack(side=tk.LEFT, padx=4)

        self.tool_node_lbl = ttk.Label(
            tools_box,
            text="🟢 Node: ...",
            font=("Helvetica", 8, "bold"),
            background=BG_PANEL,
            foreground=FG_MUTED,
        )
        self.tool_node_lbl.pack(side=tk.LEFT, padx=4)

        self.tool_npm_lbl = ttk.Label(
            tools_box,
            text="📦 npm: ...",
            font=("Helvetica", 8, "bold"),
            background=BG_PANEL,
            foreground=FG_MUTED,
        )
        self.tool_npm_lbl.pack(side=tk.LEFT, padx=4)

        self.tool_tauri_lbl = ttk.Label(
            tools_box,
            text="⚡ Tauri: ...",
            font=("Helvetica", 8, "bold"),
            background=BG_PANEL,
            foreground=FG_MUTED,
        )
        self.tool_tauri_lbl.pack(side=tk.LEFT, padx=4)

        # --- 3. NOTEBOOK TABS ---
        self.notebook = ttk.Notebook(main_frame)
        self.notebook.pack(fill=tk.X, pady=(0, 8))

        self.create_dev_tab()
        self.create_release_tab()
        self.create_test_tab()
        self.create_maintenance_tab()
        self.create_docs_tab()

        # --- 4. OPERATION CONSOLE / LOGS SECTION ---
        log_header = ttk.Frame(main_frame)
        log_header.pack(fill=tk.X, pady=(6, 4))

        ttk.Label(
            log_header,
            text="Operation Console Output",
            font=("Helvetica", 10, "bold"),
        ).pack(side=tk.LEFT)

        self.status_var = tk.StringVar(value="Ready")
        self.status_lbl = ttk.Label(
            log_header,
            textvariable=self.status_var,
            font=("Helvetica", 9, "bold"),
            foreground=SUCCESS,
        )
        self.status_lbl.pack(side=tk.RIGHT)

        # Log Text Box
        self.log_text = tk.Text(
            main_frame,
            bg=BG_PANEL,
            fg=FG_MAIN,
            insertbackground=FG_MAIN,
            relief="flat",
            font=("Courier New", 9),
            height=12,
        )
        self.log_text.pack(fill=tk.BOTH, expand=True)

        scrollbar = ttk.Scrollbar(self.log_text, command=self.log_text.yview)
        scrollbar.pack(side=tk.RIGHT, fill=tk.Y)
        self.log_text.configure(yscrollcommand=scrollbar.set)

        # Color tags
        self.log_text.tag_config("stdout", foreground=FG_MAIN)
        self.log_text.tag_config("stderr", foreground=ERROR)
        self.log_text.tag_config("info", foreground=HIGHLIGHT)
        self.log_text.tag_config("success", foreground=SUCCESS)
        self.log_text.tag_config("warn", foreground=WARNING)
        self.log_text.tag_config("cmd", foreground=ACCENT)

        # Bottom Action Bar
        bottom_bar = ttk.Frame(main_frame)
        bottom_bar.pack(fill=tk.X, pady=(8, 0))

        self.cancel_btn = ttk.Button(
            bottom_bar,
            text="⏹ Cancel Active Action",
            style="Warn.TButton",
            state=tk.DISABLED,
            command=self.cancel_active_process,
        )
        self.cancel_btn.pack(side=tk.LEFT, padx=(0, 8))

        ttk.Button(
            bottom_bar, text="🧹 Clear Logs", command=lambda: self.log_text.delete("1.0", tk.END)
        ).pack(side=tk.LEFT, padx=4)

        ttk.Button(
            bottom_bar, text="💾 Save Log...", command=self.save_log_to_file
        ).pack(side=tk.LEFT, padx=4)

        ttk.Button(
            bottom_bar, text="⚠️ View Error Summary", command=self.show_last_error_summary
        ).pack(side=tk.LEFT, padx=4)

        ttk.Button(
            bottom_bar, text="📁 Open Workspace", command=lambda: open_in_file_manager(self.workspace_root.get())
        ).pack(side=tk.RIGHT)

    # -------------------------------------------------------------
    # TAB 1: 🚀 DEV & RUNNER
    # -------------------------------------------------------------
    def create_dev_tab(self):
        tab = ttk.Frame(self.notebook, padding=12)
        self.notebook.add(tab, text=" 🚀 Dev & Runner ")
        tab.columnconfigure(0, weight=1)
        tab.columnconfigure(1, weight=1)

        # Left Card: Tauri Desktop Dev App
        tauri_panel = ttk.LabelFrame(
            tab, text=" 🖥️ Tauri Desktop Live Server (Hot Reload) ", padding=10
        )
        tauri_panel.grid(row=0, column=0, sticky=tk.NSEW, padx=(0, 6))

        ttk.Label(
            tauri_panel,
            text="Launches Tauri desktop app (Rust backend + React frontend) with hot-reload.",
            style="Muted.TLabel",
            wraplength=380,
        ).pack(anchor=tk.W, pady=(0, 8))

        # Checkboxes
        self._create_checkbutton(
            tauri_panel,
            "Sanitize Snap environment (prevents WebKitGTK crash on Linux)",
            self.dev_sanitize_env,
        ).pack(anchor=tk.W, pady=2)

        self._create_checkbutton(
            tauri_panel,
            "Clean cargo build cache before starting (--clean)",
            self.dev_clean_cargo,
        ).pack(anchor=tk.W, pady=2)

        self._create_checkbutton(
            tauri_panel,
            "Verbose output from Tauri / npm (--verbose)",
            self.dev_verbose,
        ).pack(anchor=tk.W, pady=2)

        btn_row = ttk.Frame(tauri_panel)
        btn_row.pack(fill=tk.X, pady=(12, 0))

        self.launch_dev_btn = ttk.Button(
            btn_row,
            text="🚀 Launch Tauri Dev Server",
            style="Accent.TButton",
            command=self.launch_tauri_dev,
        )
        self.launch_dev_btn.pack(side=tk.LEFT, padx=(0, 8))

        ttk.Button(
            btn_row,
            text="⚡ Launch in Demo Mode",
            command=lambda: self.launch_tauri_dev(demo=True),
        ).pack(side=tk.LEFT)

        # Right Card: Frontend Web Dev (Vite Only)
        vite_panel = ttk.LabelFrame(
            tab, text=" 🌐 React / Vite Frontend Only (Web Browser) ", padding=10
        )
        vite_panel.grid(row=0, column=1, sticky=tk.NSEW, padx=(6, 0))

        ttk.Label(
            vite_panel,
            text="Starts the Vite web development server on http://localhost:1420 for fast UI/CSS testing in Chrome/Firefox.",
            style="Muted.TLabel",
            wraplength=380,
        ).pack(anchor=tk.W, pady=(0, 10))

        ttk.Label(
            vite_panel,
            text="Runs: npm run dev (in crates/libretune-app)",
            font=("Courier New", 9),
            foreground=HIGHLIGHT,
        ).pack(anchor=tk.W, pady=(0, 12))

        vite_btn_row = ttk.Frame(vite_panel)
        vite_btn_row.pack(fill=tk.X, pady=(8, 0))

        self.launch_vite_btn = ttk.Button(
            vite_btn_row,
            text="🌐 Start Vite Dev Server",
            command=self.launch_vite_frontend,
        )
        self.launch_vite_btn.pack(side=tk.LEFT, padx=(0, 8))

        ttk.Button(
            vite_btn_row,
            text="🔗 Open http://localhost:1420",
            command=lambda: webbrowser.open("http://localhost:1420"),
        ).pack(side=tk.LEFT)

    # -------------------------------------------------------------
    # TAB 2: 📦 BUILD & RELEASE
    # -------------------------------------------------------------
    def create_release_tab(self):
        tab = ttk.Frame(self.notebook, padding=12)
        self.notebook.add(tab, text=" 📦 Build & Release ")
        tab.columnconfigure(1, weight=1)

        # Target Selector
        ttk.Label(
            tab, text="Package Target:", font=("Helvetica", 10, "bold")
        ).grid(row=0, column=0, sticky=tk.W, pady=6)

        targets = [
            "Full Release (AppImage + Deb + Binary)",
            "Linux AppImage (.AppImage)",
            "Debian Package (.deb)",
            "RPM Package (.rpm)",
            "Raw Release Binary (libretune-app)",
        ]
        self.release_combo = ttk.Combobox(
            tab, textvariable=self.release_target, values=targets, state="readonly", width=38
        )
        self.release_combo.grid(row=0, column=1, sticky=tk.W, padx=6, pady=6)

        # Output directory
        ttk.Label(
            tab, text="Output Directory:", font=("Helvetica", 10, "bold")
        ).grid(row=1, column=0, sticky=tk.W, pady=6)

        dest_frame = ttk.Frame(tab)
        dest_frame.grid(row=1, column=1, sticky=tk.EW, padx=6, pady=6)
        dest_frame.columnconfigure(0, weight=1)

        ttk.Entry(dest_frame, textvariable=self.release_output_dir).grid(
            row=0, column=0, sticky=tk.EW
        )
        ttk.Button(dest_frame, text="Browse...", command=self.browse_release_dir).grid(
            row=0, column=1, padx=(6, 4)
        )
        ttk.Button(
            dest_frame, text="New Folder...", command=self.create_new_release_folder
        ).grid(row=0, column=2)

        # Options
        opt_frame = ttk.Frame(tab)
        opt_frame.grid(row=2, column=1, sticky=tk.W, padx=6, pady=4)

        self._create_checkbutton(
            opt_frame,
            "Clean releases output directory before build (--clean)",
            self.release_clean_first,
        ).pack(anchor=tk.W, pady=2)

        self._create_checkbutton(
            opt_frame,
            "Open releases destination folder automatically upon completion",
            self.release_open_folder_after,
        ).pack(anchor=tk.W, pady=2)

        # Action Buttons
        btn_frame = ttk.Frame(tab)
        btn_frame.grid(row=3, column=1, sticky=tk.W, padx=6, pady=(12, 4))

        self.build_rel_btn = ttk.Button(
            btn_frame,
            text="📦 Build Release Binaries",
            style="Accent.TButton",
            command=self.build_release_package,
        )
        self.build_rel_btn.pack(side=tk.LEFT, padx=(0, 8))

        ttk.Button(
            btn_frame,
            text="▶️ Launch Built Release Binary / AppImage",
            command=self.launch_built_release,
        ).pack(side=tk.LEFT, padx=(0, 8))

        ttk.Button(
            btn_frame,
            text="📂 Open Output Folder",
            command=lambda: open_in_file_manager(
                self.release_output_dir.get()
                or os.path.join(self.workspace_root.get(), "releases")
            ),
        ).pack(side=tk.LEFT)

    # -------------------------------------------------------------
    # TAB 3: 🧪 TEST & CI (PRE-PUSH)
    # -------------------------------------------------------------
    def create_test_tab(self):
        tab = ttk.Frame(self.notebook, padding=12)
        self.notebook.add(tab, text=" 🧪 Test & CI Suite ")
        tab.columnconfigure(0, weight=1)
        tab.columnconfigure(1, weight=1)

        # Left Column: Full CI / Pre-push
        ci_panel = ttk.LabelFrame(
            tab, text=" 🚀 Complete CI & Pre-Push Validation ", padding=10
        )
        ci_panel.grid(row=0, column=0, sticky=tk.NSEW, padx=(0, 6))

        ttk.Label(
            ci_panel,
            text="Mirrors the full GitHub Actions CI pipeline locally:\n"
            "• Cargo build (all workspace)\n"
            "• Rust unit tests & build_info test\n"
            "• Clippy linter check\n"
            "• npm ci & TypeScript typecheck\n"
            "• Vite frontend build\n"
            "• Vitest frontend tests\n"
            "• Cargo fmt check",
            style="Muted.TLabel",
            justify=tk.LEFT,
        ).pack(anchor=tk.W, pady=(0, 10))

        self.run_prepush_btn = ttk.Button(
            ci_panel,
            text="🚀 Run Full Pre-Push CI Suite",
            style="Accent.TButton",
            command=self.run_pre_push_suite,
        )
        self.run_prepush_btn.pack(anchor=tk.W, pady=(0, 8))

        ttk.Button(
            ci_panel,
            text="🪝 Install Git Pre-Push Hook",
            command=self.install_prepush_hook,
        ).pack(anchor=tk.W)

        # Right Column: Targeted Runners
        sub_panel = ttk.LabelFrame(
            tab, text=" 🎯 Targeted Unit Tests & Linters ", padding=10
        )
        sub_panel.grid(row=0, column=1, sticky=tk.NSEW, padx=(6, 0))

        # Rust Tests
        ttk.Label(
            sub_panel, text="Rust Backend Tests:", font=("Helvetica", 9, "bold")
        ).pack(anchor=tk.W, pady=(0, 2))

        rust_row = ttk.Frame(sub_panel)
        rust_row.pack(fill=tk.X, pady=(0, 8))

        ttk.Combobox(
            rust_row,
            textvariable=self.test_package,
            values=["Workspace (All)", "libretune-core", "libretune-app"],
            state="readonly",
            width=18,
        ).pack(side=tk.LEFT, padx=(0, 6))

        ttk.Button(
            rust_row, text="🦀 Run Cargo Test", command=self.run_cargo_tests
        ).pack(side=tk.LEFT)

        # Frontend Tests
        ttk.Label(
            sub_panel, text="Frontend Tests & Typecheck:", font=("Helvetica", 9, "bold")
        ).pack(anchor=tk.W, pady=(4, 2))

        fe_row = ttk.Frame(sub_panel)
        fe_row.pack(fill=tk.X, pady=(0, 8))

        ttk.Button(
            fe_row, text="🎨 Vitest Tests", command=self.run_vitest_tests
        ).pack(side=tk.LEFT, padx=(0, 6))

        ttk.Button(
            fe_row, text="📊 Vitest Coverage", command=self.run_vitest_coverage
        ).pack(side=tk.LEFT, padx=(0, 6))

        ttk.Button(
            fe_row, text="📝 TypeScript Check", command=self.run_typecheck
        ).pack(side=tk.LEFT)

        # Linters & Format
        ttk.Label(
            sub_panel, text="Code Quality & Formatters:", font=("Helvetica", 9, "bold")
        ).pack(anchor=tk.W, pady=(4, 2))

        lint_row = ttk.Frame(sub_panel)
        lint_row.pack(fill=tk.X)

        ttk.Button(
            lint_row, text="🔍 Clippy Linter", command=self.run_clippy
        ).pack(side=tk.LEFT, padx=(0, 6))

        ttk.Button(
            lint_row, text="🔧 Clippy Auto-Fix", command=self.run_clippy_fix
        ).pack(side=tk.LEFT, padx=(0, 6))

        ttk.Button(
            lint_row, text="✨ Cargo Format", command=self.run_cargo_fmt
        ).pack(side=tk.LEFT)

    # -------------------------------------------------------------
    # TAB 4: 🛠️ SETUP & MAINTENANCE
    # -------------------------------------------------------------
    def create_maintenance_tab(self):
        tab = ttk.Frame(self.notebook, padding=12)
        self.notebook.add(tab, text=" 🛠️ Setup & Maintenance ")
        tab.columnconfigure(0, weight=1)
        tab.columnconfigure(1, weight=1)

        # Left Card: Environment Setup
        env_panel = ttk.LabelFrame(
            tab, text=" ⚙️ Environment Setup & Inspector ", padding=10
        )
        env_panel.grid(row=0, column=0, sticky=tk.NSEW, padx=(0, 6))

        ttk.Label(
            env_panel,
            text="Inspect environment variables, verify tools, and manage dependencies.",
            style="Muted.TLabel",
        ).pack(anchor=tk.W, pady=(0, 8))

        ttk.Button(
            env_panel,
            text="🔍 Inspect Sanitized Environment",
            command=self.run_sanitized_inspect,
        ).pack(anchor=tk.W, pady=3)

        ttk.Button(
            env_panel,
            text="📦 Install / Update NPM Dependencies",
            command=self.run_npm_install,
        ).pack(anchor=tk.W, pady=3)

        ttk.Button(
            env_panel,
            text="⚡ Run 1-Click Setup Dev Environment",
            command=self.run_setup_dev,
        ).pack(anchor=tk.W, pady=3)

        # Right Card: Cleanup & Cache
        clean_panel = ttk.LabelFrame(
            tab, text=" 🧹 Clean Build Artifacts & Caches ", padding=10
        )
        clean_panel.grid(row=0, column=1, sticky=tk.NSEW, padx=(6, 0))

        ttk.Label(
            clean_panel,
            text="Select items to remove to free disk space or perform a fresh build:",
            style="Muted.TLabel",
        ).pack(anchor=tk.W, pady=(0, 6))

        self._create_checkbutton(
            clean_panel,
            "Rust build artifacts (target/ directory)",
            self.clean_cargo_opt,
        ).pack(anchor=tk.W, pady=2)

        self._create_checkbutton(
            clean_panel,
            "Frontend dist output (crates/libretune-app/dist/)",
            self.clean_dist_opt,
        ).pack(anchor=tk.W, pady=2)

        self._create_checkbutton(
            clean_panel,
            "Node modules (crates/libretune-app/node_modules/)",
            self.clean_node_opt,
        ).pack(anchor=tk.W, pady=2)

        btn_row = ttk.Frame(clean_panel)
        btn_row.pack(fill=tk.X, pady=(10, 0))

        ttk.Button(
            btn_row,
            text="🧹 Clean Selected Artifacts",
            style="Warn.TButton",
            command=self.run_dev_clean,
        ).pack(side=tk.LEFT, padx=(0, 8))

        ttk.Button(
            btn_row,
            text="🔥 Full Cargo Clean",
            command=self.run_cargo_clean_only,
        ).pack(side=tk.LEFT)

    # -------------------------------------------------------------
    # TAB 5: 📚 DOCUMENTATION
    # -------------------------------------------------------------
    def create_docs_tab(self):
        tab = ttk.Frame(self.notebook, padding=12)
        self.notebook.add(tab, text=" 📚 Documentation ")
        tab.columnconfigure(0, weight=1)
        tab.columnconfigure(1, weight=1)

        doc_build_panel = ttk.LabelFrame(
            tab, text=" 📖 Documentation Generators ", padding=10
        )
        doc_build_panel.grid(row=0, column=0, sticky=tk.NSEW, padx=(0, 6))

        self._create_checkbutton(
            doc_build_panel,
            "User Manual (mdBook) -> docs/book/",
            self.doc_build_user,
        ).pack(anchor=tk.W, pady=2)

        self._create_checkbutton(
            doc_build_panel,
            "Rust API Docs (cargo doc) -> target/doc/libretune_core/",
            self.doc_build_rust,
        ).pack(anchor=tk.W, pady=2)

        self._create_checkbutton(
            doc_build_panel,
            "TypeScript / React Docs (typedoc) -> docs/api/",
            self.doc_build_frontend,
        ).pack(anchor=tk.W, pady=2)

        ttk.Button(
            doc_build_panel,
            text="📖 Build Selected Documentation",
            style="Accent.TButton",
            command=self.build_documentation,
        ).pack(anchor=tk.W, pady=(10, 4))

        doc_view_panel = ttk.LabelFrame(
            tab, text=" 🌐 View & Serve Documentation ", padding=10
        )
        doc_view_panel.grid(row=0, column=1, sticky=tk.NSEW, padx=(6, 0))

        ttk.Button(
            doc_view_panel,
            text="🌐 Serve User Manual Local Server",
            command=self.serve_user_manual,
        ).pack(anchor=tk.W, pady=3)

        ttk.Button(
            doc_view_panel,
            text="🦀 Open Rust API Docs in Browser",
            command=self.open_rust_docs,
        ).pack(anchor=tk.W, pady=3)

        ttk.Button(
            doc_view_panel,
            text="🔄 Sync User Manual Markdown",
            command=self.sync_user_manual,
        ).pack(anchor=tk.W, pady=3)

    def _create_checkbutton(self, parent, text, var):
        return tk.Checkbutton(
            parent,
            text=text,
            variable=var,
            bg=BG_MAIN,
            fg=FG_MAIN,
            selectcolor=BG_PANEL,
            activebackground=BG_MAIN,
            activeforeground=ACCENT,
            relief="flat",
            borderwidth=0,
            highlightthickness=0,
            font=("Helvetica", 10),
        )

    # -------------------------------------------------------------
    # LOGGING & QUEUE PROCESSING
    # -------------------------------------------------------------
    def process_queue(self):
        while True:
            try:
                cb = self.queue.get_nowait()
            except queue.Empty:
                break
            try:
                cb()
            except Exception as e:
                print(f"Error in queue callback: {e}", file=sys.stderr)
        self.after(100, self.process_queue)

    def append_log(self, text, tag="stdout"):
        if threading.current_thread() is threading.main_thread():
            self.log_text.insert(tk.END, text, tag)
            self.log_text.see(tk.END)
        else:
            self.queue.put(lambda: self._append_log_thread(text, tag))

    def _append_log_thread(self, text, tag):
        self.log_text.insert(tk.END, text, tag)
        self.log_text.see(tk.END)

    def set_running_state(self, is_running, status_text="Working..."):
        def update():
            self.cancel_btn.configure(state=tk.NORMAL if is_running else tk.DISABLED)
            self.enable_action_buttons(not is_running)
            self.status_var.set(status_text)
            if is_running:
                self.status_lbl.configure(foreground=ACCENT)
            elif status_text == "Success":
                self.status_lbl.configure(foreground=SUCCESS)
            elif status_text in ("Error", "Failed"):
                self.status_lbl.configure(foreground=ERROR)
            elif status_text == "Cancelled":
                self.status_lbl.configure(foreground=WARNING)
            else:
                self.status_lbl.configure(foreground=FG_MAIN)

        if threading.current_thread() is threading.main_thread():
            update()
        else:
            self.queue.put(update)

    def cancel_active_process(self):
        if self.process:
            self.stop_requested = True
            self.append_log("\n[INFO] Terminating active process hierarchy...\n", "warn")
            try:
                if sys.platform.startswith("linux") or sys.platform == "darwin":
                    os.killpg(os.getpgid(self.process.pid), signal.SIGTERM)
                else:
                    self.process.terminate()
            except Exception as e:
                self.append_log(f"[WARNING] Kill error: {e}\n", "warn")

    def get_execution_env(self):
        """Construct sanitized execution environment including cargo and nvm in PATH."""
        env = os.environ.copy()

        extra_paths = [
            os.path.expanduser("~/.cargo/bin"),
            os.path.expanduser("~/.local/bin"),
            "/usr/local/bin",
            "/usr/bin",
            "/bin",
        ]

        # Check NVM
        nvm_dir = env.get("NVM_DIR", os.path.expanduser("~/.nvm"))
        if os.path.isdir(os.path.join(nvm_dir, "versions", "node")):
            try:
                node_vers = os.listdir(os.path.join(nvm_dir, "versions", "node"))
                if node_vers:
                    node_vers.sort()
                    latest_node = node_vers[-1]
                    extra_paths.insert(
                        0, os.path.join(nvm_dir, "versions", "node", latest_node, "bin")
                    )
            except Exception:
                pass

        env["PATH"] = os.pathsep.join(extra_paths) + os.pathsep + env.get("PATH", "")
        return env

    def run_logged_process(self, cmd, cwd=None, env=None, trackable=True):
        root = self.workspace_root.get().strip() or os.getcwd()
        work_dir = cwd or root
        proc_env = env or self.get_execution_env()

        self.append_log(f"> {' '.join(cmd)}\n", "cmd")
        self.append_log(f"[CWD: {work_dir}]\n", "info")

        lines = []
        try:
            preexec = os.setsid if hasattr(os, "setsid") else None
            proc = subprocess.Popen(
                cmd,
                cwd=work_dir,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                env=proc_env,
                preexec_fn=preexec,
            )
            if trackable:
                self.process = proc

            while True:
                line = proc.stdout.readline()
                if not line:
                    break
                if self.stop_requested:
                    break
                self.append_log(line)
                lines.append(line)

            proc.wait()
            if trackable:
                self.process = None

            return proc.returncode, lines
        except Exception as e:
            self.append_log(f"[ERROR] Process execution failed: {e}\n", "stderr")
            if trackable:
                self.process = None
            return -1, lines

    def write_error_summary(self, lines, step_label):
        error_lines = [l for l in lines if ERROR_PATTERN.search(l)]
        if not error_lines:
            error_lines = lines[-40:] if lines else ["No output captured."]
        summary = f"=== AlphaTune Build / Command Error ({step_label}) ===\n" + "".join(
            error_lines
        )
        try:
            with open(ERROR_LOG_FILE, "w") as f:
                f.write(summary)
            self.append_log(
                f"\n[ERROR SUMMARY] Filtered errors saved to: {ERROR_LOG_FILE}\n",
                "stderr",
            )
        except Exception:
            pass

    def show_last_error_summary(self):
        if os.path.exists(ERROR_LOG_FILE):
            try:
                with open(ERROR_LOG_FILE, "r") as f:
                    content = f.read()
                top = tk.Toplevel(self)
                top.title("AlphaTune - Last Error Summary")
                top.geometry("700x500")
                top.configure(bg=BG_MAIN)

                txt = tk.Text(
                    top,
                    bg=BG_PANEL,
                    fg=ERROR,
                    insertbackground=FG_MAIN,
                    relief="flat",
                    font=("Courier New", 9),
                )
                txt.pack(fill=tk.BOTH, expand=True, padx=10, pady=10)
                txt.insert(tk.END, content)
                txt.configure(state="disabled")
            except Exception as e:
                messagebox.showerror("Error", f"Failed to open error log: {e}")
        else:
            messagebox.showinfo(
                "Info", "No recent error summary file found (no failed actions yet)."
            )

    def save_log_to_file(self):
        content = self.log_text.get("1.0", tk.END)
        filename = filedialog.asksaveasfilename(
            title="Save Console Log",
            defaultextension=".log",
            filetypes=[("Log files", "*.log"), ("Text files", "*.txt"), ("All files", "*.*")],
        )
        if filename:
            try:
                with open(filename, "w") as f:
                    f.write(content)
                messagebox.showinfo("Saved", f"Log saved to:\n{filename}")
            except Exception as e:
                messagebox.showerror("Error", f"Could not save log: {e}")

    # -------------------------------------------------------------
    # ACTION IMPLEMENTATIONS
    # -------------------------------------------------------------
    def launch_tauri_dev(self, demo=False):
        root = self.workspace_root.get().strip()
        if not root or not os.path.exists(os.path.join(root, "Cargo.toml")):
            messagebox.showerror("Error", "Please select a valid AlphaTune repository root.")
            return

        def worker():
            self.stop_requested = False
            self.set_running_state(True, "Running Tauri Dev...")
            self.append_log("\n--- Starting AlphaTune Tauri Dev Server ---\n", "info")

            script_path = os.path.join(root, "scripts", "tauri-dev.sh")
            if os.path.exists(script_path):
                cmd = ["bash", script_path]
                if not self.dev_sanitize_env.get():
                    cmd.append("--no-sanitize")
                if self.dev_clean_cargo.get():
                    cmd.append("--clean")
                if self.dev_verbose.get():
                    cmd.append("--verbose")
            else:
                app_dir = os.path.join(root, "crates", "libretune-app")
                cmd = ["npm", "run", "tauri", "dev"]

            rc, lines = self.run_logged_process(cmd, cwd=root)
            if self.stop_requested:
                self.set_running_state(False, "Cancelled")
            elif rc == 0:
                self.append_log("\n✨ Tauri Dev process completed.\n", "success")
                self.set_running_state(False, "Ready")
            else:
                self.append_log(f"\n❌ Tauri Dev exited with code {rc}\n", "stderr")
                self.write_error_summary(lines, "Tauri Dev")
                self.set_running_state(False, "Error")

        threading.Thread(target=worker, daemon=True).start()

    def launch_vite_frontend(self):
        root = self.workspace_root.get().strip()
        app_dir = os.path.join(root, "crates", "libretune-app")

        def worker():
            self.stop_requested = False
            self.set_running_state(True, "Running Vite Dev Server...")
            self.append_log("\n--- Starting Vite React Frontend (Port 1420) ---\n", "info")

            cmd = ["npm", "run", "dev"]
            rc, lines = self.run_logged_process(cmd, cwd=app_dir)
            if self.stop_requested:
                self.set_running_state(False, "Cancelled")
            elif rc == 0:
                self.set_running_state(False, "Ready")
            else:
                self.write_error_summary(lines, "Vite Frontend Dev")
                self.set_running_state(False, "Error")

        threading.Thread(target=worker, daemon=True).start()

    def build_release_package(self):
        root = self.workspace_root.get().strip()
        if not root:
            messagebox.showerror("Error", "Please select a valid AlphaTune repository root.")
            return

        target = self.release_target.get()
        out_dir = self.release_output_dir.get().strip() or os.path.join(root, "releases")
        clean_first = self.release_clean_first.get()
        open_after = self.release_open_folder_after.get()

        def worker():
            self.stop_requested = False
            self.set_running_state(True, f"Building Release ({target})...")
            self.append_log(f"\n--- Starting Release Build for {target} ---\n", "info")
            self.append_log(f"Destination: {out_dir}\n", "info")

            script_path = os.path.join(root, "scripts", "build-release.sh")
            app_dir = os.path.join(root, "crates", "libretune-app")

            # Determine command
            if target.startswith("Full Release") and os.path.exists(script_path):
                cmd = ["bash", script_path]
                if clean_first:
                    cmd.append("--clean")
                rc, lines = self.run_logged_process(cmd, cwd=root)
            elif "AppImage" in target:
                cmd = ["npx", "tauri", "build", "--bundles", "appimage"]
                rc, lines = self.run_logged_process(cmd, cwd=app_dir)
            elif "Debian" in target:
                cmd = ["npx", "tauri", "build", "--bundles", "deb"]
                rc, lines = self.run_logged_process(cmd, cwd=app_dir)
            elif "RPM" in target:
                cmd = ["npx", "tauri", "build", "--bundles", "rpm"]
                rc, lines = self.run_logged_process(cmd, cwd=app_dir)
            elif "Raw Release" in target:
                cmd = ["cargo", "build", "--release", "--package", "libretune-app"]
                rc, lines = self.run_logged_process(cmd, cwd=root)
            else:
                cmd = ["bash", script_path]
                rc, lines = self.run_logged_process(cmd, cwd=root)

            if self.stop_requested:
                self.set_running_state(False, "Cancelled")
                return

            if rc == 0:
                self.append_log("\n✨ RELEASE BUILD SUCCESSFUL!\n", "success")
                self.set_running_state(False, "Success")
                if open_after:
                    open_in_file_manager(out_dir)
            else:
                self.append_log(f"\n❌ Build failed with exit code {rc}\n", "stderr")
                self.write_error_summary(lines, "Release Build")
                self.set_running_state(False, "Error")

        threading.Thread(target=worker, daemon=True).start()

    def launch_built_release(self):
        root = self.workspace_root.get().strip()
        candidates = [
            os.path.join(root, "releases", "linux"),
            os.path.join(root, "releases"),
            os.path.join(root, "target", "release"),
            os.path.join(root, "target", "release", "bundle", "appimage"),
        ]

        found_binary = None
        for d in candidates:
            if not os.path.exists(d):
                continue
            for f in os.listdir(d):
                if f.endswith(".AppImage") and os.path.isfile(os.path.join(d, f)):
                    found_binary = os.path.join(d, f)
                    break
            if found_binary:
                break
            raw_bin = os.path.join(d, "libretune-app")
            if os.path.exists(raw_bin) and os.path.isfile(raw_bin):
                found_binary = raw_bin
                break

        if found_binary:
            try:
                os.chmod(found_binary, 0o755)
                self.append_log(f"[INFO] Launching built release: {found_binary}\n", "info")
                subprocess.Popen([found_binary])
            except Exception as e:
                messagebox.showerror("Error", f"Failed to launch binary:\n{e}")
        else:
            messagebox.showwarning(
                "Not Found",
                "No built binary or AppImage found. Please run 'Build Release' first.",
            )

    def run_pre_push_suite(self):
        root = self.workspace_root.get().strip()
        script_path = os.path.join(root, "scripts", "pre-push.sh")
        if not os.path.exists(script_path):
            messagebox.showerror("Error", f"pre-push.sh not found at {script_path}")
            return

        def worker():
            self.stop_requested = False
            self.set_running_state(True, "Running Pre-Push CI...")
            self.append_log("\n--- Executing Full Pre-Push CI Suite ---\n", "info")

            rc, lines = self.run_logged_process(["bash", script_path], cwd=root)
            if self.stop_requested:
                self.set_running_state(False, "Cancelled")
            elif rc == 0:
                self.append_log("\n✨ ALL PRE-PUSH CHECKS PASSED! Safe to push.\n", "success")
                self.set_running_state(False, "Success")
            else:
                self.append_log(f"\n❌ Pre-push CI failed with exit code {rc}\n", "stderr")
                self.write_error_summary(lines, "Pre-Push CI")
                self.set_running_state(False, "Error")

        threading.Thread(target=worker, daemon=True).start()

    def install_prepush_hook(self):
        root = self.workspace_root.get().strip()
        script_path = os.path.join(root, "scripts", "pre-push.sh")

        def worker():
            self.set_running_state(True, "Installing Hook...")
            rc, _ = self.run_logged_process(
                ["bash", script_path, "--install-hook"], cwd=root
            )
            if rc == 0:
                self.append_log("\n✨ Git pre-push hook installed successfully!\n", "success")
                self.set_running_state(False, "Success")
                messagebox.showinfo("Success", "Git pre-push hook installed successfully!")
            else:
                self.set_running_state(False, "Error")

        threading.Thread(target=worker, daemon=True).start()

    def run_cargo_tests(self):
        root = self.workspace_root.get().strip()
        pkg = self.test_package.get()

        def worker():
            self.stop_requested = False
            self.set_running_state(True, "Running Cargo Tests...")
            self.append_log(f"\n--- Running Cargo Tests ({pkg}) ---\n", "info")

            cmd = ["cargo", "test"]
            if pkg == "libretune-core":
                cmd.extend(["--package", "libretune-core"])
            elif pkg == "libretune-app":
                cmd.extend(["--package", "libretune-app"])
            else:
                cmd.append("--workspace")

            rc, lines = self.run_logged_process(cmd, cwd=root)
            if rc == 0:
                self.append_log("\n✨ Cargo tests passed!\n", "success")
                self.set_running_state(False, "Success")
            else:
                self.write_error_summary(lines, "Cargo Test")
                self.set_running_state(False, "Error")

        threading.Thread(target=worker, daemon=True).start()

    def run_vitest_tests(self):
        root = self.workspace_root.get().strip()
        app_dir = os.path.join(root, "crates", "libretune-app")

        def worker():
            self.stop_requested = False
            self.set_running_state(True, "Running Vitest Tests...")
            self.append_log("\n--- Running Frontend Unit Tests (Vitest) ---\n", "info")

            cmd = ["npm", "run", "test:run"]
            rc, lines = self.run_logged_process(cmd, cwd=app_dir)
            if rc == 0:
                self.append_log("\n✨ Vitest tests passed!\n", "success")
                self.set_running_state(False, "Success")
            else:
                self.write_error_summary(lines, "Vitest")
                self.set_running_state(False, "Error")

        threading.Thread(target=worker, daemon=True).start()

    def run_vitest_coverage(self):
        root = self.workspace_root.get().strip()
        app_dir = os.path.join(root, "crates", "libretune-app")

        def worker():
            self.stop_requested = False
            self.set_running_state(True, "Running Test Coverage...")
            self.append_log("\n--- Running Vitest Coverage ---\n", "info")

            cmd = ["npm", "run", "test:coverage"]
            rc, lines = self.run_logged_process(cmd, cwd=app_dir)
            if rc == 0:
                self.set_running_state(False, "Success")
            else:
                self.write_error_summary(lines, "Vitest Coverage")
                self.set_running_state(False, "Error")

        threading.Thread(target=worker, daemon=True).start()

    def run_typecheck(self):
        root = self.workspace_root.get().strip()
        app_dir = os.path.join(root, "crates", "libretune-app")

        def worker():
            self.stop_requested = False
            self.set_running_state(True, "Checking TypeScript Types...")
            self.append_log("\n--- Running TypeScript Typecheck ---\n", "info")

            cmd = ["npm", "run", "typecheck"]
            rc, lines = self.run_logged_process(cmd, cwd=app_dir)
            if rc == 0:
                self.append_log("\n✨ TypeScript type check passed without errors!\n", "success")
                self.set_running_state(False, "Success")
            else:
                self.write_error_summary(lines, "TypeScript Typecheck")
                self.set_running_state(False, "Error")

        threading.Thread(target=worker, daemon=True).start()

    def run_clippy(self):
        root = self.workspace_root.get().strip()

        def worker():
            self.stop_requested = False
            self.set_running_state(True, "Running Clippy Linter...")
            self.append_log("\n--- Running Clippy Linter ---\n", "info")

            cmd = ["cargo", "clippy", "--workspace", "--all-targets", "--", "-D", "warnings"]
            rc, lines = self.run_logged_process(cmd, cwd=root)
            if rc == 0:
                self.append_log("\n✨ Clippy check passed (0 warnings)!\n", "success")
                self.set_running_state(False, "Success")
            else:
                self.write_error_summary(lines, "Clippy")
                self.set_running_state(False, "Error")

        threading.Thread(target=worker, daemon=True).start()

    def run_clippy_fix(self):
        root = self.workspace_root.get().strip()

        def worker():
            self.stop_requested = False
            self.set_running_state(True, "Running Clippy Auto-Fix...")
            self.append_log("\n--- Running Clippy Auto-Fix ---\n", "info")

            cmd = [
                "cargo",
                "clippy",
                "--fix",
                "--allow-dirty",
                "--allow-staged",
                "--workspace",
                "--all-targets",
            ]
            rc, _ = self.run_logged_process(cmd, cwd=root)
            if rc == 0:
                self.append_log("\n✨ Clippy fixes applied.\n", "success")
                self.set_running_state(False, "Success")
            else:
                self.set_running_state(False, "Error")

        threading.Thread(target=worker, daemon=True).start()

    def run_cargo_fmt(self):
        root = self.workspace_root.get().strip()

        def worker():
            self.stop_requested = False
            self.set_running_state(True, "Formatting Workspace...")
            self.append_log("\n--- Running Cargo Format ---\n", "info")

            cmd = ["cargo", "fmt", "--all"]
            rc, _ = self.run_logged_process(cmd, cwd=root)
            if rc == 0:
                self.append_log("\n✨ Cargo format complete!\n", "success")
                self.set_running_state(False, "Success")
            else:
                self.set_running_state(False, "Error")

        threading.Thread(target=worker, daemon=True).start()

    def run_sanitized_inspect(self):
        root = self.workspace_root.get().strip()
        script = os.path.join(root, "scripts", "sanitized-inspect.sh")

        def worker():
            self.stop_requested = False
            self.set_running_state(True, "Inspecting Environment...")
            self.append_log("\n--- Running Sanitized Environment Inspector ---\n", "info")

            if os.path.exists(script):
                cmd = ["bash", script]
            else:
                cmd = ["env"]

            self.run_logged_process(cmd, cwd=root)
            self.set_running_state(False, "Ready")

        threading.Thread(target=worker, daemon=True).start()

    def run_npm_install(self):
        root = self.workspace_root.get().strip()
        app_dir = os.path.join(root, "crates", "libretune-app")

        def worker():
            self.stop_requested = False
            self.set_running_state(True, "Installing npm packages...")
            self.append_log("\n--- Running npm install in crates/libretune-app ---\n", "info")

            cmd = ["npm", "install"]
            rc, lines = self.run_logged_process(cmd, cwd=app_dir)
            if rc == 0:
                self.append_log("\n✨ npm install completed successfully!\n", "success")
                self.set_running_state(False, "Success")
            else:
                self.write_error_summary(lines, "npm install")
                self.set_running_state(False, "Error")

        threading.Thread(target=worker, daemon=True).start()

    def run_setup_dev(self):
        root = self.workspace_root.get().strip()
        script = os.path.join(root, "scripts", "setup-dev.sh")

        def worker():
            self.stop_requested = False
            self.set_running_state(True, "Running setup-dev.sh...")
            self.append_log("\n--- Running Development Environment Setup ---\n", "info")

            if os.path.exists(script):
                cmd = ["bash", script]
                self.run_logged_process(cmd, cwd=root)
            else:
                self.append_log("[ERROR] setup-dev.sh not found.\n", "stderr")
            self.set_running_state(False, "Ready")

        threading.Thread(target=worker, daemon=True).start()

    def run_dev_clean(self):
        root = self.workspace_root.get().strip()
        clean_cargo = self.clean_cargo_opt.get()
        clean_dist = self.clean_dist_opt.get()
        clean_node = self.clean_node_opt.get()

        if not any([clean_cargo, clean_dist, clean_node]):
            messagebox.showwarning("Warning", "Please select at least one item to clean.")
            return

        def worker():
            self.stop_requested = False
            self.set_running_state(True, "Cleaning Artifacts...")
            self.append_log("\n--- Cleaning Selected Build Artifacts ---\n", "info")

            script = os.path.join(root, "scripts", "dev-clean.sh")
            if os.path.exists(script):
                cmd = ["bash", script]
                if clean_cargo and clean_dist and clean_node:
                    cmd.append("--all")
                else:
                    if clean_cargo:
                        cmd.append("--cargo")
                    if clean_dist:
                        cmd.append("--dist")
                    if clean_node:
                        cmd.append("--node")
                self.run_logged_process(cmd, cwd=root)
            else:
                if clean_cargo:
                    self.append_log("Running cargo clean...\n", "info")
                    self.run_logged_process(["cargo", "clean"], cwd=root)
                if clean_dist:
                    dist_dir = os.path.join(root, "crates", "libretune-app", "dist")
                    if os.path.exists(dist_dir):
                        self.append_log(f"Removing {dist_dir}...\n", "info")
                        shutil.rmtree(dist_dir, ignore_errors=True)
                if clean_node:
                    node_dir = os.path.join(root, "crates", "libretune-app", "node_modules")
                    if os.path.exists(node_dir):
                        self.append_log(f"Removing {node_dir}...\n", "info")
                        shutil.rmtree(node_dir, ignore_errors=True)

            self.append_log("\n✨ Cleanup finished.\n", "success")
            self.set_running_state(False, "Ready")

        threading.Thread(target=worker, daemon=True).start()

    def run_cargo_clean_only(self):
        root = self.workspace_root.get().strip()

        def worker():
            self.stop_requested = False
            self.set_running_state(True, "Running cargo clean...")
            self.run_logged_process(["cargo", "clean"], cwd=root)
            self.append_log("\n✨ Cargo clean completed.\n", "success")
            self.set_running_state(False, "Ready")

        threading.Thread(target=worker, daemon=True).start()

    def build_documentation(self):
        root = self.workspace_root.get().strip()
        script = os.path.join(root, "scripts", "build-docs.sh")

        build_rust = self.doc_build_rust.get()
        build_fe = self.doc_build_frontend.get()
        build_user = self.doc_build_user.get()

        def worker():
            self.stop_requested = False
            self.set_running_state(True, "Building Documentation...")
            self.append_log("\n--- Building Documentation ---\n", "info")

            if os.path.exists(script):
                cmd = ["bash", script]
                if build_rust and not build_fe and not build_user:
                    cmd.append("--rust-only")
                elif build_fe and not build_rust and not build_user:
                    cmd.append("--frontend-only")
                elif build_user and not build_rust and not build_fe:
                    cmd.append("--user-only")
                self.run_logged_process(cmd, cwd=root)
            else:
                if build_rust:
                    self.run_logged_process(
                        ["cargo", "doc", "--no-deps", "-p", "libretune-core"], cwd=root
                    )

            self.append_log("\n✨ Documentation build complete!\n", "success")
            self.set_running_state(False, "Ready")

        threading.Thread(target=worker, daemon=True).start()

    def serve_user_manual(self):
        root = self.workspace_root.get().strip()
        docs_dir = os.path.join(root, "docs")

        def worker():
            self.stop_requested = False
            self.set_running_state(True, "Serving User Manual...")
            self.append_log("\n--- Serving User Manual on http://localhost:3000 ---\n", "info")

            if shutil.which("mdbook"):
                cmd = ["mdbook", "serve", "--open", "--port", "3000"]
                self.run_logged_process(cmd, cwd=docs_dir)
            else:
                self.append_log("[INFO] mdBook not found, falling back to python http.server...\n", "warn")
                book_dir = os.path.join(docs_dir, "book")
                if not os.path.exists(book_dir):
                    os.makedirs(book_dir, exist_ok=True)
                cmd = ["python3", "-m", "http.server", "8000"]
                self.run_logged_process(cmd, cwd=book_dir)

            self.set_running_state(False, "Ready")

        threading.Thread(target=worker, daemon=True).start()

    def open_rust_docs(self):
        root = self.workspace_root.get().strip()
        docs_index = os.path.join(root, "target", "doc", "libretune_core", "index.html")
        if os.path.exists(docs_index):
            webbrowser.open(f"file://{docs_index}")
        else:
            def worker():
                self.set_running_state(True, "Generating Rust Docs...")
                self.run_logged_process(["cargo", "doc", "--no-deps", "--open", "-p", "libretune-core"], cwd=root)
                self.set_running_state(False, "Ready")
            threading.Thread(target=worker, daemon=True).start()

    def sync_user_manual(self):
        root = self.workspace_root.get().strip()
        app_dir = os.path.join(root, "crates", "libretune-app")

        def worker():
            self.set_running_state(True, "Syncing Manual...")
            self.run_logged_process(["npm", "run", "docs:sync"], cwd=app_dir)
            self.set_running_state(False, "Ready")

        threading.Thread(target=worker, daemon=True).start()

    # -------------------------------------------------------------
    # CONFIG PERSISTENCE
    # -------------------------------------------------------------
    def load_config(self):
        if os.path.exists(CONFIG_FILE):
            try:
                with open(CONFIG_FILE, "r") as f:
                    cfg = json.load(f)
                if "output_dir" in cfg and cfg["output_dir"]:
                    self.release_output_dir.set(cfg["output_dir"])
                if "target" in cfg:
                    self.release_target.set(cfg["target"])
                if "sanitize_env" in cfg:
                    self.dev_sanitize_env.set(cfg["sanitize_env"])
            except Exception:
                pass

    def save_config(self, *args):
        cfg = {
            "output_dir": self.release_output_dir.get(),
            "target": self.release_target.get(),
            "sanitize_env": self.dev_sanitize_env.get(),
        }
        try:
            with open(CONFIG_FILE, "w") as f:
                json.dump(cfg, f, indent=2)
        except Exception:
            pass


if __name__ == "__main__":
    app = AlphaTuneApp()
    app.mainloop()
