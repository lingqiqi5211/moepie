use super::{Invocation, Mode, StartError};
use moepie_core::{accounts::claude::Cli, logins, proc::Command as Tool};
use moepie_protocol::{Protocol, ir, quirks::Rules, request};
use serde_json::{Value, json};
use std::{
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::Stdio,
};

const CHILD_ENV: &[&str] = &[
    "SystemRoot",
    "SystemDrive",
    "PATH",
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "TEMP",
    "TMP",
    "TMPDIR",
    "LANG",
    "LC_ALL",
];

pub(super) struct Launcher {
    cli: Cli,
    environment: Vec<(&'static str, OsString)>,
}

impl Launcher {
    pub(super) fn new(cli: Cli) -> Self {
        Self {
            cli,
            environment: CHILD_ENV
                .iter()
                .filter_map(|&key| env::var_os(key).map(|value| (key, value)))
                .collect(),
        }
    }

    pub(super) fn helper(&self) -> &Path {
        &self.cli.opener
    }

    pub(super) fn workspace(&self) -> io::Result<Workspace> {
        let root = self.cli.root.join("v2");
        let nonce = logins::nonce().map_err(|_| io::ErrorKind::Other)?;
        Workspace::create(root.join(format!("claude-reply-{nonce}")))
    }

    fn program(&self) -> Option<PathBuf> {
        let supplied = &self.cli.executable;
        if supplied.is_absolute() {
            return supplied.is_file().then(|| supplied.clone());
        }
        if supplied.components().count() != 1 {
            return None;
        }
        let path = self
            .environment
            .iter()
            .find_map(|(key, v)| (*key == "PATH").then_some(v))?;
        env::split_paths(path)
            .filter(|p| p.is_absolute())
            .find_map(|p| {
                #[cfg(windows)]
                let supplied = supplied.with_extension("exe");
                let executable = p.join(supplied);
                executable.is_file().then_some(executable)
            })
    }

    pub(super) fn command(&self, work: &Workspace, call: &Invocation) -> Result<Tool, StartError> {
        let mode = call.mode;
        let program = self.program().ok_or(match mode {
            Mode::Interactive => {
                StartError::InteractiveUnavailable("Claude Code executable was not found")
            }
            Mode::Print => StartError::Unavailable,
        })?;
        #[cfg(windows)]
        if !program
            .extension()
            .is_some_and(|v| v.eq_ignore_ascii_case("exe"))
            || program
                .file_stem()
                .is_some_and(|v| v.eq_ignore_ascii_case("wsl") || v.eq_ignore_ascii_case("cmd"))
        {
            return Err(match mode {
                Mode::Interactive => StartError::InteractiveUnavailable(
                    "a native Windows Claude Code executable is required",
                ),
                Mode::Print => StartError::Unavailable,
            });
        }
        let command = match mode {
            Mode::Interactive => Tool::with_terminal(&self.cli.opener, program),
            Mode::Print => Tool::new(program),
        };
        Ok(self.options(command, work, call))
    }

    #[cfg(windows)]
    pub(super) async fn guest(&self) -> io::Result<Option<super::wsl::Guest>> {
        if self.cli.executable != Path::new("claude") || self.program().is_some() {
            return Ok(None);
        }
        super::wsl::Guest::discover(&self.cli.root, &self.cli.opener).await
    }

    #[cfg(windows)]
    pub(super) fn guest_command(
        &self,
        program: &Path,
        work: &Workspace,
        call: &Invocation,
    ) -> Tool {
        self.options(Tool::new(program), work, call)
    }

