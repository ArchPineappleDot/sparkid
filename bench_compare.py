#!/usr/bin/env python3
"""
Run all three sparkid comparison benchmarks (JS, Python, Rust) and generate
a single visually-stunning PNG chart of the results.

Usage:
    python3 bench_compare.py
    python3 bench_compare.py --out results.png
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

try:
    import matplotlib

    matplotlib.use("Agg")
    import matplotlib.pyplot as plt
    import matplotlib.ticker as mticker
except ImportError as exc:  # pragma: no cover
    sys.exit(f"Missing dependency: {exc}. Run: pip install matplotlib")

REPO_ROOT = Path(__file__).parent
JS_DIR = REPO_ROOT / "js"
PYTHON_DIR = REPO_ROOT / "python"
RUST_DIR = REPO_ROOT / "rust"

DEFAULT_OUT = str(REPO_ROOT / "benchmark_comparison.png")

_MAX_ERROR_OUTPUT_CHARS = 400

# Extra directories to include when searching for tools (e.g. npm, uv)
_EXTRA_PATH_DIRS = [
    "/home/runner/.local/bin",
    "/home/runner/.cargo/bin",
    "/usr/local/bin",
    os.path.expanduser("~/.local/bin"),
]


def _which(cmd: str) -> str:
    """Locate *cmd* on PATH (plus common extra dirs), raising if not found."""
    extra = os.pathsep.join(
        d for d in _EXTRA_PATH_DIRS if d not in os.environ.get("PATH", "")
    )
    augmented_path = os.environ.get("PATH", "") + (os.pathsep + extra if extra else "")
    found = shutil.which(cmd, path=augmented_path)
    if not found:
        raise FileNotFoundError(
            f"'{cmd}' not found. Make sure it is installed and on your PATH."
        )
    return found


# ── benchmark runners ─────────────────────────────────────────────────────────
#
# Each runner returns ``{generator name: median ids/sec}``, or ``{}`` if the
# benchmark couldn't run or failed. JS and Python write that mapping as JSON
# (``--json <path>``); Rust results are read from the estimate files Criterion
# writes after each run.
# Nothing is parsed from human-readable output, so locale and table layout
# don't matter.

# Criterion benchmark ids (rust/benches/benchmark.rs) that differ from the
# display names used by the JS and Python benchmarks.
_RUST_DISPLAY_NAMES: dict[str, str] = {
    "uuid_v4": "UUID v4",
    "uuid_v7": "UUID v7",
}

_RUST_BENCHMARK_GROUP = "id_generators"
_NANOSECONDS_PER_SECOND = 1e9


def _read_json_results(path: Path) -> dict[str, float]:
    """Load a ``{name: ids_per_sec}`` file written by a JS/Python benchmark."""
    if not path.exists():
        return {}
    with path.open() as json_file:
        return {name: float(value) for name, value in json.load(json_file).items()}


def run_js(json_path: Path) -> dict[str, float]:
    print("▶  Running JS comparison benchmark …", flush=True)
    try:
        npm = _which("npm")
    except FileNotFoundError as exc:
        print(f"   ⚠ {exc}", file=sys.stderr)
        return {}
    # Ensure dev dependencies (tsx, uuid, nanoid, ulid) are installed
    if not (JS_DIR / "node_modules" / ".bin" / "tsx").exists():
        print("   installing JS dependencies …", flush=True)
        subprocess.run([npm, "install"], cwd=JS_DIR, check=True, capture_output=True)
    result = subprocess.run(
        [npm, "run", "bench:compare", "--", "--json", str(json_path)],
        cwd=JS_DIR,
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        print(
            f"   ⚠ JS benchmark exited with code {result.returncode}", file=sys.stderr
        )
        print(result.stderr[:_MAX_ERROR_OUTPUT_CHARS], file=sys.stderr)
        return {}
    return _read_json_results(json_path)


def run_python(json_path: Path) -> dict[str, float]:
    print("▶  Running Python comparison benchmark …", flush=True)
    try:
        uv = _which("uv")
    except FileNotFoundError as exc:
        print(f"   ⚠ {exc}", file=sys.stderr)
        return {}
    # Ensure all benchmark dependencies are installed in the uv environment
    sync = subprocess.run(
        [uv, "sync", "--all-groups"],
        cwd=PYTHON_DIR,
        capture_output=True,
    )
    if sync.returncode != 0:
        print(
            "   ⚠ uv sync failed; benchmark may be missing optional dependencies",
            file=sys.stderr,
        )
    result = subprocess.run(
        [
            uv,
            "run",
            "python",
            "bench/benchmark.py",
            "--compare",
            "--json",
            str(json_path),
        ],
        cwd=PYTHON_DIR,
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        print(
            f"   ⚠ Python benchmark exited with code {result.returncode}",
            file=sys.stderr,
        )
        print(result.stderr[:_MAX_ERROR_OUTPUT_CHARS], file=sys.stderr)
        return {}
    return _read_json_results(json_path)


def _read_criterion_results(group_directory: Path) -> dict[str, float]:
    """Read the median time per iteration of each benchmark in *group_directory*."""
    results: dict[str, float] = {}
    for estimates_path in sorted(group_directory.glob("*/new/estimates.json")):
        with estimates_path.open() as estimates_file:
            median_ns = json.load(estimates_file)["median"]["point_estimate"]
        if median_ns > 0:
            benchmark_id = estimates_path.parent.parent.name
            name = _RUST_DISPLAY_NAMES.get(benchmark_id, benchmark_id)
            results[name] = _NANOSECONDS_PER_SECOND / median_ns
    return results


def run_rust(criterion_home: Path) -> dict[str, float]:
    print("▶  Running Rust comparison benchmark …", flush=True)
    try:
        cargo = _which("cargo")
    except FileNotFoundError as exc:
        print(f"   ⚠ {exc}", file=sys.stderr)
        return {}
    # A fresh CRITERION_HOME tells Criterion exactly where to write, and
    # guarantees nothing in it is left over from an earlier run.
    result = subprocess.run(
        [cargo, "bench", "--bench", "benchmark", "--", _RUST_BENCHMARK_GROUP],
        cwd=RUST_DIR,
        capture_output=True,
        text=True,
        env={**os.environ, "CRITERION_HOME": str(criterion_home)},
    )
    if result.returncode != 0:
        print(
            f"   ⚠ Rust benchmark exited with code {result.returncode}", file=sys.stderr
        )
        print(result.stderr[-_MAX_ERROR_OUTPUT_CHARS:], file=sys.stderr)
        return {}
    return _read_criterion_results(criterion_home / _RUST_BENCHMARK_GROUP)


# ── chart ─────────────────────────────────────────────────────────────────────

# Generator display order (sparkid first, then others alphabetically)
_PREFERRED_ORDER = ["sparkid", "UUID v4", "UUID v7", "nanoid", "ulid", "cuid2"]


def _order_names(all_names: set[str]) -> list[str]:
    seen: list[str] = []
    for n in _PREFERRED_ORDER:
        if n in all_names:
            seen.append(n)
    for n in sorted(all_names - set(seen)):
        seen.append(n)
    return seen


def _fmt_ids(v: float, _: object = None) -> str:
    if v >= 1e9:
        return f"{v / 1e9:.0f}B"
    if v >= 1e6:
        return f"{v / 1e6:.1f}M"
    if v >= 1e3:
        return f"{v / 1e3:.0f}K"
    return str(int(v))


def _hw_info() -> str:
    """Return a short hardware summary string for the chart footer."""
    import platform
    import multiprocessing

    cpu = platform.processor() or platform.machine() or "unknown CPU"
    cores = multiprocessing.cpu_count()
    os_name = f"{platform.system()} {platform.release()}"

    # Try to get physical RAM via /proc/meminfo (Linux) or sysctl (macOS)
    ram = ""
    try:
        with open("/proc/meminfo") as f:
            for line in f:
                if line.startswith("MemTotal:"):
                    kb = int(line.split()[1])
                    ram = f"  ·  {kb // (1024 ** 2)} GB RAM"
                    break
    except Exception:
        try:
            import subprocess

            out = subprocess.check_output(
                ["sysctl", "-n", "hw.memsize"], text=True
            ).strip()
            ram = f"  ·  {int(out) // (1024 ** 3)} GB RAM"
        except Exception:
            pass

    return f"CPU: {cpu} ({cores} cores){ram}  ·  OS: {os_name}"


def make_chart(
    js: dict[str, float],
    py: dict[str, float],
    rust: dict[str, float],
    out: str,
) -> None:
    all_names = set(js) | set(py) | set(rust)
    names = _order_names(all_names)  # stable ordering → stable colours

    # Languages ordered slowest → fastest (Python at top, Rust at bottom)
    langs_ordered = ["Python", "JavaScript", "Rust"]
    datasets_ordered = [py, js, rust]

    # Per-language generator lists sorted fastest → slowest
    per_lang: list[list[str]] = [
        sorted(data.keys(), key=lambda n: -data.get(n, 0.0))
        for data in datasets_ordered
    ]

    # One stable colour per generator
    GEN_PALETTE = [
        "#F59E0B",  # sparkid - amber gold
        "#60A5FA",  # UUID v4 - blue
        "#34D399",  # UUID v7 - emerald
        "#F472B6",  # nanoid  - pink
        "#A78BFA",  # ulid    - violet
        "#FB923C",  # cuid2   - orange
        "#94A3B8",  # extra   - slate
    ]
    gen_colors = {
        name: GEN_PALETTE[i % len(GEN_PALETTE)] for i, name in enumerate(names)
    }

    # ── colours ───────────────────────────────────────────────────────────────
    FIG_BG = "#0d1117"
    AX_BG = "#161b22"
    GRID_COLOR = "#30363d"
    SPINE_COLOR = "#30363d"
    TEXT_COLOR = "#e6edf3"
    MUTED = "#8b949e"

    BAR_H = 0.6  # bar height in data units

    # Row heights proportional to number of generators in each language
    row_counts = [len(g) for g in per_lang]
    total_rows = sum(row_counts)
    fig_h = max(10, total_rows * 0.72 + 3.5)
    height_ratios = row_counts

    fig, axes = plt.subplots(
        len(langs_ordered),
        1,
        figsize=(15, fig_h),
        gridspec_kw={"height_ratios": height_ratios, "hspace": 0.55},
    )
    fig.patch.set_facecolor(FIG_BG)

    for ax, lang, data, gen_names in zip(
        axes, langs_ordered, datasets_ordered, per_lang
    ):
        ax.set_facecolor(AX_BG)

        # Y positions: 0, -1, -2, … (fastest at top)
        y_positions = list(range(len(gen_names) - 1, -1, -1))

        for gen, y_pos in zip(gen_names, y_positions):
            val = data.get(gen, 0.0)
            bar_c = gen_colors.get(gen, "#94A3B8")
            lw = 1.2 if gen == "sparkid" else 0.5
            alpha = 0.92 if gen == "sparkid" else 0.80

            ax.barh(
                y_pos,
                val,
                BAR_H,
                color=bar_c,
                edgecolor=bar_c,
                linewidth=lw,
                alpha=alpha,
                zorder=3,
            )

            if val > 0:
                ax.text(
                    val * 1.015,
                    y_pos,
                    _fmt_ids(val),
                    ha="left",
                    va="center",
                    fontsize=9,
                    fontweight="bold" if gen == "sparkid" else "normal",
                    color=bar_c,
                    zorder=5,
                )

        # Y-axis: generator names (no legend needed — names are on the axis)
        ax.set_yticks(y_positions)
        ax.set_yticklabels(gen_names, fontsize=10, color=TEXT_COLOR)
        ax.tick_params(axis="y", length=0, pad=6)
        ax.tick_params(axis="x", colors=MUTED, labelsize=9)

        # X-axis: independent scale per subplot
        max_val = max((data.get(g, 0.0) for g in gen_names), default=1.0)
        ax.set_xlim(0, max_val * 1.18)  # leave room for value labels
        ax.xaxis.set_major_formatter(mticker.FuncFormatter(_fmt_ids))

        ax.grid(axis="x", color=GRID_COLOR, linewidth=0.7, zorder=0)
        ax.set_axisbelow(True)

        for spine in ax.spines.values():
            spine.set_edgecolor(SPINE_COLOR)

        # Language title above each subplot
        ax.set_title(
            lang, fontsize=14, fontweight="bold", color=TEXT_COLOR, loc="left", pad=8
        )

        # X-axis label only on the bottom subplot
        if lang == langs_ordered[-1]:
            ax.set_xlabel(
                "Median IDs / second  (higher is better →)",
                fontsize=11,
                color=MUTED,
                labelpad=10,
            )

    # ── figure title ──────────────────────────────────────────────────────────
    fig.text(
        0.5,
        0.995,
        "SparkID — ID Generator Benchmark",
        ha="center",
        va="top",
        fontsize=20,
        fontweight="bold",
        color=TEXT_COLOR,
    )
    fig.text(
        0.5,
        0.963,
        "Median throughput per language  ·  sparkid vs. alternatives  |  Higher is better",
        ha="center",
        va="top",
        fontsize=11,
        color=MUTED,
    )

    # ── hardware footer ───────────────────────────────────────────────────────
    fig.text(
        0.5,
        0.003,
        _hw_info(),
        ha="center",
        va="bottom",
        fontsize=8,
        color=MUTED,
    )

    plt.savefig(out, dpi=150, bbox_inches="tight", pad_inches=0.4, facecolor=fig.get_facecolor())
    plt.close(fig)
    print(f"\n✅  Chart saved → {out}")


# ── main ──────────────────────────────────────────────────────────────────────


def main() -> None:
    parser = argparse.ArgumentParser(
        description="Run all three sparkid comparison benchmarks and chart the results."
    )
    parser.add_argument("--out", default=DEFAULT_OUT, help="Output PNG path")
    parser.add_argument("--skip-js", action="store_true", help="Skip JS benchmark")
    parser.add_argument(
        "--skip-python", action="store_true", help="Skip Python benchmark"
    )
    parser.add_argument("--skip-rust", action="store_true", help="Skip Rust benchmark")
    args = parser.parse_args()
    if args.skip_js and args.skip_python and args.skip_rust:
        sys.exit("Nothing to do: every benchmark is skipped.")

    with tempfile.TemporaryDirectory() as temporary_directory:
        js = {} if args.skip_js else run_js(Path(temporary_directory) / "js.json")
        python = (
            {}
            if args.skip_python
            else run_python(Path(temporary_directory) / "python.json")
        )
        rust = (
            {}
            if args.skip_rust
            else run_rust(Path(temporary_directory) / "criterion")
        )

    print(f"\n  JS results     : {js}")
    print(f"  Python results : {python}")
    print(f"  Rust results   : {rust}")

    # A language that ran but produced nothing would otherwise show up as an
    # empty panel in the chart, so stop instead of writing a misleading image.
    missing: list[str] = []
    if not args.skip_js and not js:
        missing.append("  JS: no results (pass --skip-js to leave it out)")
    if not args.skip_python and not python:
        missing.append("  Python: no results (pass --skip-python to leave it out)")
    if not args.skip_rust and not rust:
        missing.append("  Rust: no results (pass --skip-rust to leave it out)")
    if missing:
        summary = "\n".join(missing)
        sys.exit(f"Benchmark data missing — check the output above.\n{summary}")

    make_chart(js, python, rust, args.out)


if __name__ == "__main__":
    main()
