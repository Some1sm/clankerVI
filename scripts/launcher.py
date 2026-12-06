#!/usr/bin/env python3
"""VIctory-xmem NixOS/Proton launcher with live pipeline warm-up progress."""

from __future__ import annotations

import json
import os
import queue
import re
import shlex
import shutil
import signal
import subprocess
import sys
import threading
import time
from dataclasses import asdict, dataclass
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
PLAY_SCRIPT = REPO / "scripts" / "play-proton.sh"
CACHE_DIR = Path(os.environ.get("VICTORY_XMEM_DIR") or Path.home() / ".cache" / "victory-xmem").expanduser()
SETTINGS_FILE = CACHE_DIR / "launcher.json"
DEFAULT_EXE = "/mnt/nvme/GTA6/GTA6/GTA6.Xbox.v1.0.2.1-CYBERLEEK/game_scarlett_master.exe"

RESOLUTIONS = ["1280x720", "1920x1080", "2560x1440", "3840x2160"]
BUILDS = ["release", "diag"]
CONSOLES = ["series-x", "series-s"]
VRAM_ROOMS = ["Auto", "14336", "16384", "18432"]
LOG_LEVELS = ["warn", "info", "error"]
BACKENDS = ["D3D12 (vkd3d-proton)", "Vulkan 1.4 (experimental)"]
FPS_CAPS = ["Uncapped (0ms)", "100 Hz (10ms)", "60 Hz (16.667ms)"]
FSR_SCALES = ["Quality (0.67)", "Balanced (0.59)", "Performance (0.50)"]
FSR_VERSIONS = ["3.1 (Fast RDNA3)", "4.1 (ML RDNA4)"]

FPS_CAP_MAP = {
    "Uncapped (0ms)": "0",
    "100 Hz (10ms)": "10",
    "60 Hz (16.667ms)": "16.667",
}
FSR_SCALE_MAP = {
    "Quality (0.67)": "0.6667",
    "Balanced (0.59)": "0.5882",
    "Performance (0.50)": "0.50",
}
FSR_VERSION_MAP = {
    "3.1 (Fast RDNA3)": "3.1",
    "4.1 (ML RDNA4)": "4.1",
}

ANSI_RE = re.compile(r"\x1b\[[0-9;]*m")
WARM_RE = re.compile(r"(\d+)\s+of\s+(\d+),\s*([0-9.]+)\s*s")
REPAIR_RE = re.compile(r"(\d+)\s+shader translations repaired")
RESIDENCY_RE = re.compile(r"page residency:\s*(\d+)\s*MB of\s*(\d+)\s*MB")

COLORS = {
    "bg": "#14161c",
    "card": "#1d212b",
    "input": "#262b38",
    "border": "#323848",
    "fg": "#eceff4",
    "muted": "#9aa4b8",
    "accent": "#4cc9f0",
    "ok": "#5cde82",
    "danger": "#ec5656",
}


