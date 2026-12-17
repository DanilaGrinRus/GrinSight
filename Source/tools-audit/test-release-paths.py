"""Check the actual rustc path transformation and the package gate."""
import json
import os
import shutil
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
import zipfile

HELPER = Path(__file__).resolve().parents[1] / "tools-release" / "build-paths.py"


class ReleasePaths(unittest.TestCase):
    @unittest.skipUnless(os.name == "nt", "MSVC only")
    def test_msvc_included_file(self):
        compiler = shutil.which("cl.exe")
        if not compiler:
            vs = Path(os.environ["ProgramFiles(x86)"]) / "Microsoft Visual Studio"
            tools = sorted(vs.glob("*/BuildTools/VC/Tools/MSVC/*/bin/Hostx64/x64/cl.exe"))
            if not tools:
                self.skipTest("MSVC not installed")
            compiler = str(tools[-1])
        with tempfile.TemporaryDirectory(prefix="Native build ") as tmp:
            root = Path(tmp)
            header = root / "sample.h"
            header.write_text("const char file_name[] = __FILE__;")
            (root / "sample.c").write_text(f'#include "{header.as_posix()}"\n')
            args = [compiler, "/nologo", "/c", "sample.c"]
            subprocess.run(args, cwd=root, check=True)
            obj = root / "sample.obj"
            self.assertIn(b"sample.h", obj.read_bytes())
            check = [sys.executable, str(HELPER), "check", tmp, str(obj)]
            self.assertEqual(subprocess.run(check, capture_output=True).returncode, 1)
            flags = json.loads(subprocess.check_output([sys.executable, str(HELPER), "msvc", tmp]))
            subprocess.run(args, cwd=root, env=dict(os.environ, _CL_=flags), check=True)
            self.assertTrue(b"/build/target" in obj.read_bytes().replace(b"\\", b"/"))
            self.assertEqual(subprocess.run(check, capture_output=True).returncode, 0)

    def test_remap(self):
        with tempfile.TemporaryDirectory(prefix="GrinSight build ") as tmp:
            root = Path(tmp)
            source = root / "sample.rs"
            source.write_text('#[no_mangle] pub extern "C" fn test_file() -> *const u8 { file!().as_ptr() }\n')
            tool = [sys.executable, str(HELPER)]
            env = dict(os.environ, RUSTFLAGS="-C opt-level=1")
            env.pop("CARGO_ENCODED_RUSTFLAGS", None)
            options = json.loads(subprocess.check_output(tool + ["json", tmp], env=env))
            encoded = subprocess.check_output(tool + ["encoded", tmp], env=env, text=True)
            self.assertEqual(options[:2], ["-C", "opt-level=1"])
            self.assertEqual(encoded.rstrip("\r\n").split("\x1f"), options)
            self.assertTrue(any(arg.endswith("=/build/cargo") for arg in options))
            self.assertTrue(any(arg.endswith("=/build/rustup") for arg in options))
            self.assertTrue(any(arg.endswith("=/build/grinsight") for arg in options))

            def gate(*files):
                result = subprocess.run(tool + ["check", tmp, *map(str, files)], capture_output=True)
                self.assertNotIn(tmp.encode(), result.stderr)
                return result.returncode

            obj = root / "sample.o"
            compiler = ["rustc", "--crate-type=lib", "--emit=obj", str(source), "-o", str(obj)]
            subprocess.run(compiler, check=True)
            self.assertEqual(gate(obj), 1)
            subprocess.run(compiler + options, check=True)
            self.assertTrue(b"/build/target" in obj.read_bytes().replace(b"\\", b"/"))
            self.assertEqual(gate(obj), 0)
            apk = root / "wallet.apk"
            with zipfile.ZipFile(apk, "w", zipfile.ZIP_DEFLATED) as z:
                z.writestr("lib/arm64-v8a/libui.so", obj.read_bytes())
                z.writestr("classes.dex", b"dummy")
            self.assertEqual(gate(apk), 0)
            with zipfile.ZipFile(apk, "a", zipfile.ZIP_DEFLATED) as z:
                z.writestr("lib/arm64-v8a/libhost.so", str(source).encode("utf-16le"))
            self.assertEqual(gate(apk), 1)
            self.assertEqual(gate(), 1)


if __name__ == "__main__":
    unittest.main()
