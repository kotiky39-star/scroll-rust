"""Type-check Java against official API 34, using XML-derived resource *names*.
This does not package, sign, install, or execute an Android application.
Usage: python3 tests/android-host-check.py /path/to/android.jar /path/to/jdk
"""
from pathlib import Path
from tempfile import TemporaryDirectory
import re
import subprocess
import sys
import xml.etree.ElementTree as ET

root = Path(__file__).resolve().parents[1]
jar, jdk = map(Path, sys.argv[1:3])
ns = "{http://schemas.android.com/apk/res/android}"
application = ET.parse(root / "android/AndroidManifest.xml").getroot().find("application")
target = next(a for a in application.findall("activity") if a.get(ns + "name") == ".ScrollActivity")
assert any(m.get(ns + "name") == "android.app.lib_name" and m.get(ns + "value") == "tush"
           for m in target.findall("meta-data"))
alias = next(a for a in application.findall("activity-alias")
             if a.get(ns + "name") == "android.app.NativeActivity")
assert any(m.get(ns + "name") == "android.app.lib_name" and m.get(ns + "value") == "tush"
           for m in alias.findall("meta-data"))
assert alias.get(ns + "targetActivity") == ".ScrollActivity"
assert any(a.get(ns+"name") == "android.intent.action.MAIN" for a in alias.iter("action"))
res = root / "android/res"
groups = {"id": set(), "layout": set(), "mipmap": set()}
for p in res.glob("*/*"):
    group = p.parent.name.split("-")[0]
    if group in groups:
        groups[group].add(p.stem)
    if p.suffix == ".xml":
        for element in ET.parse(p).getroot().iter():
            for value in element.attrib.values():
                if value.startswith("@+id/"):
                    groups["id"].add(value[5:])
with TemporaryDirectory() as w:
    w = Path(w)
    r = w / "R.java"
    items = ["package com.maxim.tush.rust; public final class R {"]
    n = 0
    for group, names in groups.items():
        items.append("public static final class " + group + " {")
        for name in sorted(names):
            assert re.fullmatch(r"[a-z][a-z0-9_]*", name), name
            n += 1
            items.append(f"public static final int {name} = {n};")
        items.append("}")
    r.write_text("\n".join(items + ["}"]))
    java_sources = sorted((root / "android/src").rglob("*.java"))
    subprocess.run([jdk/"bin/javac", "-source", "8", "-target", "8", "-encoding", "UTF-8",
                    "-bootclasspath", jar, "-d", w, r, *java_sources, root/"tests/ReaderKeysTest.java"],
                   check=True)
    subprocess.run([jdk/"bin/java", "-cp", w, "com.maxim.tush.rust.ReaderKeysTest"], check=True)
    print(f"PASS: {len(java_sources)} Java sources, {n} resource names; API 34 type-check only")