@dataclass
class LauncherConfig:
    exe: str = DEFAULT_EXE
    resolution: str = "2560x1440"
    build: str = "release"
    console: str = "series-x"
    vram_room_mb: str = "Auto"
    log_level: str = "warn"
    backend: str = "D3D12 (vkd3d-proton)"
    fps_cap: str = "Uncapped (0ms)"
    fsr_scale: str = "Performance (0.50)"
    fsr_version: str = "3.1 (Fast RDNA3)"
    adapter: str = "7900 XTX"
    fsr: bool = False
    fg: bool = False
    fg_vsync: bool = False
    raytracing: bool = False

    @classmethod
    def load(cls) -> LauncherConfig:
        try:
            raw = json.loads(SETTINGS_FILE.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return cls()
        known = {f.name for f in cls.__dataclass_fields__.values()}
        return cls(**{k: v for k, v in raw.items() if k in known})

    def save(self) -> None:
        CACHE_DIR.mkdir(parents=True, exist_ok=True)
        SETTINGS_FILE.write_text(json.dumps(asdict(self), indent=2) + "\n", encoding="utf-8")


def safe_resolution_for_console(console: str, resolution: str) -> str:
    if console == "series-s" and resolution in ("2560x1440", "3840x2160"):
        return "1920x1080"
    return resolution


def build_command(cfg: LauncherConfig) -> list[str]:
    """Build the `./scripts/play-proton.sh` command for `cfg`."""
    console_flag = "s" if cfg.console == "series-s" else "x"
    res = safe_resolution_for_console(cfg.console, cfg.resolution)
    cmd = [
        str(PLAY_SCRIPT),
        "--exe",
        cfg.exe.strip(),
        "--res",
        res,
        "--build",
        cfg.build,
        "--console",
        console_flag,
    ]
    if cfg.fsr or cfg.fg:
        cmd.append("--fsr")
    if cfg.fg:
        cmd.append("--fg")
    if cfg.raytracing:
        cmd.append("--raytracing")
    if cfg.adapter.strip():
        cmd.extend(["--more", f"VICTORY_D3D12_ADAPTER={cfg.adapter.strip()}"])
    if cfg.vram_room_mb != "Auto":
        cmd.extend(["--more", f"VICTORY_VRAM_ROOM_MB={cfg.vram_room_mb}"])
    if cfg.backend.startswith("Vulkan"):
        cmd.extend(["--more", "VICTORY_BACKEND=vulkan"])
    cmd.extend(["--more", f"VICTORY_FRAME_INTERVAL_MS={FPS_CAP_MAP.get(cfg.fps_cap, '0')}"])
    if cfg.fsr or cfg.fg:
        cmd.extend(["--more", f"VICTORY_FFX_SCALE={FSR_SCALE_MAP.get(cfg.fsr_scale, '0.50')}"])
        cmd.extend(["--more", f"VICTORY_FSR_VERSION={FSR_VERSION_MAP.get(cfg.fsr_version, '3.1')}"])
    if cfg.fg:
        cmd.extend(["--more", f"VICTORY_FG_SYNC={'1' if cfg.fg_vsync else '0'}"])
    cmd.extend(["--more", f"VICTORY_LOG={cfg.log_level},victory_gpu::um=info"])
    return cmd


def build_vulkan_test_command() -> tuple[list[str], dict[str, str]]:
    """Build command + environment to run Phase 4 RDNA2->SPIR-V and victory-vk RADV tests."""
    env = os.environ.copy()
    icd = CACHE_DIR / "data" / "radeon_icd.json"
    if icd.is_file():
        env["VK_DRIVER_FILES"] = str(icd)
    shell_cmd = "cargo test -p victory-shader --lib spirv && cargo test -p victory-vk -- --nocapture"
    if shutil.which("cargo") and shutil.which("spirv-val"):
        return (["bash", "-lc", shell_cmd], env)
    return (["nix-shell", "--run", shell_cmd], env)


def format_eta(seconds: float) -> str:
    secs = max(0, int(round(seconds)))
    return f"{secs // 60}m {secs % 60:02d}s"


def parse_status_line(line: str) -> tuple[str, float | None, str | None]:
    """Return `(event_kind, value, label)` parsed from a runtime output line."""
    if m := WARM_RE.search(line):
        done, total, elapsed = int(m.group(1)), int(m.group(2)), float(m.group(3))
        if total > 0:
            pct = min(100.0, done * 100.0 / total)
            eta = format_eta(elapsed * (total - done) / done) if done > 0 and elapsed > 0 else "--"
            return ("warm", pct, f"Pipeline warm-up: {done:,} / {total:,} ({pct:.1f}%) — ETA {eta}")
    if m := REPAIR_RE.search(line):
        return ("repair", None, f"Repairing shader cache: {int(m.group(1)):,} repaired...")
    if "prompts" in line and "hook placed" in line or "presenting to a window" in line:
        return ("ingame", 100.0, "Running (In-Game)")
    if m := RESIDENCY_RE.search(line):
        return ("residency", None, f"VRAM residency: {int(m.group(1)):,} / {int(m.group(2)):,} MB")
    return ("none", None, None)


class LauncherApp:
    """Tkinter dark-mode UI wrapper around `scripts/play-proton.sh`."""

    def __init__(self, root) -> None:
        import tkinter as tk
        from tkinter import filedialog, ttk

        self.tk = tk
        self.ttk = ttk
        self.filedialog = filedialog
        self.root = root
        self.cfg = LauncherConfig.load()
        self.proc: subprocess.Popen[str] | None = None
        self.lines: queue.Queue[str | None] = queue.Queue()
        self.log_buffer: list[str] = []
        self.log_visible = True
        self.start_time = 0.0
        self.run_mode = "game"

        self._setup_style()
        self._build_ui()
        self.root.protocol("WM_DELETE_WINDOW", self._on_close)
        self.root.after(100, self._poll_queue)

    def _setup_style(self) -> None:
        self.root.title("VIctory-xmem Proton Launcher")
        self.root.configure(bg=COLORS["bg"])
        self.root.minsize(760, 440)
        style = self.ttk.Style(self.root)
        style.theme_use("clam")
        style.configure(".", background=COLORS["bg"], foreground=COLORS["fg"], font=("Sans", 10))
        style.configure("Card.TFrame", background=COLORS["card"])
        style.configure("TFrame", background=COLORS["bg"])
        style.configure("TLabel", background=COLORS["card"], foreground=COLORS["fg"])
        style.configure("Header.TLabel", background=COLORS["bg"], foreground=COLORS["fg"], font=("Sans", 13, "bold"))
        style.configure("Muted.TLabel", background=COLORS["card"], foreground=COLORS["muted"])
        style.configure("Status.TLabel", background=COLORS["card"], foreground=COLORS["accent"], font=("Sans", 10, "bold"))
        style.configure("Residency.TLabel", background=COLORS["card"], foreground=COLORS["ok"])
        style.configure("TCheckbutton", background=COLORS["card"], foreground=COLORS["fg"])
        style.map("TCheckbutton", background=[("active", COLORS["card"])])
        style.configure("TEntry", fieldbackground=COLORS["input"], foreground=COLORS["fg"], bordercolor=COLORS["border"])
        style.configure("TCombobox", fieldbackground=COLORS["input"], foreground=COLORS["fg"], background=COLORS["input"])
        style.map("TCombobox", fieldbackground=[("readonly", COLORS["input"])], selectbackground=[("readonly", COLORS["input"])])
        style.configure("TButton", background=COLORS["input"], foreground=COLORS["fg"], padding=(12, 6))
        style.configure("Accent.TButton", background=COLORS["accent"], foreground="#0c1118", font=("Sans", 10, "bold"), padding=(16, 6))
        style.map("Accent.TButton", background=[("active", "#76daf7"), ("disabled", COLORS["border"])])
        style.configure("Danger.TButton", background=COLORS["danger"], foreground="#ffffff", font=("Sans", 10, "bold"), padding=(14, 6))
        style.configure("Warm.Horizontal.TProgressbar", troughcolor=COLORS["input"], background=COLORS["accent"], bordercolor=COLORS["border"], lightcolor=COLORS["accent"], darkcolor=COLORS["accent"])

    def _build_ui(self) -> None:
        tk, ttk = self.tk, self.ttk
        outer = ttk.Frame(self.root, padding=14)
        outer.pack(fill="both", expand=True)
        ttk.Label(outer, text="VIctory-xmem (RX 7900 XTX / Proton)", style="Header.TLabel").pack(anchor="w", pady=(0, 10))

        # Settings card
        card = ttk.Frame(outer, style="Card.TFrame", padding=14)
        card.pack(fill="x", pady=(0, 10))
        card.columnconfigure(1, weight=1)
        card.columnconfigure(3, weight=1)

        self.var_exe = tk.StringVar(value=self.cfg.exe)
        self.var_res = tk.StringVar(value=self.cfg.resolution)
        self.var_build = tk.StringVar(value=self.cfg.build)
        self.var_console = tk.StringVar(value=self.cfg.console)
        self.var_vram = tk.StringVar(value=self.cfg.vram_room_mb)
        self.var_log = tk.StringVar(value=self.cfg.log_level)
        self.var_backend = tk.StringVar(value=self.cfg.backend)
        self.var_fps_cap = tk.StringVar(value=self.cfg.fps_cap)
        self.var_fsr_scale = tk.StringVar(value=self.cfg.fsr_scale)
        self.var_fsr_version = tk.StringVar(value=self.cfg.fsr_version)
        self.var_adapter = tk.StringVar(value=self.cfg.adapter)
        self.var_fsr = tk.BooleanVar(value=self.cfg.fsr)
        self.var_fg = tk.BooleanVar(value=self.cfg.fg)
        self.var_fg_vsync = tk.BooleanVar(value=self.cfg.fg_vsync)
        self.var_rt = tk.BooleanVar(value=self.cfg.raytracing)

        ttk.Label(card, text="Game EXE:").grid(row=0, column=0, sticky="w", padx=(0, 8), pady=4)
        ttk.Entry(card, textvariable=self.var_exe).grid(row=0, column=1, columnspan=3, sticky="ew", pady=4)
        ttk.Button(card, text="Browse...", command=self._browse_exe).grid(row=0, column=4, padx=(8, 0), pady=4)

        self._combo(card, 1, 0, "Resolution:", self.var_res, RESOLUTIONS)
        self._combo(card, 1, 2, "Build:", self.var_build, BUILDS)
        console_cb = self._combo(card, 2, 0, "Console:", self.var_console, CONSOLES)
        console_cb.bind("<<ComboboxSelected>>", self._on_console_change)
        self._combo(card, 2, 2, "VRAM Room (MB):", self.var_vram, VRAM_ROOMS)
        self._combo(card, 3, 0, "Log Level:", self.var_log, LOG_LEVELS)

        ttk.Label(card, text="Adapter:").grid(row=3, column=2, sticky="w", padx=(14, 8), pady=4)
        ttk.Entry(card, textvariable=self.var_adapter).grid(row=3, column=3, sticky="ew", pady=4)
        self._combo(card, 4, 0, "Backend:", self.var_backend, BACKENDS)
        self._combo(card, 4, 2, "FPS Cap:", self.var_fps_cap, FPS_CAPS)
        self._combo(card, 5, 0, "FSR Scale:", self.var_fsr_scale, FSR_SCALES)
        self._combo(card, 5, 2, "FSR Version:", self.var_fsr_version, FSR_VERSIONS)

        checks = ttk.Frame(card, style="Card.TFrame")
        checks.grid(row=6, column=0, columnspan=5, sticky="w", pady=(8, 0))
        ttk.Checkbutton(checks, text="FSR Upscaler (--fsr)", variable=self.var_fsr).pack(side="left", padx=(0, 14))
        ttk.Checkbutton(checks, text="Frame Generation (--fg)", variable=self.var_fg, command=self._on_fg_toggle).pack(side="left", padx=(0, 14))
        ttk.Checkbutton(checks, text="FG VSync", variable=self.var_fg_vsync).pack(side="left", padx=(0, 14))
        ttk.Checkbutton(checks, text="Ray Tracing (--raytracing)", variable=self.var_rt).pack(side="left")

        # Progress & controls card
        prog_card = ttk.Frame(outer, style="Card.TFrame", padding=14)
        prog_card.pack(fill="x", pady=(0, 10))
        prog_card.columnconfigure(0, weight=1)

        self.var_status = tk.StringVar(value="Idle — ready to launch")
        self.var_residency = tk.StringVar(value="VRAM residency: --")
        ttk.Label(prog_card, textvariable=self.var_status, style="Status.TLabel").grid(row=0, column=0, sticky="w")
        ttk.Label(prog_card, textvariable=self.var_residency, style="Residency.TLabel").grid(row=0, column=1, sticky="e")

        self.progress = ttk.Progressbar(prog_card, style="Warm.Horizontal.TProgressbar", mode="determinate", maximum=100.0)
        self.progress.grid(row=1, column=0, columnspan=2, sticky="ew", pady=(8, 10))

        btn_row = ttk.Frame(prog_card, style="Card.TFrame")
        btn_row.grid(row=2, column=0, columnspan=2, sticky="ew")
        self.btn_play = ttk.Button(btn_row, text="Play", style="Accent.TButton", command=self._start_game)
        self.btn_play.pack(side="left", padx=(0, 8))
        self.btn_stop = ttk.Button(btn_row, text="Stop", style="Danger.TButton", state="disabled", command=self._stop_game)
        self.btn_stop.pack(side="left", padx=(0, 8))
        self.btn_vk_test = ttk.Button(btn_row, text="Test Vulkan 1.4", command=self._start_vk_test)
        self.btn_vk_test.pack(side="left", padx=(0, 8))
        self.btn_toggle_log = ttk.Button(btn_row, text="Hide Log", command=self._toggle_log)
        self.btn_toggle_log.pack(side="right")

        # Log viewer
        self.log_frame = ttk.Frame(outer, style="Card.TFrame", padding=8)
        self.log_frame.pack(fill="both", expand=True)
        self.log_text = tk.Text(
            self.log_frame,
            height=14,
            bg="#0e1015",
            fg=COLORS["fg"],
            insertbackground=COLORS["fg"],
            relief="flat",
            font=("Monospace", 9),
            wrap="none",
        )
        scroll = ttk.Scrollbar(self.log_frame, command=self.log_text.yview)
        self.log_text.configure(yscrollcommand=scroll.set, state="disabled")
        self.log_text.pack(side="left", fill="both", expand=True)
        scroll.pack(side="right", fill="y")

    def _combo(self, parent, row: int, col: int, label: str, var, values: list[str]):
        padx = (14, 8) if col > 0 else (0, 8)
        self.ttk.Label(parent, text=label).grid(row=row, column=col, sticky="w", padx=padx, pady=4)
        cb = self.ttk.Combobox(parent, textvariable=var, values=values, state="readonly")
        cb.grid(row=row, column=col + 1, sticky="ew", pady=4)
        return cb

    def _on_console_change(self, _event=None) -> None:
        safe = safe_resolution_for_console(self.var_console.get(), self.var_res.get())
        if safe != self.var_res.get():
            self.var_res.set(safe)
            self.var_status.set("Series S capped to 1920x1080 (prevents 1440p pool assertion)")

    def _on_fg_toggle(self) -> None:
        if self.var_fg.get():
            self.var_fsr.set(True)

    def _browse_exe(self) -> None:
        chosen = self.filedialog.askopenfilename(title="Select title executable", filetypes=[("Executable", "*.exe"), ("All", "*")])
        if chosen:
            self.var_exe.set(chosen)

    def _toggle_log(self) -> None:
        self.log_visible = not self.log_visible
        if self.log_visible:
            self.log_frame.pack(fill="both", expand=True)
            self.btn_toggle_log.configure(text="Hide Log")
        else:
            self.log_frame.pack_forget()
            self.btn_toggle_log.configure(text="Show Log")

    def _current_cfg(self) -> LauncherConfig:
        return LauncherConfig(
            exe=self.var_exe.get(),
            resolution=self.var_res.get(),
            build=self.var_build.get(),
            console=self.var_console.get(),
            vram_room_mb=self.var_vram.get(),
            log_level=self.var_log.get(),
            backend=self.var_backend.get(),
            fps_cap=self.var_fps_cap.get(),
            fsr_scale=self.var_fsr_scale.get(),
            fsr_version=self.var_fsr_version.get(),
            adapter=self.var_adapter.get(),
            fsr=self.var_fsr.get(),
            fg=self.var_fg.get(),
            fg_vsync=self.var_fg_vsync.get(),
            raytracing=self.var_rt.get(),
        )

    def _start_game(self) -> None:
        if self.proc is not None:
            return
        cfg = self._current_cfg()
        cfg.save()
        self._spawn(
            build_command(cfg),
            None,
            "Launching Proton / loading drivers...",
            "game",
        )

    def _start_vk_test(self) -> None:
        if self.proc is not None:
            return
        cmd, env = build_vulkan_test_command()
        self._spawn(
            cmd,
            env,
            "Running Vulkan 1.4 RADV compute tests...",
            "vk_test",
        )

    def _spawn(
        self,
        cmd: list[str],
        env: dict[str, str] | None,
        status: str,
        mode: str,
    ) -> None:
        if self.proc is not None:
            return
        self.run_mode = mode
        self.start_time = time.monotonic()
        self.progress.configure(mode="indeterminate")
        self.progress.start(15)
        self.var_status.set(status)
        self.btn_play.configure(state="disabled")
        self.btn_vk_test.configure(state="disabled")
        self.btn_stop.configure(state="normal")
        prefix = (
            f"VK_DRIVER_FILES={shlex.quote(env['VK_DRIVER_FILES'])} "
            if mode == "vk_test" and env and "VK_DRIVER_FILES" in env
            else ""
        )
        self._append_log(f"$ {prefix}{shlex.join(cmd)}")
        self.proc = subprocess.Popen(
            cmd,
            cwd=str(REPO),
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            errors="replace",
            bufsize=1,
            start_new_session=True,
        )
        threading.Thread(target=self._reader, args=(self.proc,), daemon=True).start()

    def _reader(self, proc: subprocess.Popen[str]) -> None:
        assert proc.stdout is not None
        for line in proc.stdout:
            self.lines.put(ANSI_RE.sub("", line).rstrip("\r\n"))
        proc.wait()
        self.lines.put(None)

    def _stop_game(self) -> None:
        if self.proc is not None and self.proc.poll() is None:
            self.var_status.set("Stopping Proton process group...")
            try:
                os.killpg(self.proc.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass

    def _append_log(self, text: str) -> None:
        self.log_buffer.append(text)
        if len(self.log_buffer) > 500:
            self.log_buffer = self.log_buffer[-500:]
        self.log_text.configure(state="normal")
        self.log_text.delete("1.0", "end")
        self.log_text.insert("1.0", "\n".join(self.log_buffer) + "\n")
        self.log_text.see("end")
        self.log_text.configure(state="disabled")

    def _poll_queue(self) -> None:
        dirty = False
        while True:
            try:
                item = self.lines.get_nowait()
            except queue.Empty:
                break
            if item is None:
                rc = self.proc.returncode if self.proc else 0
                self.proc = None
                self.progress.stop()
                if self.run_mode == "vk_test":
                    if rc == 0:
                        self.progress.configure(mode="determinate", value=100.0)
                        self.var_status.set("Vulkan 1.4 tests passed")
                    else:
                        self.progress.configure(mode="determinate", value=0)
                        self.var_status.set(f"Vulkan 1.4 tests failed (code {rc})")
                else:
                    self.progress.configure(mode="determinate", value=0)
                    self.var_status.set(f"Exited cleanly (code {rc})" if rc == 0 else f"Exited (code {rc})")
                self.btn_play.configure(state="normal")
                self.btn_vk_test.configure(state="normal")
                self.btn_stop.configure(state="disabled")
                break
            self.log_buffer.append(item)
            dirty = True
            kind, value, label = parse_status_line(item)
            if kind in ("warm", "ingame") and value is not None:
                self.progress.stop()
                self.progress.configure(mode="determinate", value=value)
                if label:
                    self.var_status.set(label)
            elif kind == "repair" and label:
                self.var_status.set(label)
            elif kind == "residency" and label:
                self.var_residency.set(label)
        if dirty:
            if len(self.log_buffer) > 500:
                self.log_buffer = self.log_buffer[-500:]
            self.log_text.configure(state="normal")
            self.log_text.delete("1.0", "end")
            self.log_text.insert("1.0", "\n".join(self.log_buffer) + "\n")
            self.log_text.see("end")
            self.log_text.configure(state="disabled")
        self.root.after(100, self._poll_queue)

    def _on_close(self) -> None:
        self._stop_game()
        self.root.destroy()


def main() -> int:
    args = sys.argv[1:]
    if "--dry-run-vk" in args:
        cmd, env = build_vulkan_test_command()
        prefix = (
            f"VK_DRIVER_FILES={shlex.quote(env['VK_DRIVER_FILES'])} "
            if "VK_DRIVER_FILES" in env
            else ""
        )
        print(f"{prefix}{shlex.join(cmd)}")
        return 0
    if "--dry-run" in args:
        cfg = LauncherConfig.load()
        print(shlex.join(build_command(cfg)))
        return 0
    import tkinter as tk

    root = tk.Tk()
    LauncherApp(root)
    root.mainloop()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
