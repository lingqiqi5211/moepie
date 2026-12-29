//! Keep a native Windows console in VT raw input mode while the Rust stand-in
//! reads the actual bytes relayed through ConPTY.
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, Stdio},
};

const RUNTIME: &str = "d2-synthetic-bun-path";
const RELAY: &str = r#"
import { dlopen, ptr } from 'bun:ffi';
import { writeSync } from 'node:fs';
const api = dlopen('kernel32.dll', {
  GetStdHandle: { args: ['u32'], returns: 'u64' },
  GetConsoleMode: { args: ['u64', 'ptr'], returns: 'i32' },
  SetConsoleMode: { args: ['u64', 'u32'], returns: 'i32' },
  ReadConsoleW: { args: ['u64', 'ptr', 'u32', 'ptr', 'ptr'], returns: 'i32' },
});
const { GetStdHandle, GetConsoleMode, SetConsoleMode, ReadConsoleW } = api.symbols;
const STD_INPUT_HANDLE = 0xfffffff6;
const INVALID_HANDLE_VALUE = 0xffffffffffffffffn;
const COOKED_INPUT = 0x1 | 0x2 | 0x4;
const VIRTUAL_TERMINAL_INPUT = 0x200;
const handle = GetStdHandle(STD_INPUT_HANDLE);
const original = new Uint32Array(1);
if (!handle || handle === INVALID_HANDLE_VALUE || !GetConsoleMode(handle, ptr(original))) {
  throw Error('synthetic ConPTY stdin is not a console input handle');
}
if (!SetConsoleMode(handle, (original[0] & ~COOKED_INPUT) | VIRTUAL_TERMINAL_INPUT)) {
  throw Error('cannot enable synthetic ConPTY VT input');
}
const units = new Uint16Array(512);
const read = new Uint32Array(1);
let paste = '', sent = 0;
try {
  writeSync(1, 'ready\n');
  while (!paste.endsWith('\x1b[201~\r')) {
    if (!ReadConsoleW(handle, ptr(units), units.length, ptr(read), null) || !read[0]) {
      throw Error('cannot read synthetic ConPTY VT input');
    }
    const chunk = String.fromCharCode(...units.subarray(0, read[0]));
    paste += chunk;
    if (Buffer.byteLength(paste) > 4096) throw Error('synthetic ConPTY paste is too long');
    // Forward complete UTF-16 sequences while the gateway waits for the
    // terminal to acknowledge each image before sending the next paste.
    const end = /[\uD800-\uDBFF]$/.test(paste) ? paste.length - 1 : paste.length;
    if (end > sent) writeSync(1, paste.slice(sent, end));
    sent = end;
  }
} finally {
  if (!SetConsoleMode(handle, original[0])) throw Error('cannot restore synthetic ConPTY input mode');
}
"#;

pub(super) fn install(root: &Path) {
    let requested = env::var_os("MOEPIE_TEST_BUN").unwrap_or_else(|| "bun".into());
    let requested = PathBuf::from(requested);
    let executable = if requested.components().count() == 1 {
        env::var_os("PATH")
            .iter()
            .flat_map(env::split_paths)
            .map(|dir| dir.join(&requested))
            .find_map(|path| {
                if path.extension().is_none() {
                    path.with_extension("exe").canonicalize().ok()
                } else {
                    path.canonicalize().ok()
                }
            })
    } else {
        requested.canonicalize().ok()
    }
    .filter(|path| {
        path.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    })
    .expect("the Windows ConPTY fixture needs Bun on PATH or in MOEPIE_TEST_BUN");
    fs::write(root.join(RUNTIME), executable.to_str().unwrap()).unwrap();
}

pub(super) struct Input {
    relay: Child,
    bytes: BufReader<ChildStdout>,
}

impl Input {
    pub(super) fn open() -> Self {
        let exe = env::current_exe().unwrap();
        let path = fs::read_to_string(exe.parent().unwrap().join(RUNTIME)).unwrap();
        let mut relay = Command::new(path)
            .args(["--no-install", "-e", RELAY])
            .env("BUN_CONFIG_NO_INSTALL", "1")
            .stdin(Stdio::inherit())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start the synthetic ConPTY input reader");
        let bytes = BufReader::new(relay.stdout.take().unwrap());
        let mut input = Self { relay, bytes };
        let mut ready = Vec::new();
        input.bytes.read_until(b'\n', &mut ready).unwrap();
        assert_eq!(ready, b"ready\n", "ConPTY raw input reader failed to start");
        input
    }
}

impl Read for Input {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.bytes.read(bytes)
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        let _ = self.relay.kill();
        let _ = self.relay.wait();
    }
}
