"""Render the static Pages artifact from a signed GrinSight release."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time
import urllib.request

SITE = Path(__file__).resolve().parents[2] / "site"
REPO = "DanilaGrinRus/GrinSight"
BASE = f"https://github.com/{REPO}"
# Same Ed25519 public key as Source/update/src/lib.rs. Rotate by reviewed commit only.
KEY = bytes.fromhex("a58e7e2953b6c71c0cfa27e82d0f6193c18b49efa78f8948ab13cba5cc3d0160")
SUMS = "SHA256SUMS.txt"
SIG = SUMS + ".sig"
# From 0.6.5T a release may have no Mac package. The page then offers the last one that has it.
MAC = "macos-arm64.dmg"
MAC_OPTIONAL_FROM = (0, 6, 5, "T")
# Up to 0.5.0 the universal package was of another kind and is not offered any more.
MAC_FROM = (0, 5, 0, "A")
# A package of its own for a Mac with an Intel processor, not in every release.
INTEL = "macos-x64.dmg"
# One package for both processors, in place of the two (0.6.7).
UNIVERSAL = "macos-universal.dmg"
SUFFIXES = (
    "windows-x64-setup.exe", "windows-x64-portable.exe", MAC,
    "linux-amd64.deb", "linux-x86_64.rpm", "linux-x86_64.tar.gz",
    "android-arm64.apk",
)
LINUX_COMPAT_FROM = (0, 5, 6, "")
LINUX_COMPAT_SUFFIXES = ("linux-compat-amd64.deb", "linux-compat-x86_64.rpm", "linux-compat-x86_64.tar.gz")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def mac_suffix(names, ver):
    """The kind of Mac package the page offers first in this release, if it has one."""
    return next((kind for kind in (UNIVERSAL, MAC) if f"GrinSight-{ver}-{kind}" in names), None)


def version(value):
    match = re.fullmatch(r"([0-9]+)\.([0-9]+)\.([0-9]+)([A-Z]?)", value)
    require(match, "Unexpected version")
    return (*map(int, match.groups()[:3]), match[4])


def download(url, limit):
    request = urllib.request.Request(url, headers={"User-Agent": "GrinSight-Pages"})
    with urllib.request.urlopen(request, timeout=30) as response:
        data = response.read(limit + 1)
        require(response.status == 200 and 0 < len(data) <= limit, "Bad release response")
        return data


def latest():
    endpoint = f"repos/{REPO}/releases/latest"
    if os.environ.get("GH_TOKEN"):
        return json.loads(subprocess.check_output(["gh", "api", endpoint], timeout=40))
    return json.loads(download(f"https://api.github.com/{endpoint}", 1024 * 1024))


def last_with_mac(ver):
    endpoint = f"repos/{REPO}/releases?per_page=30"
    if os.environ.get("GH_TOKEN"):
        found = json.loads(subprocess.check_output(["gh", "api", endpoint], timeout=40))
    else:
        found = json.loads(download(f"https://api.github.com/{endpoint}", 8 * 1024 * 1024))
    return newest_with_mac(found, ver)


def newest_with_mac(releases, ver):
    fits = {}
    for release in releases:
        old = release["tag_name"].removeprefix("v")
        if (release["draft"] or release["prerelease"]
                or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+[A-Z]?", old) or version(old) >= version(ver)):
            continue
        if version(old) >= MAC_FROM and mac_suffix({asset["name"] for asset in release["assets"]}, old):
            fits[version(old)] = release
    require(fits, "No earlier release with a Mac package")
    return fits[max(fits)]


def authenticate(data, signature):
    require(len(signature) == 64, "Invalid signature length")
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        # DER SubjectPublicKeyInfo for Ed25519 (RFC 8410).
        (root / "public.der").write_bytes(bytes.fromhex("302a300506032b6570032100") + KEY)
        (root / SUMS).write_bytes(data)
        (root / SIG).write_bytes(signature)
        subprocess.run(["openssl", "pkeyutl", "-verify", "-pubin", "-keyform", "DER",
                        "-inkey", "public.der", "-rawin", "-in", SUMS, "-sigfile", SIG],
                       cwd=root, check=True, timeout=15)


def verified(release, read=download):
    tag = release["tag_name"]
    ver = tag.removeprefix("v")
    version(ver)
    require(not release["draft"] and not release["prerelease"] and tag == "v" + ver
            and release["html_url"] == f"{BASE}/releases/tag/{tag}", "Unexpected release")
    prefix = f"{BASE}/releases/download/{tag}/"
    names = {f"GrinSight-{ver}-{suffix}" for suffix in SUFFIXES} | {"PKGBUILD"}
    if version(ver) >= LINUX_COMPAT_FROM:
        names.update(f"GrinSight-{ver}-{suffix}" for suffix in LINUX_COMPAT_SUFFIXES)
        names.add("PKGBUILD.compat")
    files = {}
    for asset in release["assets"]:
        name = asset["name"]
        require(name not in files, "Duplicate release asset")
        files[name] = asset
    mac = f"GrinSight-{ver}-{MAC}"
    if version(ver) >= MAC_OPTIONAL_FROM and mac not in files:
        names.discard(mac)
    for kind in (INTEL, UNIVERSAL):
        if f"GrinSight-{ver}-{kind}" in files:
            names.add(f"GrinSight-{ver}-{kind}")
    require(f"GrinSight-{ver}-{UNIVERSAL}" not in names or not names & {mac, f"GrinSight-{ver}-{INTEL}"},
            "One Mac package for both processors, or one for each")
    for name in names | {SUMS, SIG}:
        asset = files.get(name)
        require(asset and asset["state"] == "uploaded" and
                asset["browser_download_url"] == prefix + name and
                0 < asset["size"] <= 180 * 1024 * 1024, "Missing or invalid asset: " + name)
    manifest = read(prefix + SUMS, 65536)
    signature = read(prefix + SIG, 64)
    authenticate(manifest, signature)
    for name, content in [(SUMS, manifest), (SIG, signature)]:
        require(files[name]["digest"] == "sha256:" + hashlib.sha256(content).hexdigest(),
                "Stale signature or manifest metadata")
    hashes = {}
    for line in manifest.decode("utf-8").splitlines():
        match = re.fullmatch(r"([0-9a-f]{64})  ([a-zA-Z0-9_.-]+)", line)
        require(match, "Invalid checksum record")
        digest, name = match.groups()
        require(name not in hashes, "Duplicate checksum")
        hashes[name] = digest
    for name in names:
        require(name in hashes and files[name]["digest"] == "sha256:" + hashes[name],
                "Signed SHA-256 mismatch: " + name)
    return ver, {name: (hashes[name], files[name]["size"]) for name in names}


def size_label(size, ru):
    if size < 1048576:
        return str(size) + (" Б" if ru else " B")
    number = f"{size / 1048576:.1f}"
    return number.replace(".", ",") + " МБ" if ru else number + " MB"


def linux_variants(html):
    # Reuse the localized package rows. Both sets still pass through the signed
    # manifest lookup below, including the separate digest of each Arch recipe.
    match = re.search(r'(<div class="platform" id="os-2">)<h3>[^<]+</h3>'
                      r'(.*?)<template id="linux-variants">(.*?)</template>', html, re.S)
    require(match, "Missing Linux download template")
    platform, standard, layout = match.groups()
    compat = (standard.replace("-linux-", "-linux-compat-")
              .replace('/PKGBUILD"', '/PKGBUILD.compat"').replace(">PKGBUILD<", ">PKGBUILD.compat<"))
    layout = layout.replace("<!--standard-->", standard).replace("<!--compat-->", compat)
    return html[:match.start()] + platform + layout + html[match.end():]


def render(html, ver, packages, ru, mac=None):
    """`mac` is (version, digest, size, kind) when the Mac package comes from an earlier release."""
    old = re.search(r'<meta name="gs-version" content="([^"]+)">', html)[1]
    require(version(ver) >= version(old), "Latest release is older than the site")
    if version(old) < LINUX_COMPAT_FROM <= version(ver):
        html = linux_variants(html)
    kind = mac[3] if mac else mac_suffix(packages, ver) or MAC
    if kind == UNIVERSAL:
        html, count = re.subn(r'(<div class="platform" id="os-1"><h3>)[^<]+(</h3>.*?-macos-)arm64(\.dmg")',
                              lambda m: m[1] + ("macOS 26 и новее · Apple silicon, macOS 15 и новее · Intel" if ru
                                                else "macOS 26+ · Apple silicon, macOS 15+ · Intel") + m[2] + "universal" + m[3],
                              html, count=1, flags=re.S)
        require(count == 1, "Missing Mac download block")
    if f"GrinSight-{ver}-{INTEL}" in packages:
        least = 26 if version(ver) >= (0, 6, 6, "") else 11
        title = f"macOS {least} и новее · Intel" if ru else f"macOS {least}+ · Intel"
        html, count = re.subn(r'<div class="package"><a class="asset" href="[^"]*-macos-arm64\.dmg".*?</a></div>',
                              lambda m: f'{m[0]}<h3>{title}</h3>{m[0].replace(MAC, INTEL)}', html, flags=re.S)
        require(count == 1, "Missing Mac download block")
    tag_url = f"{BASE}/releases/tag/v{ver}"
    before = f"{BASE}/releases/download/v{old}/"
    after = f"{BASE}/releases/download/v{ver}/"
    seen = set()
    require((mac is None) == (mac_suffix(packages, ver) is not None), "Mac package: one source expected")
    if mac:
        packages = {**packages, f"GrinSight-{ver}-{kind}": mac[1:3]}

    def replace_package(match):
        url, middle, tail = match.groups()
        require(url.startswith(before), "Unexpected download location")
        name = url[len(before):].replace(f"GrinSight-{old}-", f"GrinSight-{ver}-")
        require(name in packages and name not in seen, "Unexpected package: " + name)
        seen.add(name)
        digest, size = packages[name]
        link = after + name
        if mac and name == f"GrinSight-{ver}-{kind}":
            link = f"{BASE}/releases/download/v{mac[0]}/GrinSight-{mac[0]}-{kind}"
        return (f'<a class="asset" href="{link}" data-sha="{digest}"' +
                middle + size_label(size, ru) + tail)

    pattern = (r'<a class="asset" href="([^"]+)" data-sha="[a-f0-9]{64}"'
               r'((?:(?!</a>).)*?<span class="file-meta"><span>)[^<]*(</span>)')
    html = re.sub(pattern, replace_package, html, flags=re.S)
    require(seen == set(packages) and html.count('class="asset"') == len(seen),
            "Download template and release disagree")
    for name in (SUMS, SIG):
        require(html.count(f'href="{before}{name}"') == 1, "Missing checksum link")
        html = html.replace(f'href="{before}{name}"', f'href="{after}{name}"')
    html = html.replace(f'name="gs-version" content="{old}"',
                        f'name="gs-version" content="{ver}"')
    html = re.sub(r'<span data-release-version>[^<]+',
                  lambda m: m[0].replace(old, ver), html)
    for tail in (f"releases/tag/v{old}", f"archive/refs/tags/v{old}.zip", f"blob/v{old}/NOTICE.md"):
        html = html.replace(BASE + "/" + tail, BASE + "/" + tail.replace(old, ver))
    # The notes are taken at the tag: they are there as soon as the release is.
    notes = f'data-release-notes href="{BASE}/blob/v{old}/Documents/RELEASE-{old}.md#'
    require(html.count(notes) == 1, "Missing link to the release notes")
    html = html.replace(notes, notes.replace(old, ver))
    if ver != old:
        # Only the download UI tracks latest. Preserve dated lessons and changelog.
        html = html.replace('href="#new" class="version"', f'href="{tag_url}" class="version"')
    if mac:
        note = (f"Для Mac пока версия {mac[0]}. Её контрольная сумма и подпись лежат на " if ru
                else f"The Mac version is still {mac[0]}. Its checksum and signature are on ")
        page = "странице того выпуска" if ru else "the page of that release"
        html, count = re.subn(r'(<div class="platform" id="os-1"><h3>[^<]+</h3>)',
                              lambda m: f'{m[1]}<p class="micro">{note}<a href="{BASE}/releases/tag/v{mac[0]}">{page}</a>.</p>', html)
        require(count == 1, "Missing Mac download block")
    require(html.count(after) == len(packages) + 2 - bool(mac) and tag_url in html, "Bad release links")
    return html


def build():
    for attempt in range(3):
        try:
            ver, packages = verified(latest())
            mac = None
            if not mac_suffix(packages, ver):
                old, earlier = verified(last_with_mac(ver))
                kind = mac_suffix(earlier, old)
                mac = (old, *earlier[f"GrinSight-{old}-{kind}"], kind)
            break
        except (OSError, KeyError, ValueError, subprocess.SubprocessError) as exc:
            if attempt == 2:
                raise
            print(f"Release not ready ({exc}), retrying", flush=True)
            time.sleep(15 * (attempt + 1))
    pages = {}
    for rel in ("index.html", "en/index.html"):
        path = SITE / rel
        pages[path] = render(path.read_text(encoding="utf-8"), ver, packages, rel == "index.html", mac)
    for path, html in pages.items():
        path.write_text(html, encoding="utf-8", newline="\n")
    print(f"Verified Ed25519 and {len(packages)} SHA-256 digests for v{ver}. Rendered RU and EN.")


if __name__ == "__main__":
    build()
