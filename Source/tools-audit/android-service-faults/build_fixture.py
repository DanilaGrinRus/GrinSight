"""Build only the QA APK, with the unchanged wallet service and its production uid checks."""
import argparse
import hashlib
import os
from pathlib import Path
import secrets
import subprocess
import tempfile
import zipfile

HERE = Path(__file__).resolve().parent
SOURCE = HERE.parents[1]
SDK = Path(r"C:\DHW\.toolchain\android-sdk")
BT = SDK / "build-tools/37.0.0"
JAR = SDK / "platforms/android-37.2/android.jar"
TARGET = Path(r"C:\DHW\ui-probe")
ANDROID = TARGET / "target-android-core/x86_64-linux-android/release"
UI = TARGET / "target-android-ui/x86_64-linux-android/release/libfly_ui.so"

def run(*args, env=None):
    subprocess.run([str(arg) for arg in args], check=True, env=env)

def main(out):
    out.mkdir(parents=True,exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out) as scratch:
        stage=Path(scratch)
        obj=stage/"classes"; obj.mkdir()
        java=sorted((SOURCE/"android/java").rglob("*.java"))+sorted(HERE.glob("*.java"))
        run("javac","-source","11","-target","11","-encoding","UTF-8","-nowarn","-classpath",JAR,"-d",obj,*java)
        dex=stage/"dex"; dex.mkdir()
        run(BT/"d8.bat","--release","--min-api","26","--lib",JAR,"--output",dex,*obj.rglob("*.class"))
        manifest=stage/"AndroidManifest.xml"
        manifest.write_text("""<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="org.grinsight.fly.serviceqa" android:versionCode="1" android:versionName="0.5.1-qa">
        <uses-permission android:name="android.permission.INTERNET"/>
        <uses-permission android:name="android.permission.ACCESS_NETWORK_STATE"/>
        <uses-permission android:name="android.permission.WAKE_LOCK"/>
        <uses-permission android:name="android.permission.CHANGE_WIFI_MULTICAST_STATE"/>
        <uses-permission android:name="android.permission.FOREGROUND_SERVICE"/>
        <uses-permission android:name="android.permission.FOREGROUND_SERVICE_SPECIAL_USE"/>
        <uses-permission android:name="android.permission.POST_NOTIFICATIONS"/>
        <instrumentation android:name="org.grinsight.qa.ServiceDelivery" android:targetPackage="org.grinsight.fly.serviceqa"/>
        <application android:label="GrinSight service QA" android:allowBackup="false" android:testOnly="true" android:extractNativeLibs="true">
          <activity android:name="org.grinsight.qa.SetupActivity" android:exported="false"/>
          <service android:name="org.grinsight.fly.CoreService" android:process=":core" android:exported="false" android:foregroundServiceType="specialUse">
            <property android:name="android.app.PROPERTY_SPECIAL_USE_FGS_SUBTYPE" android:value="Delivery integration test"/>
          </service>
          <activity android:name="org.grinsight.fly.FlyActivity" android:exported="true" android:launchMode="singleTop" android:configChanges="orientation|screenSize|screenLayout|keyboardHidden|uiMode|density">
            <meta-data android:name="android.app.lib_name" android:value="fly_ui"/>
          </activity>
        </application></manifest>""",encoding="utf-8")
        base=stage/"base.apk"
        run(BT/"aapt2.exe","link","-o",base,"--manifest",manifest,"-I",JAR,"--min-sdk-version","26","--target-sdk-version","36")
        compiler=SDK/"ndk/28.2.13676358/toolchains/llvm/prebuilt/windows-x86_64/bin/clang.exe"
        launcher=stage/"fixture-launcher"
        run(compiler,"--target=x86_64-linux-android26","-Os","-Wall","-Werror",HERE/"fixture_launcher.c","-o",launcher)
        libs={"libfly_paycore_host.so":launcher,"libfly_fixture_host.so":ANDROID/"fly-paycore-host","libfly_mailbox.so":ANDROID/"fly-mailbox","libfly_ui.so":UI}
        with zipfile.ZipFile(base,"a") as z:
            z.write(dex/"classes.dex","classes.dex")
            for name,path in libs.items(): z.write(path,"lib/x86_64/"+name)
        aligned=stage/"aligned.apk"; apk=out/"service-qa.apk"
        run(BT/"zipalign.exe","-P","16","-f","4",base,aligned)
        store=stage/"ephemeral-test-only.p12"
        signing_env=dict(os.environ, GRINSIGHT_FIXTURE_STORE_PASS=secrets.token_hex(16))
        run("keytool","-genkeypair","-noprompt","-storetype","PKCS12","-keystore",store,
            "-storepass:env","GRINSIGHT_FIXTURE_STORE_PASS","-keypass:env","GRINSIGHT_FIXTURE_STORE_PASS",
            "-alias","service-qa","-dname","CN=Isolated emulator test","-keyalg","RSA","-keysize","2048",
            "-validity","2",env=signing_env)
        # Use a throwaway signing identity known only to this build. The production key is irrelevant.
        run(BT/"apksigner.bat","sign","--ks",store,"--ks-pass","env:GRINSIGHT_FIXTURE_STORE_PASS",
            "--out",apk,aligned,env=signing_env)
        run(BT/"apksigner.bat","verify",apk)
        for name,path in {"service-qa.apk":apk,**libs,"CoreService.java":SOURCE/"android/java/org/grinsight/fly/CoreService.java"}.items():
            print(name,hashlib.sha256(path.read_bytes()).hexdigest())

if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__); p.add_argument("out",type=Path); main(p.parse_args().out)
