"""Windows-only Bun tests with real sharing conflicts on the auth file and its lock."""
import ctypes
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import unittest
from contextlib import ExitStack
from ctypes import wintypes


@unittest.skipUnless(os.name == 'nt', 'requires Win32 file sharing')
class Sharing(unittest.TestCase):
    def test_auth_file_sharing(self):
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
            try { changeAuth(process.env.LOGIN, {type:'api'}); }
            catch (e) { console.error(e.code, e.syscall); process.exit(1); }
        '''

        def hold(handles, path, sharing):
            handle = create(str(path), 0x80000000, sharing, None, 3, 0, None)
            self.assertNotEqual(handle, ctypes.c_void_p(-1).value)
            handles.callback(kernel.CloseHandle, handle)

        for conflict in ('read', 'replace', 'unlock', 'persistent unlock', 'replace and unlock'):
            with self.subTest(conflict=conflict), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                path = root / 'plugin-auth.json'
                path.write_text('{"old":{"type":"api"}}', encoding='utf8')
                env = {name: directory for name in ['HOME', 'USERPROFILE', 'TMP', 'TEMP', 'XDG_CONFIG_HOME']}
                env.update(SystemRoot=os.environ['SystemRoot'], AUTH_MODULE=auth,
                           BUN_DISABLE_TELEMETRY='1', BUN_INSTALL_CACHE_DIR=str(root / 'cache'))
                lock = root / 'plugin-auth.json.lock'
                command = [bun, '--no-install', '-e', source]
                with ExitStack() as main, ExitStack() as locks:
                    # Share read/write but deny delete to hold the writer before rename.
                    hold(main, path, 0 if conflict == 'read' else 3)
                    with subprocess.Popen(command, cwd=root, env=dict(env, LOGIN='added'),
                                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
                        end = time.monotonic() + 4
                        while not lock.exists() and child.poll() is None and time.monotonic() < end:
                            time.sleep(.005)
                        self.assertTrue(lock.exists())
                        if conflict in ('read', 'replace'):
                            time.sleep(.12)
                        else:
                            hold(locks, lock, 3)
                        if conflict != 'replace and unlock':
                            main.close()
                        if conflict == 'unlock':
                            while True:
                                self.assertIsNone(child.poll(), 'writer exited while its lock was held')
                                self.assertLess(time.monotonic(), end)
                                try:
                                    if 'added' in json.loads(path.read_text(encoding='utf8')):
                                        break
                                except (PermissionError, FileNotFoundError):
                                    # The replacement can briefly make the path unavailable.
                                    pass
                                time.sleep(.005)
                            time.sleep(.09)
                            locks.close()
                        try:
                            _, err = child.communicate(timeout=5)
                        except subprocess.TimeoutExpired:
                            child.kill()
                            child.wait()
                            raise
                self.assertTrue((root / 'ready').exists())
                self.assertEqual(set(json.loads((root / 'plugin-auth.json.bak').read_text(encoding='utf8'))), {'old'})
                saved = set(json.loads(path.read_text(encoding='utf8')))
                if conflict in ('persistent unlock', 'replace and unlock'):
                    self.assertEqual(child.returncode, 1, err)
                    failed_write = conflict == 'replace and unlock'
                    syscall = b'rename' if failed_write else b'unlink'
                    self.assertRegex(err.strip(), rb'^(EBUSY|EPERM|EACCES) ' + syscall + b'$')
                    self.assertEqual(saved, {'old'} if failed_write else {'old', 'added'})
                    self.assertTrue(lock.exists())
                    continue
                self.assertEqual(saved, {'old', 'added'})
                self.assertEqual(child.returncode, 0, err)
                self.assertFalse(lock.exists())
                if conflict == 'unlock':
                    # Complete a second write well before the ten-second stale-lock cutoff.
                    subprocess.run(command, cwd=root, env=dict(env, LOGIN='next'), check=True, timeout=3)
                    self.assertEqual(set(json.loads(path.read_text(encoding='utf8'))), {'old', 'added', 'next'})
                    self.assertFalse(lock.exists())


if __name__ == '__main__':
    unittest.main()
