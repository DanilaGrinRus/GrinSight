"""Offline coverage of package selection. No release keys, network or Telegram session."""
import hashlib
from pathlib import Path
import runpy
import unittest
from unittest.mock import Mock, patch

import build


def release_fixture(ver):
    base = f"{build.BASE}/releases"
    prefix = f"{base}/download/v{ver}/"
    names = [f"GrinSight-{ver}-{suffix}" for suffix in build.SUFFIXES] + ["PKGBUILD"]
    if build.version(ver) >= (0, 5, 6, ""):
        names += [f"GrinSight-{ver}-linux-compat-{suffix}"
                  for suffix in ("amd64.deb", "x86_64.rpm", "x86_64.tar.gz")]
        names.append("PKGBUILD.compat")
    files = {name: name.encode() for name in names}
    files[build.SUMS] = "".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n"
                               for name, data in files.items()).encode()
    files[build.SIG] = bytes(64)
    assets = [dict(name=name, size=len(data), state="uploaded", browser_download_url=prefix + name,
                   digest="sha256:" + hashlib.sha256(data).hexdigest()) for name, data in files.items()]
    release = dict(tag_name="v" + ver, html_url=f"{base}/tag/v{ver}",
                   draft=False, prerelease=False, assets=assets)
    return release, {prefix + name: data for name, data in files.items()}


