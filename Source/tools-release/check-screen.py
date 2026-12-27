"""Type-check only the UI on the current platform, without linking or packaging."""
import os
from pathlib import Path
import subprocess
import sys

root = Path(__file__).resolve().parent
if __name__ == "__main__":
    if sys.platform in ("win32", "darwin", "linux"):
        tools = Path(os.environ.get("GRINSIGHT_TOOLS") or root.parents[1] / ".toolchain")
        for key in ("FORCE_SKIA_BUILD", "FORCE_SKIA_BINARIES_DOWNLOAD", "DOCS_RS",
                    "SKIA_USE_SYSTEM_LIBRARIES", "SKIA_BUILD_DEFINES", "SKIA_GN_ARGS",
                    "SKIA_DEBUG", "SKIA_SOURCE_DIR", "SKIA_LIBRARY_SEARCH_PATH"):
            os.environ.pop(key, None)
        stage = Path(os.environ.get("CARGO_TARGET_DIR") or root.parent / "target").resolve() / "skia"
        if sys.platform == "win32":
            cache = os.environ.get("GRINSIGHT_SKIA_CACHE") or tools / "skia"
            command = [
                "powershell.exe", "-NoProfile", "-NonInteractive", "-File", root.parent / "stage-skia.ps1",
                "-CacheDirectory", cache, "-StageDirectory", stage, "-Target", "x86_64-pc-windows-msvc",
                "-DynamicWindowsCrt",
            ]
        else:
            default_cache = Path.home() / ".cache/grinsight/skia"
            if (tools / "skia").is_dir():
                default_cache = tools / "skia"
            cache = os.environ.get("GRINSIGHT_SKIA_CACHE") or default_cache
            info = subprocess.check_output(["rustc", "-vV"], text=True)
            target = next(line[6:] for line in info.splitlines() if line.startswith("host: "))
            command = [sys.executable, root / "stage-skia.py", "--cache", cache, "--stage", stage, target]
        url = subprocess.check_output(command, text=True).strip()
        if not url.startswith("file://") or "\n" in url:
            sys.exit("Expected a local Skia archive URL")
        os.environ["SKIA_BINARIES_URL"] = url
    code = subprocess.call([sys.executable, root.parent / "ui/app/layout/generate.py"])
    if code:
        sys.exit(code)
    limit = subprocess.check_output([sys.executable, root / "build-jobs.py", "ui"], text=True).strip()
    sys.exit(subprocess.call(
        ["cargo", "check", "--locked", "--offline", "--profile", "screen",
         "--jobs", limit, "--timings", "--lib"],
        cwd=root.parent / "ui" / "app",
    ))
