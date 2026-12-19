"""Type-check only the UI on the current platform, without linking or packaging."""
from pathlib import Path
import subprocess
import sys

root = Path(__file__).resolve().parent
if __name__ == "__main__":
    limit = subprocess.check_output([sys.executable, root / "build-jobs.py", "ui"], text=True).strip()
    sys.exit(subprocess.call(
        ["cargo", "check", "--locked", "--offline", "--profile", "screen",
         "--jobs", limit, "--timings", "--lib"],
        cwd=root.parent / "ui" / "app",
    ))
