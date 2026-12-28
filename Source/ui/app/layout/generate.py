"""Write the window's Rust code before Cargo compiles it.

    python generate.py [--target <triple>] [--audit] [--locked | --divide]

Builds the generator in <target folder>/fly-ui-gen and runs it. The arguments
go to it; see gen/src/main.rs. Release scripts pass --locked: the division into
crates must then be the one in git.
"""
import os
from pathlib import Path
import subprocess
import sys

here = Path(__file__).resolve().parent


def main(args):
    env = dict(os.environ)
    # The generator runs here. Flags for the packaged programs are not its own.
    for name in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_BUILD_TARGET", "RUSTC_WORKSPACE_WRAPPER"):
        env.pop(name, None)
    # Slint reads switches of its own (SLINT_SCALE_FACTOR, SLINT_LIVE_PREVIEW, …): none of them is in the inputs.
    env = {k: v for k, v in env.items() if not k.startswith(("CARGO_PROFILE_RELEASE_", "SLINT_"))}
    target = Path(env.pop("CARGO_TARGET_DIR", None) or here.parents[2] / "target").resolve() / "fly-ui-gen"
    config = env.get("GRINSIGHT_CARGO_CONFIG")
    command = ["cargo", "build", "--release", "--locked", "--offline", "--quiet",
               "--jobs", str(min(8, os.cpu_count() or 1)),
               "--manifest-path", str(here / "gen/Cargo.toml"), "--target-dir", str(target)]
    if config:
        command += ["--config", config]
    # In ui/app the workspace's own registry settings apply.
    code = subprocess.call(command, env=env, cwd=here)
    if code:
        return code
    program = target / "release" / ("fly-ui-gen.exe" if os.name == "nt" else "fly-ui-gen")
    return subprocess.call([str(program), str(here.parent), *args], env=env)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