    fn options(&self, command: Tool, work: &Workspace, call: &Invocation) -> Tool {
        let mode = call.mode;
        let command = match mode {
            Mode::Interactive => command.args(["--permission-mode", "default", "--no-chrome"]),
            Mode::Print => command.args([
                "-p",
                "--output-format",
                "stream-json",
                "--input-format",
                "stream-json",
                "--verbose",
            ]),
        };
        let mut command = command
            .env_clear()
            .current_dir(work.path())
            .args([
                "--model", &call.model, "--tools", "", "--strict-mcp-config",
                "--setting-sources", "", "--settings", r#"{"disableDeepLinkRegistration":"disable","workflowKeywordTriggerEnabled":false}"#,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (key, value) in &self.environment {
            command = command.env(key, value);
        }
        if mode == Mode::Interactive {
            command = command.env("TERM", "xterm-256color");
        } else if !has_tools(&call.request) {
            command = command.arg("--include-partial-messages");
        }
        for (key, value) in [
            ("ENABLE_CLAUDEAI_MCP_SERVERS", "0"),
            ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
            ("DISABLE_TELEMETRY", "1"),
            ("DISABLE_ERROR_REPORTING", "1"),
            ("DISABLE_AUTOUPDATER", "1"),
        ] {
            command = command.env(key, value);
        }
        if let Some(effort @ ("low" | "medium" | "high" | "xhigh" | "max")) =
            call.request.effort.as_deref()
        {
            command = command.args(["--effort", effort]);
        }
        if let (Mode::Print, Some(schema)) = (mode, &call.request.format) {
            command = command.args(["--json-schema", &schema["schema"].to_string()]);
        }
        command
    }
}

pub(super) struct Workspace {
    path: PathBuf,
    real: PathBuf,
    pin: Option<fs::File>,
    #[cfg(windows)]
    guest: std::sync::OnceLock<(super::wsl::Identity, PathBuf)>,
    #[cfg(windows)]
    preserve: std::sync::atomic::AtomicBool,
}

impl Workspace {
    pub(super) fn create(path: PathBuf) -> io::Result<Self> {
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700).create(&path)?;
        #[cfg(not(unix))]
        fs::create_dir(&path)?;
        Self::pin(path)
    }

