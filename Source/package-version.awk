# Read the public version from the wallet; derive package-manager fields.
# Run: awk -v field=display -f package-version.awk ui/app/src/lib.rs
/^pub const APP_VERSION: &str = "/ {
    count++
    version = $0
    sub(/^pub const APP_VERSION: &str = "/, "", version)
    if (!sub(/";\r?$/, "", version)) invalid = 1
}
END {
    if (count != 1 || invalid) exit 1
    numeric = version
    rank = 0
    if (numeric ~ /[A-Z]$/) {
        rank = index("ABCDEFGHIJKLMNOPQRSTUVWXYZ", substr(numeric, length(numeric)))
        sub(/[A-Z]$/, "", numeric)
    }
    if (split(numeric, p, "[.]") != 3) exit 1
    for (i = 1; i <= 3; i++)
        if (p[i] !~ /^[0-9]+$/ || length(p[i]) > 2 || p[i] ~ /^0[0-9]/) exit 1
    serial = (p[1] * 100 + p[2]) * 100 + p[3]
    # Published v0.4.7A used Android 407, macOS 0.4.7 and DEB/RPM 0.4.7A.
    if (serial < 408) exit 1
    # One slot for the unlettered release and 26 for letter revisions.
    code = 408 + (serial - 408) * 27 + rank
    values["display"] = version
    values["mac"] = (serial > 500 || (serial == 500 && rank > 0)) ? "macos-arm64" : "macos-universal"
    values["numeric"] = numeric
    values["revision"] = rank + 1
    values["deb"] = numeric "-" (rank + 1)
    # The pre-release 0.5.3T APK already used 2993. Keep that upgrade
    # path open without changing other platforms or earlier releases.
    android_code = code + ((serial > 503 || (serial == 503 && rank >= 2)) ? 19 : 0)
    values["android"] = sprintf("%d", android_code)
    values["bundle"] = sprintf("%d.%d.%d", 1 + int(code / 10000), int(code / 100) % 100, code % 100)
    values["windows"] = numeric "." rank
    if (field != "") {
        if (!(field in values)) exit 1
        print values[field]
    } else {
        printf "{\"display\":\"%s\",\"numeric\":\"%s\",\"revision\":%d,\"deb\":\"%s\",", version, numeric, values["revision"], values["deb"]
        printf "\"android\":%d,\"bundle\":\"%s\",\"windows\":\"%s\"}\n", android_code, values["bundle"], values["windows"]
    }
}

