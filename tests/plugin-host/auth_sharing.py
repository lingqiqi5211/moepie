"""Windows-only Bun smoke test with a real, short-lived file sharing conflict."""
import ctypes
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import unittest
from ctypes import wintypes


@unittest.skipUnless(os.name == 'nt', 'requires Win32 file sharing')
class Sharing(unittest.TestCase):
    def test_update_during_a_short_read_or_replace_conflict(self):
        kernel = ctypes.WinDLL('kernel32', use_last_error=True)
        create = kernel.CreateFileW
        create.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD,
                           wintypes.LPVOID, wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
        create.restype = wintypes.HANDLE
        kernel.CloseHandle.argtypes = [wintypes.HANDLE]
        auth = (Path(__file__).resolve().parents[2] / 'plugin-host/src/auth.ts').as_uri()
        bun = os.environ.get('MOEPIE_TEST_BUN') or shutil.which('bun')
        self.assertTrue(bun)
        source = '''
            const {changeAuth} = await import(process.env.AUTH_MODULE);
            await Bun.write('ready', '1');
            try { changeAuth('added', {type:'api'}); }
            catch (e) { console.error(e.code); process.exit(1); }
        '''
        for sharing in (0, 3):  # exclusive read, then allow read/write but block replacement
            with self.subTest(sharing=sharing), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                path = root / 'plugin-auth.json'
                path.write_text('{"old":{"type":"api"}}', encoding='utf8')
                env = {name: directory for name in ['HOME', 'USERPROFILE', 'TMP', 'TEMP', 'XDG_CONFIG_HOME']}
                env.update(SystemRoot=os.environ['SystemRoot'], AUTH_MODULE=auth,
                           BUN_DISABLE_TELEMETRY='1', BUN_INSTALL_CACHE_DIR=str(root / 'cache'))
                handle = create(str(path), 0x80000000, sharing, None, 3, 0, None)
                self.assertNotEqual(handle, ctypes.c_void_p(-1).value)
                with subprocess.Popen([bun, '--no-install', '-e', source], cwd=root, env=env,
                                      stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
                    try:
                        end = time.monotonic() + 4
                        while not (root / 'ready').exists() and child.poll() is None and time.monotonic() < end:
                            time.sleep(.005)
                        time.sleep(.12)
                    finally:
                        kernel.CloseHandle(handle)
                    try:
                        _, err = child.communicate(timeout=5)
                    except subprocess.TimeoutExpired:
                        child.kill()
                        child.wait()
                        raise
                    self.assertTrue((root / 'ready').exists())
                    self.assertEqual(child.returncode, 0, err)
                self.assertEqual(set(json.loads(path.read_text(encoding='utf8'))), {'old', 'added'})
                self.assertEqual(set(json.loads((root / 'plugin-auth.json.bak').read_text(encoding='utf8'))), {'old'})
                self.assertFalse((root / 'plugin-auth.json.lock').exists())


if __name__ == '__main__':
    unittest.main()
