"""Build a test-only APK with an ephemeral key and no wallet native libraries."""
import argparse
import hashlib
import os
from pathlib import Path
import secrets
import subprocess
import tempfile
import zipfile


def build(sdk, out):
    here = Path(__file__).resolve().parent
    source = here.parents[1] / "java"
    tools = sdk / "build-tools/37.0.0"
    jar = sdk / "platforms/android-37.2/android.jar"
    out.mkdir(parents=True, exist_ok=True)

    def run(*args, env=None):
        subprocess.run([str(arg) for arg in args], check=True, env=env)

    with tempfile.TemporaryDirectory(dir=out) as scratch:
        stage = Path(scratch)
        obj, dex = stage / "classes", stage / "dex"
        obj.mkdir()
        dex.mkdir()
        java = sorted(source.rglob("*.java")) + sorted(here.glob("*.java"))
        run("javac", "-source", "11", "-target", "11", "-encoding", "UTF-8", "-nowarn",
            "-classpath", jar, "-d", obj, *java)
        classes = obj / "org/grinsight/fly"
        files = [f for f in classes.glob("*.class")
                 if f.stem.split("$")[0] in {"BoardPhotoCapture", "PhotoSource", "FileExports", "LogDownload", "ExportWriter", "CopyFolder", "CopyTree", "ExportActivity", "ExportCheck"}]
        run(tools / "d8.bat", "--release", "--min-api", "29", "--lib", jar, "--output", dex, *files)
        base, aligned = stage / "base.apk", stage / "aligned.apk"
        run(tools / "aapt2.exe", "link", "-o", base, "--manifest", here / "AndroidManifest.xml",
            "-I", jar, "--min-sdk-version", "29", "--target-sdk-version", "36")
        with zipfile.ZipFile(base, "a") as archive:
            archive.write(dex / "classes.dex", "classes.dex")
        run(tools / "zipalign.exe", "-f", "4", base, aligned)
        store = stage / "ephemeral.p12"
        env = dict(os.environ, QA_EXPORT_STORE_PASS=secrets.token_hex(16))
        run("keytool", "-genkeypair", "-noprompt", "-storetype", "PKCS12", "-keystore", store,
            "-storepass:env", "QA_EXPORT_STORE_PASS", "-keypass:env", "QA_EXPORT_STORE_PASS",
            "-alias", "export-qa", "-dname", "CN=Isolated export test", "-keyalg", "RSA",
            "-keysize", "2048", "-validity", "2", env=env)
        apk = out / "export-qa.apk"
        run(tools / "apksigner.bat", "sign", "--ks", store, "--ks-pass", "env:QA_EXPORT_STORE_PASS",
            "--out", apk, aligned, env=env)
        run(tools / "apksigner.bat", "verify", apk)
        for path in [apk, *(f for f in java if f.stem in {"BoardPhotoCapture", "PhotoSource", "FileExports", "LogDownload", "ExportWriter", "CopyFolder", "CopyTree", "FlyActivity", "ExportActivity", "ExportCheck"})]:
            print(path.name, hashlib.sha256(path.read_bytes()).hexdigest())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sdk", type=Path)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    build(args.sdk, args.out)
