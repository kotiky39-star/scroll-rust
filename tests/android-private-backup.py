"""Check the OS backup policy without building/installing an APK or touching device data."""
from pathlib import Path
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
ANDROID = '{http://schemas.android.com/apk/res/android}'
app = ET.parse(ROOT / 'android/AndroidManifest.xml').getroot().find('application')
assert app is not None
assert app.get(ANDROID+'allowBackup') == 'false'
assert app.get(ANDROID+'fullBackupContent') == 'false'
assert app.get(ANDROID+'dataExtractionRules') == '@xml/private_extraction_rules'
rules = ET.parse(ROOT / 'android/res/xml/private_extraction_rules.xml').getroot()
assert rules.tag == 'data-extraction-rules'
assert {s.tag for s in rules} == {'cloud-backup', 'device-transfer'}
domains = {'root', 'file', 'database', 'sharedpref', 'external', 'device_root', 'device_file', 'device_database', 'device_sharedpref'}
for scope in rules:
    assert len(scope) == len(domains)
    assert {exclude.get('domain') for exclude in scope} == domains
    assert all(exclude.tag == 'exclude' and exclude.get('path') == '.' for exclude in scope)
print('PASS: Android backup disabled; 9 private domains excluded for both cloud backup and device transfer')