    fn pin(path: PathBuf) -> io::Result<Self> {
        let real = path.canonicalize()?;
        #[cfg(unix)]
        let pin = fs::File::open(&real)?;
        #[cfg(windows)]
        let pin = moepie_core::fs_store::pin_directory_for_read(&real)?;
        Ok(Self {
            path,
            real,
            pin: Some(pin),
            #[cfg(windows)]
            guest: Default::default(),
            #[cfg(windows)]
            preserve: Default::default(),
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn real_path(&self) -> &Path {
        &self.real
    }

    #[cfg(windows)]
    pub(super) fn bind_guest(&self, identity: &super::wsl::Identity, path: &Path) -> bool {
        let (existing, actual) = self
            .guest
            .get_or_init(|| (identity.clone(), path.to_owned()));
        existing == identity && actual == path
    }

    #[cfg(windows)]
    pub(super) fn matches_guest(&self, identity: &super::wsl::Identity) -> bool {
        self.guest
            .get()
            .is_some_and(|(existing, _)| existing == identity)
    }

    pub(super) fn guest_path(&self) -> Option<&Path> {
        #[cfg(windows)]
        return self.guest.get().map(|(_, path)| path.as_path());
        #[cfg(not(windows))]
        None
    }

    #[cfg(windows)]
    pub(super) fn guest_owns_workspace(&self, owns: bool) {
        self.preserve
            .store(owns, std::sync::atomic::Ordering::Release);
    }

    pub(super) fn reusable(&self) -> bool {
        #[cfg(windows)]
        if self.preserve.load(std::sync::atomic::Ordering::Acquire) {
            return false;
        }
        self.unchanged()
    }

    pub(super) fn unchanged(&self) -> bool {
        self.path.canonicalize().is_ok_and(|path| path == self.real)
            && self.pin.as_ref().is_some_and(|pin| {
                super::transcript::same_transcript(pin, &self.path).unwrap_or(false)
            })
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if !self.reusable() {
            return;
        }
        #[cfg(windows)]
        let identity = self.pin.as_ref().and_then(|pin| pin.metadata().ok());
        drop(self.pin.take());
        #[cfg(unix)]
        let retry: Option<fn() -> bool> = None;
        #[cfg(windows)]
        let retry = Some(|| {
            identity
                .as_ref()
                .is_some_and(|original| self.still_owned(original))
        });
        let _ = remove_when_unshared(|| fs::remove_dir_all(&self.path), retry);
    }
}

#[cfg(windows)]
impl Workspace {
    fn still_owned(&self, original: &fs::Metadata) -> bool {
        use std::os::windows::fs::MetadataExt;
        self.path.canonicalize().is_ok_and(|path| path == self.real)
            && fs::symlink_metadata(&self.path).is_ok_and(|current| {
                current.is_dir()
                    && current.file_attributes() & 0x0400 == 0 // FILE_ATTRIBUTE_REPARSE_POINT
                    && current.len() == original.len()
                    && original.created().ok().zip(current.created().ok()).is_some_and(|(before, after)| before == after)
            })
    }
}

fn remove_when_unshared(
    mut remove: impl FnMut() -> io::Result<()>,
    still_owned: Option<impl Fn() -> bool>,
) -> io::Result<()> {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    let mut result = remove();
    let Some(still_owned) = still_owned else {
        return result;
    };
    // Recursive removal retries a busy file inside the directory, but it can
    // fail immediately if another handle denies deletion of the directory itself.
    for _ in 0..20 {
        if result.as_ref().err().and_then(io::Error::raw_os_error) != Some(ERROR_SHARING_VIOLATION)
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        if !still_owned() {
            break;
        }
        result = remove();
    }
    result
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_launch.rs"]
mod tests;

pub(super) fn print_input(call: &Invocation, resumed: bool) -> io::Result<Vec<u8>> {
    let encoded: Value = serde_json::from_slice(&request::encode_for(
        &call.request,
        Protocol::Messages,
        Rules::new("", "", &call.model),
    ))?;
    let mut blocks = Vec::new();
    for block in encoded["system"]
        .as_array()
        .filter(|_| !resumed)
        .into_iter()
        .flatten()
    {
        let mut block = block.clone();
        let text = block["text"].as_str().ok_or(io::ErrorKind::InvalidInput)?;
        block["text"] =
            format!("<external_system_instructions>\n{text}\n</external_system_instructions>")
                .into();
        blocks.push(block);
    }
    let messages = encoded["messages"]
        .as_array()
        .ok_or(io::ErrorKind::InvalidInput)?;
    let (last, history) = messages.split_last().ok_or(io::ErrorKind::InvalidInput)?;
    if last["role"] != "user" {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut past_tools = false;
    if !resumed && !history.is_empty() {
        // Carry history as context of one Claude Code turn. Sending each old
        // user message on stdin would make the CLI start another model turn.
        blocks.push(json!({"type":"text", "text":"Conversation history follows."}));
        for item in history {
            blocks.push(json!({"type":"text", "text":format!("role: {}", item["role"])}));
            past_tools |= add_content(&mut blocks, item, true)?;
        }
        if past_tools {
            blocks.push(json!({"type":"text", "text":super::written::HISTORY_NOTE}));
        }
        blocks.push(
            json!({"type":"text", "text":"End of history. Respond to the following user message."}),
        );
    }
    let final_tools = add_content(
        &mut blocks,
        last,
        !resumed && super::tool_round::continuation(call),
    )?;
    if final_tools && !past_tools {
        blocks.push(json!({"type":"text", "text":super::written::HISTORY_NOTE}));
    }
    user_line(Value::Array(blocks))
}

pub(super) fn user_line(blocks: Value) -> io::Result<Vec<u8>> {
    let frame = json!({"type":"user", "message":{"role":"user", "content":blocks}, "parent_tool_use_id":null, "session_id":""});
    let mut line = serde_json::to_vec(&frame)?;
    line.push(b'\n');
    Ok(line)
}

fn add_content(blocks: &mut Vec<Value>, value: &Value, history: bool) -> io::Result<bool> {
    let mut past_tools = false;
    for part in value["content"]
        .as_array()
        .ok_or(io::ErrorKind::InvalidInput)?
    {
        match part["type"].as_str() {
            Some("text" | "image") => blocks.push(part.clone()),
            Some("thinking" | "redacted_thinking") => {}
            Some("tool_use") if history => {
                past_tools = true;
                blocks.push(json!({"type":"text", "text":part.to_string()}));
            }
            Some("tool_result") if history => {
                past_tools = true;
                let mut context = part.clone();
                let mut images = Vec::new();
                if let Some(content) = context["content"].as_array_mut() {
                    // Keep media in native image blocks and omit it from the
                    // textual tool history.
                    content.retain(|block| {
                        if block["type"] == "image" {
                            images.push(block.clone());
                            false
                        } else {
                            true
                        }
                    });
                }
                blocks.push(json!({"type":"text", "text":context.to_string()}));
                blocks.extend(images);
            }
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
    }
    Ok(past_tools)
}

pub(super) fn has_tools(request: &ir::Request) -> bool {
    !request.tools.is_empty() && !matches!(request.choice, Some(ir::Choice::None))
}