class Downloads(unittest.TestCase):
    def test_pages(self):
        for ver, count in [("0.5.5", 8), ("0.5.6", 12)]:
            release, files = release_fixture(ver)
            with patch.object(build, "authenticate") as authenticate:
                _, packages = build.verified(release, lambda url, limit: files[url])
                authenticate.assert_called_once()
            self.assertEqual(len(packages), count)
            for page in ["index.html", "en/index.html"]:
                source = (build.SITE / page).read_text(encoding="utf-8")
                html = build.render(source, ver, packages, page == "index.html")
                self.assertEqual(html.count('class="platform"'), 4)
                self.assertEqual(html.count(f'data-release-notes href="{build.BASE}/blob/v{ver}/Documents/RELEASE-{ver}.md#'), 1)
                self.assertEqual("glibc 2.28" in html, ver == "0.5.5")
                self.assertEqual("PKGBUILD.compat" in html, ver == "0.5.6")
                for name, (digest, _) in packages.items():
                    self.assertEqual(html.count(f'/download/v{ver}/{name}" data-sha="{digest}"'), 1)

    def test_release_without_mac(self):
        def checked(ver, mac):
            release, files = release_fixture(ver)
            if not mac:
                name = f"GrinSight-{ver}-{build.MAC}"
                release["assets"] = [a for a in release["assets"] if a["name"] != name]
            with patch.object(build, "authenticate"):
                return release, build.verified(release, lambda url, limit: files[url])[1]

        with self.assertRaisesRegex(ValueError, "Missing or invalid asset"):
            checked("0.6.5", False)
        fresh, packages = checked("0.6.5T", False)
        older, former = checked("0.6.5", True)
        oldest, _ = checked("0.6.4", True)
        self.assertEqual(len(packages), 11)
        self.assertIs(build.newest_with_mac([fresh, oldest, older], "0.6.5T"), older)
        with self.assertRaisesRegex(ValueError, "No earlier release"):
            build.newest_with_mac([fresh], "0.6.5T")
        digest, size = former[f"GrinSight-0.6.5-{build.MAC}"]
        for page in ["index.html", "en/index.html"]:
            source = (build.SITE / page).read_text(encoding="utf-8")
            html = build.render(source, "0.6.5T", packages, page == "index.html", ("0.6.5", digest, size, build.MAC))
            self.assertEqual(html.count(f'/download/v0.6.5/GrinSight-0.6.5-{build.MAC}" data-sha="{digest}"'), 1)
            self.assertNotIn(f"GrinSight-0.6.5T-{build.MAC}", html)
            self.assertEqual(html.count('class="asset"'), 12)
            self.assertEqual(html.count(f'{build.BASE}/releases/tag/v0.6.5"'), 1)
            # the page itself names the last version for the systems before macOS 26
            self.assertRegex(html, r'/releases/tag/v0\.6\.5T">(?:версия|version) 0\.6\.5T</a>')
            with self.assertRaisesRegex(ValueError, "one source expected"):
                build.render(source, "0.6.5T", packages, page == "index.html")

    def test_intel_mac(self):
        release, files = release_fixture("0.6.5T")
        name, data = f"GrinSight-0.6.5T-{build.INTEL}", b"intel"
        prefix = f"{build.BASE}/releases/download/v0.6.5T/"
        digest = hashlib.sha256(data).hexdigest()
        files[prefix + build.SUMS] += f"{digest}  {name}\n".encode()
        for asset in release["assets"]:
            if asset["name"] == build.SUMS:
                asset.update(size=len(files[prefix + build.SUMS]), digest="sha256:" + hashlib.sha256(files[prefix + build.SUMS]).hexdigest())
        release["assets"].append(dict(name=name, size=len(data), state="uploaded",
                                      browser_download_url=prefix + name, digest="sha256:" + digest))
        with patch.object(build, "authenticate"):
            _, packages = build.verified(release, lambda url, limit: files[url])
        self.assertEqual(len(packages), 13)
        for page in ["index.html", "en/index.html"]:
            source = (build.SITE / page).read_text(encoding="utf-8")
            html = build.render(source, "0.6.5T", packages, page == "index.html")
            self.assertEqual(html.count(f'/download/v0.6.5T/{name}" data-sha="{digest}"'), 1)
            self.assertEqual(html.count(f'GrinSight-0.6.5T-{build.MAC}" data-sha='), 1)
            self.assertEqual(html.count(' · Intel</h3>'), 1)

    def test_one_package_for_both_processors(self):
        def swapped(ver, extra=()):
            release, files = release_fixture(ver)
            old, name = f"GrinSight-{ver}-{build.MAC}", f"GrinSight-{ver}-{build.UNIVERSAL}"
            prefix = f"{build.BASE}/releases/download/v{ver}/"
            data, sums = b"both", files[prefix + build.SUMS].decode().splitlines()
            digest = hashlib.sha256(data).hexdigest()
            sums = [line for line in sums if not line.endswith(old)] + [f"{digest}  {name}"]
            kept = [asset for asset in release["assets"] if asset["name"] != old or old in extra]
            kept.append(dict(name=name, size=len(data), state="uploaded",
                             browser_download_url=prefix + name, digest="sha256:" + digest))
            files[prefix + build.SUMS] = ("\n".join(sums) + "\n").encode()
            for asset in kept:
                if asset["name"] == build.SUMS:
                    asset.update(digest="sha256:" + hashlib.sha256(files[prefix + build.SUMS]).hexdigest())
            release["assets"] = kept
            with patch.object(build, "authenticate"):
                return release, name, digest, build.verified(release, lambda url, limit: files[url])[1]

        release, name, digest, packages = swapped("0.6.7")
        self.assertEqual(len(packages), 12)
        for page, title in [("index.html", "macOS 26 и новее · Apple silicon, macOS 15 и новее · Intel"),
                            ("en/index.html", "macOS 26+ · Apple silicon, macOS 15+ · Intel")]:
            source = (build.SITE / page).read_text(encoding="utf-8")
            html = build.render(source, "0.6.7", packages, page == "index.html")
            self.assertEqual(html.count(f'/download/v0.6.7/{name}" data-sha="{digest}"'), 1)
            self.assertEqual(html.count(f"<h3>{title}</h3>"), 1)
            self.assertNotIn(f"GrinSight-0.6.7-{build.MAC}", html)
            self.assertEqual(html.count('class="platform"'), 4)
        with self.assertRaisesRegex(ValueError, "for both processors, or one for each"):
            swapped("0.6.7", {f"GrinSight-0.6.7-{build.MAC}"})
        # a later release without a Mac package offers this one
        self.assertIs(build.newest_with_mac([release], "0.6.8"), release)
        fresh, files = release_fixture("0.6.8")
        fresh["assets"] = [a for a in fresh["assets"] if not a["name"].endswith(build.MAC)]
        with patch.object(build, "authenticate"):
            _, later = build.verified(fresh, lambda url, limit: files[url])
        source = (build.SITE / "index.html").read_text(encoding="utf-8")
        html = build.render(source, "0.6.8", later, True, ("0.6.7", *packages[name], build.UNIVERSAL))
        self.assertEqual(html.count(f'/download/v0.6.7/{name}" data-sha="{digest}"'), 1)

    def test_size_limit_is_that_of_the_wallet(self):
        wallet = build.SITE.parent / "Source/update/src/lib.rs"
        if wallet.exists():  # the site is built without the sources of the wallet
            self.assertIn("MAX_ASSET_BYTES: u64 = 300 * 1024 * 1024;", wallet.read_text(encoding="utf-8"))
        limit = 300 * 1024 * 1024
        for size, fits in [(193_929_764, True), (limit, True), (limit + 1, False), (0, False)]:
            release, files = release_fixture("0.6.8")
            next(a for a in release["assets"] if a["name"].endswith(build.MAC))["size"] = size
            with patch.object(build, "authenticate"):
                if fits:
                    build.verified(release, lambda url, limit: files[url])
                else:
                    with self.assertRaisesRegex(ValueError, "Missing or invalid asset"):
                        build.verified(release, lambda url, limit: files[url])

    def test_incomplete_or_mismatched_compat_files(self):
        for name in ["GrinSight-0.5.6-linux-compat-amd64.deb", "PKGBUILD.compat"]:
            release, files = release_fixture("0.5.6")
            asset = next(a for a in release["assets"] if a["name"] == name)
            asset["digest"] = "sha256:" + "0" * 64
            with patch.object(build, "authenticate"), self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
                build.verified(release, lambda url, limit: files[url])
            release["assets"].remove(asset)
            with self.assertRaisesRegex(ValueError, "Missing or invalid asset"):
                build.verified(release, lambda url, limit: files[url])

    def test_telegram_prefers_standard_deb(self):
        path = Path(__file__).resolve().parents[1] / "scripts" / "telegram_mirror.py"
        with patch.dict("sys.modules", {name: Mock() for name in
                                       ("telethon", "telethon.tl.tlobject", "telethon.sessions")}):
            select = runpy.run_path(str(path))["album_assets"]
        standard = {"name": "GrinSight-0.5.6-linux-amd64.deb"}
        compat = {"name": "GrinSight-0.5.6-linux-compat-amd64.deb"}
        self.assertEqual(select([compat, standard]), [standard])
        self.assertEqual(select([standard, compat]), [standard])
        self.assertEqual(select([compat]), [])


if __name__ == "__main__":
    unittest.main()
